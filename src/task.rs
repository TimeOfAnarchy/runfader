use crate::store::{Actor, Project, Run, write_json};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs, io,
    path::PathBuf,
    process::{Child, Command, Stdio},
    thread,
};

pub const MARKER: &str = "@runfader/task";

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Recipe {
    pub root: String,
    pub nodes: BTreeMap<String, Step>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Step {
    #[serde(default)]
    pub deps: Vec<String>,
    #[serde(default)]
    pub sequence: bool,
    #[serde(default)]
    pub argv: Vec<String>,
    pub cwd: PathBuf,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

// Both catalog resolution and replayed recipes can contain long chains.
// Keep traversal state on the heap and report cycles before launching anything.
pub(super) fn walk(root: &str, mut visit: impl FnMut(&str) -> Result<Vec<String>>) -> Result<()> {
    let mut done = BTreeSet::new();
    let mut path = BTreeSet::new();
    let mut stack = vec![(root.to_owned(), false)];
    while let Some((name, leaving)) = stack.pop() {
        if leaving {
            path.remove(&name);
            done.insert(name);
        } else if !done.contains(&name) {
            ensure!(path.insert(name.clone()), "task dependency cycle at {name}");
            let deps = visit(&name)?;
            stack.push((name, true));
            stack.extend(deps.into_iter().rev().map(|d| (d, false)));
        }
    }
    Ok(())
}

impl Recipe {
    fn validate(&self) -> Result<()> {
        walk(&self.root, |name| {
            let node = self
                .nodes
                .get(name)
                .with_context(|| format!("unknown task {name}"))?;
            ensure!(
                !node.argv.is_empty() || !node.deps.is_empty(),
                "task {name} has no command or dependencies"
            );
            ensure!(
                node.cwd.is_absolute() && node.cwd.is_dir(),
                "invalid task directory for {name}: {}",
                node.cwd.display()
            );
            Ok(node.deps.clone())
        })
    }

    fn execute(&self) -> Result<i32> {
        // Each continuation resumes at the first dependency it still needs.
        // Start parallel children together and share one result per task label.
        let root = self.root.as_str();
        let mut started = BTreeSet::from([root]);
        let mut ready = vec![(root, 0)];
        let mut waiters: BTreeMap<&str, Vec<(&str, usize)>> = BTreeMap::new();
        let mut results = BTreeMap::new();
        let mut children: Vec<(&str, Child)> = Vec::new();
        let mut finished = Vec::new();
        loop {
            while let Some((name, index)) = ready.pop() {
                let step = &self.nodes[name];
                if index == 0 && !step.sequence {
                    for dep in step.deps.iter().rev() {
                        if started.insert(dep) {
                            ready.push((dep, 0));
                        }
                    }
                }
                if let Some(dep) = step.deps.get(index) {
                    if let Some(&code) = results.get(dep.as_str()) {
                        if step.sequence && code != 0 {
                            finished.push((name, code));
                        } else {
                            ready.push((name, index + 1));
                        }
                    } else {
                        waiters.entry(dep).or_default().push((name, index));
                        if started.insert(dep) {
                            ready.push((dep, 0));
                        }
                    }
                    continue;
                }
                if let Some(code) = step
                    .deps
                    .iter()
                    .map(|d| results[d.as_str()])
                    .find(|code| *code != 0)
                {
                    finished.push((name, code));
                } else if step.argv.is_empty() {
                    finished.push((name, 0));
                } else {
                    println!("[Runfader] {name}");
                    match step.spawn() {
                        Ok(child) => children.push((name, child)),
                        Err(e) => {
                            eprintln!("{name}: {e}");
                            finished.push((name, 1));
                        }
                    }
                }
            }

            if finished.is_empty() {
                ensure!(!children.is_empty(), "task graph cannot make progress");
                if children.len() == 1 {
                    let (name, child) = &mut children[0];
                    finished.push((*name, child.wait()?.code().unwrap_or(1)));
                    children.clear();
                } else {
                    for i in (0..children.len()).rev() {
                        if let Some(status) = children[i].1.try_wait()? {
                            let (name, _) = children.swap_remove(i);
                            finished.push((name, status.code().unwrap_or(1)));
                        }
                    }
                    if finished.is_empty() {
                        thread::sleep(std::time::Duration::from_millis(20));
                    }
                }
            }
            for (name, code) in finished.drain(..) {
                if name == root {
                    return Ok(code);
                }
                results.insert(name, code);
                if let Some(parents) = waiters.remove(name) {
                    ready.extend(parents);
                }
            }
        }
    }
}

impl Step {
    fn spawn(&self) -> io::Result<Child> {
        let path = self
            .env
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("PATH"))
            .map(|(_, v)| v.as_ref());
        let exe = crate::environment::program(&self.argv[0], &self.cwd, path);
        Command::new(exe)
            .args(&self.argv[1..])
            .envs(&self.env)
            .current_dir(&self.cwd)
            .stdin(Stdio::null())
            .spawn()
    }
}

pub fn launch(project: &Project, name: String, actor: Actor) -> Result<Run> {
    let recipe: Recipe =
        serde_json::from_reader(io::stdin().lock()).context("reading task recipe")?;
    launch_recipe(project, name, actor, recipe)
}

pub(crate) fn launch_recipe(
    project: &Project,
    name: String,
    actor: Actor,
    recipe: Recipe,
) -> Result<Run> {
    recipe.validate()?;
    let digest = format!("{:x}", Sha256::digest(serde_json::to_vec(&recipe)?));
    let _guard = project.exclusive()?;
    let dir = project.storage.join("tasks");
    fs::create_dir_all(&dir)?;
    let file = dir.join(&digest);
    if !file.exists() {
        write_json(&file, &recipe)?;
    }
    project.start_locked(
        Some(name),
        vec![MARKER.into(), digest, recipe.root],
        project.root.clone(),
        actor,
        crate::store::Start::default(),
    )
}

pub fn child_command(project: &Project, digest: &str) -> Result<Vec<String>> {
    ensure!(
        digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid task recipe ID"
    );
    Ok(vec![
        env::current_exe()?
            .to_str()
            .context("invalid executable path")?
            .into(),
        "--project".into(),
        project
            .root
            .to_str()
            .context("invalid project path")?
            .into(),
        "execute-task".into(),
        digest.into(),
    ])
}

pub fn validate_restart(project: &Project, run: &Run) -> Result<()> {
    if run.argv.first().is_some_and(|s| s == MARKER) {
        load(project, run.argv.get(1).context("missing task recipe")?)?;
    }
    Ok(())
}

fn load(project: &Project, digest: &str) -> Result<Recipe> {
    ensure!(
        digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid task recipe ID"
    );
    let recipe: Recipe =
        serde_json::from_reader(fs::File::open(project.storage.join("tasks").join(digest))?)?;
    recipe.validate()?;
    Ok(recipe)
}

pub fn execute(project: &Project, digest: &str) -> Result<i32> {
    load(project, digest)?.execute()
}
