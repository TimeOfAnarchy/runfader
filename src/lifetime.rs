use crate::store::{Actor, Project, Run, write_json};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::ErrorKind,
    path::Path,
    time::Instant,
};
use tempfile::NamedTempFile;

const POLICY: &str = "lifetime.json";

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Lifetime {
    ttl: Option<u64>,
    session: Option<String>,
    group: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LifetimeInfo {
    #[serde(skip_serializing_if = "Option::is_none")]
    ttl: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stop_with_session: Option<bool>,
}

impl Lifetime {
    pub fn new(ttl: Option<u64>, session: Option<String>) -> Result<Self> {
        ensure!(ttl != Some(0), "ttl must be a positive integer in seconds");
        Ok(Self {
            ttl,
            session,
            group: None,
        })
    }

    pub fn enabled(&self) -> bool {
        self.ttl.is_some() || self.session.is_some()
    }

    pub fn info(&self) -> Option<LifetimeInfo> {
        self.enabled().then(|| LifetimeInfo {
            ttl: self.ttl,
            stop_with_session: self.session.is_some().then_some(true),
        })
    }

    pub fn set_group(&mut self, name: &str) {
        if self.enabled() {
            self.group = Some(name.to_owned());
        }
    }

    pub fn ensure_connected(&self, project: &Project) -> Result<()> {
        ensure!(
            !self.session_ended(project),
            "agent session ended before launch"
        );
        Ok(())
    }

    pub fn save(&self, dir: &Path) -> Result<()> {
        if self.enabled() {
            write_json(&dir.join(POLICY), self)?;
        }
        Ok(())
    }

    pub fn load(dir: &Path) -> Result<Self> {
        let path = dir.join(POLICY);
        match fs::read(path) {
            Ok(data) => Ok(serde_json::from_slice(&data)?),
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(Self::default()),
            Err(err) => Err(err.into()),
        }
    }

    pub fn expired(&self, project: &Project, started: Instant) -> bool {
        self.ttl
            .is_some_and(|ttl| started.elapsed().as_secs() >= ttl)
            || self.session_ended(project)
    }

    fn session_ended(&self, project: &Project) -> bool {
        let Some(id) = &self.session else {
            return false;
        };
        if !id.starts_with("session-")
            || !id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        {
            return false;
        }
        let path = project.storage.join("sessions").join(id);
        let file = match File::open(&path) {
            Ok(file) => file,
            Err(err) => return err.kind() == ErrorKind::NotFound,
        };
        if file.try_lock_shared().is_ok() {
            drop(file);
            // A crashed MCP server can leave its unique, unlocked marker.
            let _ = fs::remove_file(path);
            return true;
        }
        false
    }

    pub fn request_stop(&self, project: &Project, dir: &Path, run: &Run) -> Result<bool> {
        let pin = dir.join("pinned");
        if pin.try_exists()? || dir.join("adopted.json").try_exists()? {
            return Ok(false);
        }
        let Some(_guard) = project.try_exclusive()? else {
            return Ok(false);
        };
        if pin.try_exists()?
            || dir.join("adopted.json").try_exists()?
            || project.transitioning(run)?
            || crate::services::claimed_by_other_group(project, &run.id, self.group.as_deref())?
        {
            return Ok(false);
        }
        let stop = dir.join("stop.json");
        if stop.exists() || dir.join("force.json").exists() {
            return Ok(false);
        }
        write_json(&stop, &Actor::Agent)?;
        Ok(true)
    }

    pub fn retire_claim(&self, project: &Project, run: &Run) -> Result<Option<File>> {
        let Some(group) = &self.group else {
            return Ok(None);
        };
        let guard = project.exclusive()?;
        // A concurrent restart or down already owns this generation's receipt.
        if !project.transitioning(run)? {
            crate::services::retire_claim(project, group, &run.id)?;
        }
        Ok(Some(guard))
    }
}

pub struct Session {
    id: String,
    // Only the MCP transport keeps the lock alive, including during calls.
    _marker: NamedTempFile,
}

impl Session {
    pub fn create(project: &Project) -> Result<Self> {
        let dir = project.storage.join("sessions");
        fs::create_dir_all(&dir)?;
        let marker = tempfile::Builder::new()
            .prefix("session-")
            .rand_bytes(24)
            .tempfile_in(dir)?;
        marker.as_file().lock()?;
        let id = marker
            .path()
            .file_name()
            .and_then(|name| name.to_str())
            .context("invalid session ID")?
            .to_owned();
        Ok(Self {
            id,
            _marker: marker,
        })
    }

    pub fn id(&self) -> &str {
        &self.id
    }
}
