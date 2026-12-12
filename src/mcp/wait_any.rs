use crate::{
    concise,
    logstore::bounded_plain_tail,
    logtools::MAX_TIMEOUT,
    services,
    store::{Project, Run},
};
use anyhow::{Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    thread,
    time::{Duration, Instant},
};

pub(super) const MAX_IDS: usize = 32;

#[derive(Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Event {
    #[default]
    Failure,
    Exit,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Args {
    ids: Vec<String>,
    #[serde(default)]
    event: Event,
    timeout: Option<u64>,
}

impl Args {
    pub(super) fn wait(self, project: &Project) -> Result<Value> {
        let timeout = self.timeout.unwrap_or(15);
        ensure!(
            (1..=MAX_IDS).contains(&self.ids.len()),
            "provide 1–{MAX_IDS} run IDs"
        );
        watch(project, self.ids, self.event, timeout, false)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct GroupArgs {
    group: String,
    #[serde(default)]
    event: Event,
    timeout: Option<u64>,
}
impl GroupArgs {
    pub(super) fn wait(self, project: &Project) -> Result<Value> {
        let ids = services::group_ids(project, &self.group)?;
        watch(project, ids, self.event, self.timeout.unwrap_or(15), true)
    }
}

pub(super) fn started(project: &Project, runs: Vec<Run>, timeout: u64) -> Result<Value> {
    watch(
        project,
        runs.into_iter().map(|r| r.id).collect(),
        Event::Failure,
        timeout,
        true,
    )
}

fn watch(
    project: &Project,
    ids: Vec<String>,
    event: Event,
    timeout: u64,
    compact: bool,
) -> Result<Value> {
    ensure!(
        timeout <= MAX_TIMEOUT,
        "timeout must be at most {MAX_TIMEOUT} seconds"
    );
    ensure!(!ids.is_empty(), "no runs in this group");
    let mut seen = HashSet::new();
    let mut runs = Vec::with_capacity(ids.len());
    let deadline = Instant::now() + Duration::from_secs(timeout);
    for id in &ids {
        ensure!(id.starts_with("r-"), "wait_any expects immutable run IDs");
        ensure!(seen.insert(id), "duplicate run ID: {id}");
        runs.push(project.resolve(id)?);
    }
    loop {
        for run in &runs {
            let failed = matches!(run.status.as_str(), "failed" | "lost");
            if failed || (matches!(event, Event::Exit) && !run.active()) {
                if compact {
                    let mut row = concise::row(run);
                    concise::add_error(&mut row, run);
                    return Ok(json!({"outcome":"matched","run":row}));
                }
                let mut result = json!({"outcome":"matched","run":super::brief(run)});
                if failed
                    && let Ok(tail) = bounded_plain_tail(run, 2048)
                    && !tail.is_empty()
                {
                    result["tail"] = json!(tail);
                }
                return Ok(result);
            }
        }
        runs.retain(Run::active);
        if runs.is_empty() {
            return Ok(json!({"outcome":"all_finished"}));
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(json!({"outcome":"timeout"}));
        }
        thread::sleep(remaining.min(Duration::from_millis(250)));
        for run in &mut runs {
            *run = project.resolve(&run.id)?;
        }
    }
}
