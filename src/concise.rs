//! Short, bounded observations for clients that don't need full run records.
use crate::{
    catalog::{Catalog, Parameters},
    logtools::{MAX_TIMEOUT, failure_excerpt},
    store::{Actor, Project, Run},
};
use anyhow::{Result, bail, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::HashSet, path::PathBuf};

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Check {
    pub task: Option<String>,
    pub argv: Option<Vec<String>>,
    pub cwd: Option<PathBuf>,
    pub timeout: Option<u64>,
    #[serde(default)]
    pub inputs: std::collections::BTreeMap<String, String>,
    pub file: Option<PathBuf>,
}
impl Check {
    pub fn execute(self, project: &Project, actor: Actor) -> Result<Value> {
        let timeout = self.timeout.unwrap_or(30);
        ensure!(
            timeout <= MAX_TIMEOUT,
            "timeout must be at most {MAX_TIMEOUT} seconds"
        );
        let run = match (self.task, self.argv) {
            (Some(task), None) => {
                ensure!(self.cwd.is_none(), "cwd is only for argv");
                let params = Parameters {
                    inputs: self.inputs,
                    file: self.file,
                };
                Catalog::load(project)?.check_task(project, &task, &params, actor)?
            }
            (None, Some(argv)) => {
                ensure!(
                    self.inputs.is_empty() && self.file.is_none(),
                    "inputs and file require task"
                );
                let cwd = match self.cwd {
                    Some(dir) => project.root.join(dir).canonicalize()?,
                    None => project.cwd.clone(),
                };
                ensure!(
                    cwd.starts_with(&project.root) && cwd.is_dir(),
                    "cwd must be in this workspace"
                );
                project.launch(None, argv, cwd, actor)?
            }
            _ => bail!("choose exactly one of argv or task"),
        };
        let current = project.wait(&run.id, timeout)?;
        let mut result = json!({"id":current.id});
        if current.active() {
            result["status"] = json!(current.status);
            result["timeout"] = json!(true);
        } else {
            if let Some(code) = current.exit_code {
                result["exit_code"] = json!(code);
            }
            // A supervisor failure can follow a successful child exit.
            let expected = match current.exit_code {
                Some(0) => "exited",
                Some(_) => "failed",
                None => "",
            };
            if current.status != expected {
                result["status"] = json!(current.status);
            }
            add_error(&mut result, &current);
        }
        Ok(result)
    }
}

pub fn row(run: &Run) -> Value {
    let mut row = json!({"id":run.id,"status":run.status});
    if let Some(name) = &run.name {
        row["name"] = json!(name);
    }
    if run.pinned {
        row["pinned"] = json!(true);
    }
    if let Some(code) = run.exit_code {
        row["exit_code"] = json!(code);
    }
    row
}

pub fn add_error(row: &mut Value, run: &Run) {
    if matches!(run.status.as_str(), "failed" | "lost")
        && let Some(message) = failure_excerpt(run)
    {
        row["error"] = json!(message);
    }
    if run.log_warning.is_some() {
        row["log_warning"] = json!(true);
    }
}

// The newest generation supersedes an old failure, but never hide a live or
// lost process. A failure in a different unnamed command is still relevant.
pub fn summary(project: &Project, limit: usize) -> Result<Value> {
    ensure!((1..=100).contains(&limit), "limit must be 1..100");
    let inventory = project.inventory()?;
    let mut names = HashSet::new();
    let mut commands = HashSet::new();
    let previous: HashSet<_> = inventory
        .runs
        .iter()
        .filter_map(|r| r.previous.as_deref())
        .collect();
    let mut selected = Vec::new();
    let mut active = 0;
    let mut failed = 0;
    for run in &inventory.runs {
        let latest = match &run.name {
            Some(name) => names.insert(name),
            None => commands.insert((&run.cwd, &run.argv)),
        };
        if run.active() {
            active += 1;
        } else if run.status == "lost"
            || (run.status == "failed" && latest && !previous.contains(run.id.as_str()))
        {
            failed += 1;
        } else {
            continue;
        }
        selected.push(run);
    }
    // Keep active work visible even when the most recent commands failed.
    selected.sort_by_key(|r| !r.active());
    let rows = selected
        .into_iter()
        .take(limit)
        .map(|run| {
            let mut item = row(run);
            if run.actor == Actor::Agent {
                item["agent"] = json!(true);
            }
            if run.name.is_none()
                && let Some(program) = run.argv.first()
            {
                item["command"] = json!(program.chars().take(64).collect::<String>());
            }
            item
        })
        .collect::<Vec<_>>();
    let count = active + failed;
    let mut result = json!({"active":active,"failed":failed});
    if count > 0 {
        result["runs"] = json!(rows);
    }
    if count > limit {
        result["omitted"] = json!(count - limit);
    }
    if !inventory.issues.is_empty() {
        result["unreadable"] = json!(inventory.issues.len());
    }
    Ok(result)
}
