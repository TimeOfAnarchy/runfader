use crate::{
    logstore::bounded_plain_tail,
    logtools::MAX_TIMEOUT,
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
            timeout <= MAX_TIMEOUT,
            "timeout must be at most {MAX_TIMEOUT} seconds"
        );
        ensure!(
            (1..=MAX_IDS).contains(&self.ids.len()),
            "provide 1–{MAX_IDS} run IDs"
        );
        let mut seen = HashSet::new();
        let mut runs = Vec::with_capacity(self.ids.len());
        let deadline = Instant::now() + Duration::from_secs(timeout);
        for id in &self.ids {
            ensure!(id.starts_with("r-"), "wait_any expects immutable run IDs");
            ensure!(seen.insert(id), "duplicate run ID: {id}");
            runs.push(project.resolve(id)?);
        }
        loop {
            for run in &runs {
                let failed = matches!(run.status.as_str(), "failed" | "lost");
                if failed || (matches!(self.event, Event::Exit) && !run.active()) {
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
}
