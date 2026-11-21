use anyhow::{Result, ensure};
use std::path::{Path, PathBuf};

pub fn display_path(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        let mut parts = path.components();
        if let Some(Component::Prefix(p)) = parts.next() {
            let mut normal = match p.kind() {
                Prefix::VerbatimDisk(c) => PathBuf::from(format!("{}:\\", c as char)),
                Prefix::VerbatimUNC(server, share) => PathBuf::from(r"\\").join(server).join(share),
                _ => return path.to_owned(),
            };
            for c in parts {
                match c {
                    Component::RootDir => {}
                    Component::Normal(s) => {
                        // Win32 trims trailing dots/spaces and interprets device names.
                        let text = s.to_string_lossy();
                        let stem = text
                            .split('.')
                            .next()
                            .unwrap_or("")
                            .trim_end()
                            .to_ascii_uppercase();
                        let device = matches!(
                            stem.as_str(),
                            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
                        ) || ["COM", "LPT"].iter().any(|p| {
                            stem.strip_prefix(p).is_some_and(|v| {
                                v.chars().count() == 1 && "0123456789¹²³".contains(v)
                            })
                        });
                        if device || text.ends_with(['.', ' ']) || text.contains('/') {
                            return path.to_owned();
                        }
                        normal.push(s);
                    }
                    _ => return path.to_owned(),
                }
            }
            return normal;
        }
    }
    path.to_owned()
}
#[cfg(windows)]
pub fn identity(pid: u32) -> Result<Option<u64>> {
    crate::windows_job::identity(pid)
}

#[cfg(target_os = "linux")]
pub fn identity(pid: u32) -> Result<Option<u64>> {
    use anyhow::Context;
    let data = match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(v) => v,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let mut fields = data
        .rsplit_once(')')
        .context("invalid proc stat")?
        .1
        .split_whitespace();
    if fields.next() == Some("Z") {
        return Ok(None);
    }
    Ok(Some(fields.nth(18).context("missing start time")?.parse()?))
}
#[cfg(all(unix, not(target_os = "linux")))]
pub fn identity(pid: u32) -> Result<Option<u64>> {
    Ok(group_exists(pid as i32)?.then_some(0))
}
#[cfg(unix)]
pub fn group_exists(id: i32) -> Result<bool> {
    if unsafe { libc::kill(id, 0) } == 0 {
        return Ok(true);
    }
    let err = std::io::Error::last_os_error();
    match err.raw_os_error() {
        Some(libc::ESRCH) => Ok(false),
        Some(libc::EPERM) => Ok(true),
        _ => Err(err.into()),
    }
}
pub fn confirm_gone(run: &crate::store::Run) -> Result<()> {
    if let Some(pid) = run.pid {
        let current = identity(pid)?;
        if current.is_some() && run.process_start.is_some() && current != run.process_start {
            return Ok(());
        }
        ensure!(
            current.is_none(),
            "supervisor lost; PID {pid} still exists and may belong to this run"
        );
        #[cfg(unix)]
        ensure!(
            !group_alive(pid)?,
            "supervisor lost; process group {pid} still exists"
        );
    }
    Ok(())
}

#[cfg(unix)]
pub fn group_alive(pid: u32) -> Result<bool> {
    if !group_exists(-(pid as i32))? {
        return Ok(false);
    }
    #[cfg(target_os = "linux")]
    {
        // Orphaned zombies cannot run code or hold application resources.
        for entry in std::fs::read_dir("/proc")? {
            let entry = entry?;
            if entry.file_name().to_string_lossy().parse::<u32>().is_err() {
                continue;
            }
            let stat = match std::fs::read_to_string(entry.path().join("stat")) {
                Ok(s) => s,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e.into()),
            };
            if let Some((_, s)) = stat.rsplit_once(')') {
                let mut fields = s.split_whitespace();
                let state = fields.next();
                let group = fields.nth(1).and_then(|s| s.parse::<u32>().ok());
                if group == Some(pid) && !matches!(state, Some("Z" | "X")) {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }
    #[cfg(not(target_os = "linux"))]
    Ok(true)
}
