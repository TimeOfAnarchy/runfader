use crate::store::{Actor, Project, Run, now, write_json};
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{fs, io::ErrorKind, path::Path};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Control {
    Stop,
    ForceStop,
    Restart,
    Crossfade,
    Down,
}

impl Control {
    pub fn stop(force: bool) -> Self {
        if force { Self::ForceStop } else { Self::Stop }
    }
}

#[derive(Serialize, Deserialize)]
struct Override {
    at_ms: u64,
    action: Control,
    session: Option<String>,
    client: Option<String>,
    reason: String,
}

fn history(dir: &Path) -> Result<Vec<Override>> {
    match fs::read(dir.join("lease-history.json")) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e.into()),
    }
}

impl Project {
    pub fn run_details(&self, run: &Run) -> Value {
        let mut row = json!(run);
        if run.status == "stopping"
            && let Ok(Some(request)) = self.pending_restart(run)
        {
            row["pending_restart"] = json!(request);
        }
        if run.owner.is_some() || run.adopted.is_some() {
            match self.dir(&run.id).and_then(|dir| history(&dir)) {
                Ok(events) if !events.is_empty() => row["lease_history"] = json!(events),
                Err(e) => row["lease_history_error"] = json!(e.to_string()),
                _ => {}
            }
        }
        row
    }

    pub(crate) fn authorize(
        &self,
        run: &Run,
        actor: Actor,
        action: Control,
    ) -> Result<Option<&str>> {
        run.allow_control(actor)?;
        if actor == Actor::Agent
            && run.actor == Actor::Agent
            && (run.active() || run.status == "lost")
            && let Some(owner) = &run.owner
            && Some(owner) != self.owner.as_ref()
        {
            if (self.override_lease || action == Control::ForceStop)
                && let Some(reason) = &self.reason
            {
                return Ok(Some(reason));
            }
            bail!(
                "{} belongs to session {owner}; to control this run, set override_lease=true and provide a reason (CLI: --override-lease --reason).",
                run.id
            );
        }
        Ok(None)
    }

    // Store requests before sending a stop marker. The supervisor owns state.json
    // and may still be running an older binary with the original marker format.
    pub(crate) fn record_override(&self, dir: &Path, action: Control, reason: &str) -> Result<()> {
        let mut events = history(dir)?;
        events.push(Override {
            at_ms: now(),
            action,
            session: self.owner.clone(),
            client: self.client.clone(),
            reason: reason.to_owned(),
        });
        write_json(&dir.join("lease-history.json"), &events)
    }
}
