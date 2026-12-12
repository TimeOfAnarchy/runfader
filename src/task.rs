use crate::store::{Actor, Project, Run, write_json};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs, io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::OnceLock,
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

impl Recipe {
    fn validate(
        &self,
        name: &str,
        visiting: &mut BTreeSet<String>,
        done: &mut BTreeSet<String>,
    ) -> Result<()> {
        if done.contains(name) {
            return Ok(());
        }
        ensure!(
            visiting.insert(name.into()),
            "cycle in task dependencies at {name}"
        );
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
        for dep in &node.deps {
            self.validate(dep, visiting, done)?;
        }
        visiting.remove(name);
        done.insert(name.into());
        Ok(())
    }

    fn execute(&self, name: &str, results: &BTreeMap<String, OnceLock<i32>>) -> i32 {
        *results[name].get_or_init(|| {
            let node = &self.nodes[name];
            if node.sequence || node.deps.len() <= 1 {
                for dep in &node.deps {
                    let code = self.execute(dep, results);
                    if code != 0 {
                        return code;
                    }
                }
            } else {
                let code = thread::scope(|scope| {
                    let jobs: Vec<_> = node
                        .deps
                        .iter()
                        .map(|dep| scope.spawn(move || self.execute(dep, results)))
                        .collect();
                    jobs.into_iter()
                        .map(|j| j.join().unwrap_or(1))
                        .find(|c| *c != 0)
                        .unwrap_or(0)
                });
                if code != 0 {
                    return code;
                }
            }
            let Some(program) = node.argv.first() else {
                return 0;
            };
            println!("[Runfader] {name}");
            let path = Path::new(program);
            let exe = if path.is_relative() && path.components().count() > 1 {
                node.cwd.join(path)
            } else {
                path.to_owned()
            };
            match Command::new(exe)
                .args(&node.argv[1..])
                .envs(&node.env)
                .current_dir(&node.cwd)
                .stdin(Stdio::null())
                .status()
            {
                Ok(s) => s.code().unwrap_or(1),
                Err(e) => {
                    eprintln!("{name}: {e}");
                    1
                }
            }
        })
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
    recipe.validate(&recipe.root, &mut BTreeSet::new(), &mut BTreeSet::new())?;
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
    recipe.validate(&recipe.root, &mut BTreeSet::new(), &mut BTreeSet::new())?;
    Ok(recipe)
}

pub fn execute(project: &Project, digest: &str) -> Result<i32> {
    let recipe = load(project, digest)?;
    let results = recipe
        .nodes
        .keys()
        .map(|key| (key.clone(), OnceLock::new()))
        .collect();
    Ok(recipe.execute(&recipe.root, &results))
}
