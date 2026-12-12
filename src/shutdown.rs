use crate::store::{Actor, Run, json_read, now, publish};
use anyhow::{Context, Result, ensure};
use process_wrap::std::{ChildWrapper, CommandWrap};
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsString,
    io::PipeWriter,
    path::Path,
    process::Stdio,
    thread,
    time::{Duration, Instant},
};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Shutdown {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub argv: Option<Vec<String>>,
    #[serde(default)]
    pub force_after_ms: Deadline,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Deadline {
    Millis(u64),
    Unlimited(Never),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Never {
    Never,
}

impl Default for Deadline {
    fn default() -> Self {
        let ms = std::env::var("RUNFADER_STOP_GRACE_MS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(3000);
        Self::Millis(ms.min(30000))
    }
}

impl Shutdown {
    pub fn validate(&self) -> Result<()> {
        if let Some(argv) = &self.argv {
            ensure!(
                argv.first().is_some_and(|s| !s.trim().is_empty()),
                "shutdown.argv needs an executable"
            );
        }
        Ok(())
    }
}

fn hook(
    run: &Run,
    argv: &[String],
    env: Option<&[(OsString, OsString)]>,
    writer: &PipeWriter,
) -> Result<Box<dyn ChildWrapper>> {
    let path = Path::new(&argv[0]);
    let exe = if path.is_relative() && path.components().count() > 1 {
        run.cwd.join(path)
    } else {
        path.to_owned()
    };
    let out = writer.try_clone()?;
    let err = writer.try_clone()?;
    let mut command = CommandWrap::with_new(exe, |cmd| {
        cmd.args(&argv[1..])
            .current_dir(&run.cwd)
            .stdin(Stdio::null())
            .stdout(out)
            .stderr(err);
        if let Some(env) = env {
            crate::environment::apply(cmd, env);
        }
        if let Some(slot) = &run.crossfade {
            cmd.env("PORT", slot.port.to_string());
        }
        cmd.env("RUNFADER_RUN_ID", &run.id)
            .env("RUNFADER_PID", run.pid.unwrap().to_string());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(run.pid.unwrap() as i32);
        }
    });
    #[cfg(windows)]
    command.wrap(process_wrap::std::JobObject);
    command
        .spawn()
        .with_context(|| format!("starting shutdown command {}", argv[0]))
}

pub struct StopContext<'a> {
    pub dir: &'a Path,
    pub env: Option<&'a [(OsString, OsString)]>,
    pub output: &'a PipeWriter,
    #[cfg(windows)]
    pub job: windows::Win32::Foundation::HANDLE,
    #[cfg(windows)]
    pub private_console: bool,
}

impl StopContext<'_> {
    pub fn finish(&self, run: &mut Run, child: &mut dyn ChildWrapper) -> Result<()> {
        let state = self.dir.join("state.json");
        let force = self.dir.join("force.json");
        let start = Instant::now();
        let policy = run.shutdown.clone().unwrap_or_default();
        let mut helper = None;
        let mut helper_done = false;
        run.status = "stopping".into();
        run.stop_requested_ms = Some(now());
        let request = if force.exists() {
            force.clone()
        } else {
            self.dir.join("stop.json")
        };
        // The atomic request marker is already visible to readers. A busy
        // state file must never change escalation policy or delay delivery.
        run.stopped_by = json_read(&request).map_err(|e| eprintln!("{e:#}")).ok();
        let mut retry = publish(&state, run, false).is_err();
        let mut next_retry = Instant::now() + Duration::from_millis(500);

        if !force.exists() && !matches!(policy.force_after_ms, Deadline::Millis(0)) {
            if let Some(argv) = &policy.argv {
                match hook(run, argv, self.env, self.output) {
                    Ok(h) => helper = Some(h),
                    Err(e) => run.error = Some(format!("{e:#}")),
                }
            } else {
                #[cfg(windows)]
                let sent = self.private_console && crate::windows_job::interrupt();
                #[cfg(unix)]
                let sent = unsafe { libc::kill(-(child.id() as i32), libc::SIGTERM) } == 0;
                if !sent {
                    run.error = Some("Could not deliver shutdown signal".into());
                }
            }
            if run.error.is_some() {
                retry = publish(&state, run, false).is_err();
            }
        }
        let mut forced = false;
        loop {
            if retry && Instant::now() >= next_retry {
                retry = publish(&state, run, false).is_err();
                next_retry = Instant::now() + Duration::from_secs(1);
            }
            if let Some(h) = &mut helper
                && !helper_done
                && let Some(s) = h.inner_mut().try_wait()?
            {
                helper_done = true;
                if !s.success() && !forced {
                    run.error = Some(format!("Shutdown command exited with {s}"));
                    retry = publish(&state, run, false).is_err();
                }
            }
            if let Some(status) = child.inner_mut().try_wait()? {
                #[cfg(windows)]
                let empty = crate::windows_job::tree_empty(self.job)?;
                #[cfg(unix)]
                let empty = !crate::lifecycle::group_alive(child.id())?;
                if empty {
                    run.exit_code = status.code();
                    break;
                }
            }
            let overdue = matches!(policy.force_after_ms, Deadline::Millis(ms) if start.elapsed() >= Duration::from_millis(ms));
            if !forced && (force.is_file() || overdue) {
                if force.is_file() {
                    run.stopped_by = json_read::<Actor>(&force)
                        .map_err(|e| eprintln!("{e:#}"))
                        .ok();
                }
                #[cfg(windows)]
                if let Some(h) = &mut helper {
                    h.start_kill()?;
                }
                // The Unix hook shares the service process group. On Windows it has its own nested job.
                if let Err(e) = child.start_kill() {
                    #[cfg(unix)]
                    if e.raw_os_error() != Some(libc::ESRCH) {
                        return Err(e.into());
                    }
                    #[cfg(windows)]
                    return Err(e.into());
                }
                forced = true;
            }
            thread::sleep(Duration::from_millis(40));
        }
        run.stop_method = Some(if forced { "forced" } else { "graceful" }.into());
        run.status = "stopped".into();
        Ok(())
    }
}
