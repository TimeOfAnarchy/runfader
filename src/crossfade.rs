use crate::lease::Control;
use crate::store::{Actor, Project, Run, now, write_json};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::ErrorKind,
    num::NonZeroU16,
    path::Path,
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Instance {
    pub service: String,
    pub port: NonZeroU16,
    pub next_port: NonZeroU16,
    // The first generation owns the durable selection for this lineage.
    pub family: String,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Route {
    pub current: String,
    retiring: String,
    actor: Actor,
    at_ms: u64,
}

pub(crate) fn route(project: &Project, family: &str) -> Result<Option<Route>> {
    match fs::read(project.dir(family)?.join("handoff.json")) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub(crate) fn display_name(project: &Project, run: &mut Run) -> Result<()> {
    if let Some(slot) = &run.crossfade
        && let Some(route) = route(project, &slot.family)?
    {
        if route.current == run.id || route.retiring == run.id {
            run.name = Some(slot.service.clone());
        }
        if route.retiring == run.id && run.active() {
            run.status = "stopping".into();
            run.stop_requested_ms.get_or_insert(route.at_ms);
        }
    }
    Ok(())
}

// A cached live predecessor may still be draining after the atomic handoff.
pub(crate) fn successor(project: &Project, run: &Run) -> Result<Option<Run>> {
    if let Some(slot) = &run.crossfade
        && let Some(route) = route(project, &slot.family)?
        && route.current != run.id
    {
        let dir = project.dir(&route.current)?;
        if dir.join("state.json").try_exists()? {
            return Ok(Some(project.read_run(&dir)?));
        }
    }
    Ok(None)
}

const READY_TIMEOUT: Duration = Duration::from_secs(10);

// The supervisors finish either side of the decision if the requesting client exits.
pub(crate) fn tick(project: &Project, dir: &Path, run: &mut Run, started: Instant) -> Result<()> {
    let slot = run
        .crossfade
        .as_ref()
        .context("missing crossfade instance")?;
    if let Some(route) = route(project, &slot.family)? {
        if (route.current == run.id || route.retiring == run.id) && run.name.is_none() {
            run.name = Some(slot.service.clone());
            write_json(&dir.join("state.json"), run)?;
        }
        if route.retiring == run.id && !dir.join("stop.json").is_file() {
            write_json(&dir.join("stop.json"), &route.actor)?;
        }
    }
    if run.name.is_none() {
        let previous = run.previous.as_deref().context("missing predecessor")?;
        let abandoned = !crate::store::lock_held(&project.dir(previous)?.join("transition.lock"))?;
        if (abandoned || started.elapsed() > READY_TIMEOUT + Duration::from_secs(5))
            && let Some(_guard) = project.try_exclusive()?
            && !route(project, &slot.family)?
                .is_some_and(|r| r.current == run.id || r.retiring == run.id)
        {
            write_json(&dir.join("force.json"), &run.actor)?;
        }
    }
    Ok(())
}

impl Project {
    pub fn crossfade(&self, target: &str, actor: Actor) -> Result<Run> {
        ensure!(
            cfg!(any(windows, target_os = "linux")),
            "crossfade requires TCP ownership checks on Windows or Linux"
        );
        let guard = self.exclusive()?;
        let old = self.resolve(target)?;
        let name = old
            .name
            .as_deref()
            .context("crossfade requires a named service")?;
        let mut slot = old
            .crossfade
            .clone()
            .context("configure crossfade_port and launch the service with up first")?;
        ensure!(
            old.status == "running" && self.resolve(name)?.id == old.id,
            "crossfade requires the current running generation"
        );
        self.authorize(&old, actor, Control::Crossfade)?;
        let _transition = self.transition_guard(&old)?;
        let mut launch = self.clone();
        std::mem::swap(&mut slot.port, &mut slot.next_port);
        let probe = old.probe.clone().unwrap_or(crate::health::Probe {
            port: slot.port.get(),
            http: None,
        });
        launch.ports = [slot.port].into_iter().collect();
        launch.crossfade_slot = Some(slot.clone());
        let next = launch.start_locked(
            None,
            old.argv.clone(),
            old.cwd.clone(),
            actor,
            crate::store::Start {
                previous: Some(&old),
                recovery: None,
                probe: Some(probe.clone()),
                policy: crate::services::restart_policy(self, &old)?,
                group: None,
            },
        )?;
        drop(guard);

        let dir = self.dir(&next.id)?;
        let attempt = (|| -> Result<Run> {
            let deadline = Instant::now() + READY_TIMEOUT;
            loop {
                let run = self.read_run(&dir)?;
                ensure!(
                    run.status == "running",
                    "candidate {} is {}",
                    run.id,
                    run.status
                );
                if probe.ready(self, &run).is_ok()
                    && let Some(_guard) = self.try_exclusive()?
                {
                    let source = self.resolve(&old.id)?;
                    ensure!(
                        source.status == "running" && self.resolve(name)?.id == source.id,
                        "predecessor stopped or changed during warm-up"
                    );
                    let reason = self.authorize(&source, actor, Control::Crossfade)?;
                    let mut ready = self.read_run(&dir)?;
                    ensure!(
                        ready.status == "running"
                            && ready.pid == run.pid
                            && crate::endpoints::owns_port(self, &ready, slot.port.get(), true),
                        "candidate lost readiness"
                    );
                    if ready.pinned != source.pinned {
                        let pin = dir.join("pinned");
                        if source.pinned {
                            fs::File::create(pin)?;
                        } else {
                            fs::remove_file(pin)?;
                        }
                        ready.pinned = source.pinned;
                    }
                    if let Some(reason) = reason {
                        self.record_override(&self.dir(&source.id)?, Control::Crossfade, reason)?;
                    }
                    // This single atomic write selects the name, redirects every
                    // group receipt in the family, and requests normal shutdown.
                    write_json(
                        &self.dir(&slot.family)?.join("handoff.json"),
                        &Route {
                            current: ready.id.clone(),
                            retiring: source.id,
                            actor,
                            at_ms: now(),
                        },
                    )?;
                    ready.name = Some(name.to_owned());
                    return Ok(ready);
                }
                if Instant::now() >= deadline {
                    bail!(
                        "candidate {} did not become ready on TCP port {}",
                        run.id,
                        slot.port
                    );
                }
                thread::sleep(Duration::from_millis(80));
            }
        })();
        if attempt.is_err() {
            // The candidate is unpublished and belongs solely to this operation.
            write_json(&dir.join("force.json"), &actor)?;
            self.wait_for_stop(self.read_run(&dir)?)?;
        }
        attempt
    }
}
