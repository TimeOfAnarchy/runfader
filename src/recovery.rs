//! Optional retries stay inside a single supervised run. The same supervisor
//! retains the job/session, live lock, TCP reservations, log and group receipts.
use crate::store::{Project, Run, json_read, now, write_json};
use anyhow::{Result, ensure};
use process_wrap::std::ChildWrapper;
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    path::Path,
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Policy {
    pub max_retries: u8,
    pub delay_ms: u64,
}
impl Default for Policy {
    fn default() -> Self {
        Self {
            max_retries: 3,
            delay_ms: 1000,
        }
    }
}
impl Policy {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            (1..=10).contains(&self.max_retries),
            "max_retries must be between 1 and 10"
        );
        ensure!(
            (100..=60_000).contains(&self.delay_ms),
            "delay_ms must be between 100 and 60000"
        );
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Recovery {
    #[serde(flatten)]
    pub policy: Policy,
    pub retries: u8,
    pub last_exit_code: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_retry_ms: Option<u64>,
}

impl Recovery {
    pub fn new(policy: Policy) -> Self {
        Self {
            policy,
            retries: 0,
            last_exit_code: None,
            next_retry_ms: None,
        }
    }

    pub fn delay(&self) -> Option<Duration> {
        (self.retries < self.policy.max_retries).then(|| {
            let ms = self
                .policy
                .delay_ms
                .saturating_mul(1u64 << self.retries.min(10));
            Duration::from_millis(ms.min(60_000))
        })
    }
}

// Never overlap two attempts, even if the group leader exited first.
pub fn clear_tree(
    child: &mut dyn ChildWrapper,
    #[cfg(windows)] job: windows::Win32::Foundation::HANDLE,
) -> Result<()> {
    if let Err(e) = child.start_kill() {
        #[cfg(unix)]
        if e.raw_os_error() != Some(libc::ESRCH) {
            return Err(e.into());
        }
        #[cfg(windows)]
        return Err(e.into());
    }
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        #[cfg(windows)]
        let empty = crate::windows_job::tree_empty(job)?;
        #[cfg(unix)]
        let empty = !crate::lifecycle::group_alive(child.id())?;
        if empty {
            return Ok(());
        }
        ensure!(
            Instant::now() < deadline,
            "previous process tree is still active; recovery cancelled"
        );
        thread::sleep(Duration::from_millis(40));
    }
}

// The returned guard serializes the final cancellation check with spawning.
// No project-wide lock is held during the delay or tree cleanup.
pub fn wait(project: &Project, dir: &Path, run: &mut Run, delay: Duration) -> Result<Option<File>> {
    let deadline = Instant::now() + delay;
    let recovery = run.recovery.as_mut().expect("configured recovery");
    recovery.last_exit_code = run.exit_code;
    recovery.next_retry_ms = Some(now() + delay.as_millis() as u64);
    run.pid = None;
    run.process_start = None;
    run.status = "starting".into();
    write_json(&dir.join("state.json"), run)?;
    loop {
        if let Some(guard) = project.try_exclusive()? {
            for marker in ["force.json", "stop.json"] {
                let path = dir.join(marker);
                if path.try_exists()? {
                    run.stopped_by = json_read(&path).ok();
                    run.stop_requested_ms = Some(now());
                    run.status = "stopped".into();
                    run.stop_method = Some("cancelled_retry".into());
                    return Ok(None);
                }
            }
            if dir.join("pinned").try_exists()? {
                run.status = "failed".into();
                run.error = Some("Automatic retry suppressed by human pin".into());
                return Ok(None);
            }
            if Instant::now() >= deadline && !project.transitioning(run)? {
                if !run.reserved_ports.is_empty() {
                    crate::endpoints::check_free(&run.reserved_ports)?;
                }
                return Ok(Some(guard));
            }
        }
        thread::sleep(Duration::from_millis(50));
    }
}
