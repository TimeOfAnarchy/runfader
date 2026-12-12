use crate::store::{Project, Run, lock_file};
use anyhow::{Context, Result, bail};
use std::{
    collections::BTreeSet,
    fs::{self, File},
    num::NonZeroU16,
};

pub type Ports = BTreeSet<NonZeroU16>;

pub fn inspect(project: &Project, ports: &Ports) -> Result<()> {
    let dir = project
        .storage
        .parent()
        .context("missing state root")?
        .join("tcp-ports");
    for port in ports {
        if crate::store::lock_held(&dir.join(format!("{port}.lock")))? {
            bail!("TCP port {port} is reserved");
        }
    }
    crate::endpoints::check_free(ports)
}

pub fn check_reuse(run: &Run, requested: &Ports) -> Result<()> {
    if let Some(port) = requested.difference(&run.reserved_ports).next() {
        bail!(
            "{} is already running without a reservation for TCP port {port}",
            run.id
        );
    }
    Ok(())
}

// Keep the files in place. The OS releases their locks when the supervisor exits.
pub fn acquire(project: &Project, ports: &Ports, retain: bool) -> Result<Vec<File>> {
    if ports.is_empty() {
        return Ok(Vec::new());
    }
    let dir = project
        .storage
        .parent()
        .context("missing state root")?
        .join("tcp-ports");
    fs::create_dir_all(&dir)?;
    let registry = lock_file(&dir.join("registry.lock"))?;
    registry.lock()?;
    let mut claims = Vec::new();
    for port in ports {
        let file = lock_file(&dir.join(format!("{port}.lock")))?;
        match file.try_lock() {
            Ok(()) => claims.push(file),
            Err(std::fs::TryLockError::WouldBlock) => {
                if let Some(run) = project
                    .list()?
                    .into_iter()
                    .find(|r| r.active() && r.reserved_ports.contains(port))
                {
                    bail!(
                        "TCP port {port} is reserved by {} ({})",
                        run.name.as_deref().unwrap_or("run"),
                        run.id
                    );
                }
                bail!("TCP port {port} is reserved by another Runfader run");
            }
            Err(e) => return Err(e.into()),
        }
    }
    crate::endpoints::check_free(ports)?;
    if !retain {
        claims.clear();
    }
    Ok(claims)
}
