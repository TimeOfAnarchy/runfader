use crate::lease::Control;
use crate::port_claims::{self, Ports};
use crate::shutdown::{Shutdown, StopContext};
use anyhow::{Context, Result, anyhow, bail, ensure};
use process_wrap::std::CommandWrap;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::{
    env,
    fs::{self, File, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tempfile::NamedTempFile;

const POLL: Duration = Duration::from_millis(120);
const PAGE: u64 = 64 * 1024;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Actor {
    Human,
    Agent,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Run {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crossfade: Option<crate::crossfade::Instance>,
    pub id: String,
    pub name: Option<String>,
    pub argv: Vec<String>,
    pub cwd: PathBuf,
    pub actor: Actor,
    #[serde(default)]
    pub client: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Ports::is_empty")]
    pub reserved_ports: Ports,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lifetime: Option<crate::lifetime::LifetimeInfo>,
    pub created_ms: u64,
    pub previous: Option<String>,
    pub log_path: PathBuf,
    pub status: String,
    pub pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process_start: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_method: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shutdown: Option<Shutdown>,
    #[serde(default)]
    pub manifest_service: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_requested_ms: Option<u64>,
    pub exit_code: Option<i32>,
    pub ended_ms: Option<u64>,
    pub stopped_by: Option<Actor>,
    pub error: Option<String>,
    pub pinned: bool,
}
impl Run {
    pub fn active(&self) -> bool {
        matches!(self.status.as_str(), "running" | "starting" | "stopping")
    }
    pub(crate) fn allow_control(&self, actor: Actor) -> Result<()> {
        ensure!(
            actor == Actor::Human || !self.pinned,
            "run {} is pinned for human control",
            self.id
        );
        if self.status == "lost" {
            crate::lifecycle::confirm_gone(self)?;
        }
        Ok(())
    }
}
#[derive(Serialize)]
pub struct LogPage {
    pub id: String,
    pub cursor: u64,
    pub next_cursor: u64,
    pub more: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub truncated_before: Option<u64>,
    pub text: String,
}
#[derive(Clone)]
pub struct Project {
    pub crossfade_slot: Option<crate::crossfade::Instance>,
    pub client: Option<String>,
    pub owner: Option<String>,
    pub reason: Option<String>,
    pub override_lease: bool,
    pub ports: Ports,
    pub lifetime: crate::lifetime::Lifetime,
    pub root: PathBuf,
    pub cwd: PathBuf,
    pub storage: PathBuf,
}

pub(crate) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}
pub(crate) const MAX_REASON: usize = 240;

pub(crate) fn launch_reason(text: &str) -> Result<String> {
    ensure!(
        !text.trim().is_empty()
            && !text.chars().any(char::is_control)
            && text.chars().count() <= MAX_REASON,
        "reason must be one nonempty line of at most {MAX_REASON} characters"
    );
    Ok(text.trim().to_owned())
}
pub(crate) fn json_read<T: DeserializeOwned>(path: &Path) -> Result<T> {
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}
pub(crate) fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let mut temp = NamedTempFile::new_in(path.parent().context("missing parent directory")?)?;
    serde_json::to_writer(&mut temp, value)?;
    temp.flush()?;
    #[cfg(windows)]
    {
        // Readers and file watchers can briefly deny replacement on Windows.
        // Keep the original record intact and retry the same atomic rename.
        let deadline = Instant::now() + Duration::from_millis(750);
        loop {
            match temp.persist(path) {
                Ok(_) => break,
                Err(e)
                    if matches!(e.error.raw_os_error(), Some(5 | 32 | 33))
                        && Instant::now() < deadline =>
                {
                    temp = e.file;
                    thread::sleep(Duration::from_millis(10));
                }
                Err(e) => return Err(e).with_context(|| format!("publishing {}", path.display())),
            }
        }
    }
    #[cfg(not(windows))]
    temp.persist(path)?;
    Ok(())
}
pub(crate) fn lock_file(path: &Path) -> Result<File> {
    Ok(OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)?)
}
fn locked(file: &File) -> Result<bool> {
    match file.try_lock() {
        Ok(()) => {
            file.unlock()?;
            Ok(false)
        }
        Err(std::fs::TryLockError::WouldBlock) => Ok(true),
        Err(e) => Err(e.into()),
    }
}
pub(crate) fn lock_held(path: &Path) -> Result<bool> {
    Ok(path.try_exists()? && locked(&lock_file(path)?)?)
}
pub fn check_name(name: &str) -> Result<()> {
    ensure!(
        !name.is_empty()
            && name.len() <= 80
            && !name.starts_with("r-")
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)),
        "names must contain 1–80 ASCII letters, digits, dots, underscores or hyphens; r- is reserved"
    );
    Ok(())
}

impl Project {
    pub fn open(explicit: Option<&Path>) -> Result<Self> {
        let cwd = explicit
            .map(PathBuf::from)
            .unwrap_or(env::current_dir()?)
            .canonicalize()?;
        ensure!(cwd.is_dir(), "project must be a directory");
        let root = if explicit.is_some() {
            cwd.clone()
        } else {
            cwd.ancestors()
                .find(|p| p.join("runfader.json").is_file() || p.join(".git").exists())
                .unwrap_or(&cwd)
                .to_owned()
        };
        let data = env::var_os("RUNFADER_STATE_DIR")
            .or_else(|| {
                env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join("Runfader").into())
            })
            .or_else(|| {
                env::var_os("XDG_STATE_HOME").map(|p| PathBuf::from(p).join("runfader").into())
            })
            .or_else(|| {
                env::var_os("HOME").map(|p| PathBuf::from(p).join(".local/state/runfader").into())
            })
            .context("set RUNFADER_STATE_DIR to a private local directory")?;
        let key = format!("{:x}", Sha256::digest(root.as_os_str().as_encoded_bytes()));
        let storage = std::path::absolute(PathBuf::from(data))?.join(key);
        fs::create_dir_all(&storage)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&storage, fs::Permissions::from_mode(0o700))?;
        }
        Ok(Self {
            crossfade_slot: None,
            root,
            cwd,
            storage,
            client: None,
            owner: None,
            reason: None,
            override_lease: false,
            ports: Ports::new(),
            lifetime: Default::default(),
        })
    }
    pub fn exclusive(&self) -> Result<File> {
        let guard = lock_file(&self.storage.join("project.lock"))?;
        guard.lock()?;
        Ok(guard)
    }
    pub(crate) fn try_exclusive(&self) -> Result<Option<File>> {
        let guard = lock_file(&self.storage.join("project.lock"))?;
        match guard.try_lock() {
            Ok(()) => Ok(Some(guard)),
            Err(std::fs::TryLockError::WouldBlock) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }
    pub(crate) fn read_run(&self, dir: &Path) -> Result<Run> {
        let path = dir.join("state.json");
        let mut run: Run = json_read(&path)?;
        ensure!(
            dir.file_name() == Some(std::ffi::OsStr::new(&run.id)),
            "mismatched run identity"
        );
        if run.active() && !locked(&lock_file(&dir.join("live.lock"))?)? {
            run = json_read(&path)?;
            if run.active() {
                run.status = "lost".into();
                run.error = Some("Supervisor exited without a final status".into());
            }
        }
        run.pinned = dir.join("pinned").try_exists()?;
        if run.active() && run.status != "stopping" {
            for marker in ["stop.json", "force.json"] {
                if let Ok(meta) = fs::metadata(dir.join(marker)) {
                    run.status = "stopping".into();
                    run.stop_requested_ms = meta
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                        .map(|d| d.as_millis() as u64);
                    break;
                }
            }
        }
        run.cwd = crate::lifecycle::display_path(&run.cwd);
        run.log_path = crate::lifecycle::display_path(&run.log_path);
        crate::crossfade::display_name(self, &mut run)?;
        Ok(run)
    }
    pub fn list(&self) -> Result<Vec<Run>> {
        let mut runs = Vec::new();
        for entry in fs::read_dir(&self.storage)? {
            let dir = entry?.path();
            if dir.join("state.json").is_file() {
                match self.read_run(&dir) {
                    Ok(run) => runs.push(run),
                    Err(_) if !dir.exists() => {}
                    Err(e) => return Err(e),
                }
            }
        }
        runs.sort_by(|a, b| {
            b.created_ms
                .cmp(&a.created_ms)
                .then_with(|| b.id.cmp(&a.id))
        });
        Ok(runs)
    }
    pub(crate) fn dir(&self, id: &str) -> Result<PathBuf> {
        ensure!(
            id.starts_with("r-") && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'),
            "invalid run ID"
        );
        Ok(self.storage.join(id))
    }
    pub(crate) fn resolve(&self, target: &str) -> Result<Run> {
        if target.starts_with("r-") {
            return self
                .read_run(&self.dir(target)?)
                .with_context(|| format!("unknown or unreadable run {target}"));
        }
        self.named(target)?
            .ok_or_else(|| anyhow!("no run named {target}"))
    }
    pub fn launch(
        &self,
        name: Option<String>,
        argv: Vec<String>,
        cwd: PathBuf,
        actor: Actor,
    ) -> Result<Run> {
        let _guard = self.exclusive()?;
        self.start_locked(name, argv, cwd, actor, None, None)
    }
    pub fn start_locked(
        &self,
        name: Option<String>,
        argv: Vec<String>,
        cwd: PathBuf,
        actor: Actor,
        previous: Option<&Run>,
        policy: Option<Shutdown>,
    ) -> Result<Run> {
        ensure!(
            !argv.is_empty() && !argv[0].is_empty(),
            "expected executable and arguments"
        );
        if let Some(n) = &name {
            check_name(n)?;
            if let Some(existing) = self.named(n)? {
                if previous.is_none_or(|p| p.id != existing.id) {
                    self.check_available(&existing)?;
                }
                if existing.active() {
                    port_claims::check_reuse(&existing, &self.ports)?;
                    ensure!(
                        existing.argv == argv
                            && existing.cwd == crate::lifecycle::display_path(&cwd),
                        "{n} already runs a different command or directory"
                    );
                    return Ok(existing);
                }
                existing.allow_control(actor)?;
                if existing.status == "lost" {
                    self.stop_locked(existing, actor, Control::Stop)?;
                }
            }
        }
        let ports = if self.crossfade_slot.is_some() {
            &self.ports
        } else {
            previous.map_or(&self.ports, |r| &r.reserved_ports)
        };
        port_claims::acquire(self, ports, false)?;
        let use_lifetime = actor == Actor::Agent && previous.is_none() && self.lifetime.enabled();
        if use_lifetime {
            self.lifetime.ensure_connected(self)?;
        }
        if let Err(e) = self.auto_prune_locked(previous.map(|r| r.id.as_str())) {
            eprintln!("Runfader history maintenance: {e:#}");
        }
        let created_ms = now();
        let dir = tempfile::Builder::new()
            .prefix(&format!("r-{created_ms}-"))
            .tempdir_in(&self.storage)?
            .keep();
        let id = dir
            .file_name()
            .context("invalid run directory")?
            .to_string_lossy()
            .into_owned();
        let mut slot = self
            .crossfade_slot
            .clone()
            .or_else(|| previous.and_then(|r| r.crossfade.clone()));
        if let Some(slot) = &mut slot
            && name.is_some()
        {
            slot.family.clone_from(&id);
        }
        let inherit_pin = (name.is_some() || slot.is_none()) && previous.is_some_and(|r| r.pinned);
        let run = Run {
            crossfade: slot,
            id: id.clone(),
            name,
            argv,
            cwd: crate::lifecycle::display_path(&cwd),
            actor,
            client: self.client.clone(),
            owner: self.owner.clone(),
            reason: self.reason.clone(),
            reserved_ports: ports.clone(),
            lifetime: if use_lifetime {
                self.lifetime.info()
            } else {
                None
            },
            created_ms,
            previous: previous.map(|r| r.id.clone()),
            log_path: dir.join("output.log"),
            status: "starting".into(),
            pid: None,
            process_start: None,
            stop_method: None,
            manifest_service: policy.is_some(),
            shutdown: Some(policy.unwrap_or_default()),
            stop_requested_ms: None,
            exit_code: None,
            ended_ms: None,
            stopped_by: None,
            error: None,
            pinned: inherit_pin,
        };
        if use_lifetime {
            self.lifetime.save(&dir)?;
        }
        let previous = run.previous.as_ref().map(|id| self.dir(id)).transpose()?;
        let saved = previous
            .as_deref()
            .map(crate::environment::saved)
            .transpose()?
            .flatten();
        let blob = match saved {
            Some(data) => data,
            None => crate::environment::capture()?,
        };
        let mut snapshot = NamedTempFile::new_in(&dir)?;
        snapshot.write_all(&blob)?;
        snapshot.persist(dir.join("environment.bin"))?;
        File::create(&run.log_path)?;
        if run.pinned {
            File::create(dir.join("pinned"))?;
        }
        write_json(&dir.join("intent.json"), &run)?;
        let mut command = Command::new(env::current_exe()?);
        command
            .arg("--project")
            .arg(&self.root)
            .args(["supervise", &id])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(File::create(dir.join("supervisor.log"))?);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000);
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            #[cfg(target_os = "linux")]
            unsafe {
                // Anchor the child's separate process group to a private
                // session even if its leader exits during shutdown.
                command.pre_exec(|| match libc::setsid() {
                    -1 => Err(std::io::Error::last_os_error()),
                    _ => Ok(()),
                });
            }
            #[cfg(not(target_os = "linux"))]
            command.process_group(0);
        }
        #[cfg(windows)]
        crate::windows_job::isolate_transport()?;
        let mut worker = command.spawn().context("starting supervisor")?;
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            if dir.join("state.json").exists() {
                let result = self.read_run(&dir)?;
                self.publish_name(&result)?;
                // Windows releases the process handle on drop. Long-lived Unix
                // callers must also reap their finished supervisor children.
                #[cfg(unix)]
                thread::spawn(move || {
                    let _ = worker.wait();
                });
                if result.status == "failed" && result.pid.is_none() {
                    bail!(
                        "{}: {}",
                        id,
                        result
                            .error
                            .as_deref()
                            .unwrap_or("could not launch command")
                    )
                }
                return Ok(result);
            }
            if let Some(status) = worker.try_wait()? {
                if dir.join("state.json").exists() {
                    continue;
                }
                bail!(
                    "supervisor exited ({status}); see {}",
                    dir.join("supervisor.log").display()
                );
            }
            if Instant::now() >= deadline {
                write_json(&dir.join("stop.json"), &actor)?;
                bail!("supervisor timed out for {id}, stop requested")
            }
            thread::sleep(Duration::from_millis(15));
        }
    }
    pub fn supervise(&self, id: &str) -> Result<()> {
        let dir = self.dir(id)?;
        let guard = lock_file(&dir.join("live.lock"))?;
        guard.try_lock()?;
        ensure!(!dir.join("state.json").exists(), "already supervised");
        let mut run: Run = json_read(&dir.join("intent.json"))?;
        let result = self.run_child(&dir, &mut run);
        if let Err(error) = &result {
            run.status = "failed".into();
            run.error = Some(format!("{error:#}"));
        }
        run.ended_ms = Some(now());
        if run.crossfade.is_some()
            && run.name.is_none()
            && let Err(error) = crate::crossfade::display_name(self, &mut run)
        {
            eprintln!("Runfader handoff on exit: {error:#}");
        }
        // Keep receipt retirement and final status publication under the same
        // project guard so restarts observe a consistent generation boundary.
        let _group_guard = match &result {
            Ok(Some(lifetime)) if run.status == "stopped" => {
                match lifetime.retire_claim(self, &run) {
                    Ok(guard) => guard,
                    Err(err) => {
                        eprintln!("Runfader lifetime claim cleanup: {err:#}");
                        None
                    }
                }
            }
            _ => None,
        };
        write_json(&dir.join("state.json"), &run)?;
        result.map(|_| ())
    }
    fn run_child(&self, dir: &Path, run: &mut Run) -> Result<Option<crate::lifetime::Lifetime>> {
        let _port_claims = port_claims::acquire(self, &run.reserved_ports, true)?;
        let lifetime = crate::lifetime::Lifetime::load(dir)?;
        // Keep the name exclusive even if a launching client dies before the
        // supervisor has acknowledged startup and releases the project lock.
        let slot_name = run
            .crossfade
            .as_ref()
            .map(|s| format!("{}:{}", s.service, s.port));
        let _name_guard = if let Some(name) = slot_name.as_ref().or(run.name.as_ref()) {
            let key = format!("{:x}", Sha256::digest(name.as_bytes()));
            let lock = lock_file(&self.storage.join(format!("name-{key}.lock")))?;
            lock.try_lock()
                .with_context(|| format!("{name} already has a supervisor"))?;
            Some(lock)
        } else {
            None
        };
        #[cfg(windows)]
        let job = crate::windows_job::contain_supervisor(dir)?;
        #[cfg(windows)]
        let private_console = crate::windows_job::private_console();
        #[cfg(any(windows, target_os = "linux"))]
        crate::endpoints::record_scope(dir);
        let (reader, writer) = std::io::pipe()?;
        let err = writer.try_clone()?;
        let hook_output = writer.try_clone()?;
        let snapshot = crate::environment::saved(dir)?
            .map(|b| crate::environment::restore(&b))
            .transpose()?;
        let resolved;
        let argv = if run.argv.first().map(String::as_str) == Some(crate::task::MARKER) {
            resolved =
                crate::task::child_command(self, run.argv.get(1).context("missing task recipe")?)?;
            &resolved
        } else {
            &run.argv
        };
        let executable = Path::new(&argv[0]);
        let executable = if executable.is_relative() && executable.components().count() > 1 {
            run.cwd.join(executable)
        } else {
            executable.to_owned()
        };
        let mut command = CommandWrap::with_new(executable, |cmd| {
            cmd.args(&argv[1..])
                .current_dir(&run.cwd)
                .stdin(Stdio::null())
                .stdout(writer)
                .stderr(err);
            if let Some(env) = &snapshot {
                crate::environment::apply(cmd, env);
            }
            if let Some(slot) = &run.crossfade {
                cmd.env("PORT", slot.port.to_string());
            }
        });
        #[cfg(windows)]
        {
            command.wrap(process_wrap::std::JobObject);
        }
        #[cfg(unix)]
        {
            command.wrap(process_wrap::std::ProcessGroup::leader());
        }
        let mut child = command
            .spawn()
            .with_context(|| format!("starting {}", run.argv[0]))?;
        let started = Instant::now();
        run.pid = Some(child.id());
        drop(command);
        let log_dir = dir.to_owned();
        let mut pump = Some(thread::spawn(move || {
            crate::logstore::pump(reader, &log_dir)
        }));
        run.process_start = crate::lifecycle::identity(child.id()).ok().flatten();
        run.status = "running".into();
        let mut auto_stopped = false;
        let mut next_expiry_check = started;
        let mut reported_expiry_error = false;
        let mut next_route_check = started;
        let monitor = (|| -> Result<()> {
            write_json(&dir.join("state.json"), run)?;
            loop {
                if run.crossfade.is_some() && Instant::now() >= next_route_check {
                    next_route_check = Instant::now() + Duration::from_millis(350);
                    if let Err(e) = crate::crossfade::tick(self, dir, run, started) {
                        // Keep serving through transient storage errors.
                        if !reported_expiry_error {
                            eprintln!("Runfader handoff: {e:#}");
                        }
                        reported_expiry_error = true;
                    }
                }
                if dir.join("stop.json").is_file() || dir.join("force.json").is_file() {
                    StopContext {
                        dir,
                        env: snapshot.as_deref(),
                        output: &hook_output,
                        #[cfg(windows)]
                        job,
                        #[cfg(windows)]
                        private_console,
                    }
                    .finish(run, child.as_mut())?;
                    break;
                }
                if pump.as_ref().is_some_and(|p| p.is_finished()) {
                    pump.take()
                        .unwrap()
                        .join()
                        .map_err(|_| anyhow!("log writer stopped unexpectedly"))??;
                }
                if let Some(status) = child.inner_mut().try_wait()? {
                    run.exit_code = status.code();
                    run.status = if status.success() { "exited" } else { "failed" }.into();
                    break;
                }
                if Instant::now() >= next_expiry_check && lifetime.expired(self, started) {
                    next_expiry_check = Instant::now() + Duration::from_secs(1);
                    match lifetime.request_stop(self, dir, run) {
                        Ok(true) => {
                            auto_stopped = true;
                            continue;
                        }
                        Err(err) if !reported_expiry_error => {
                            reported_expiry_error = true;
                            eprintln!("Runfader lifetime stop request: {err:#}");
                        }
                        _ => {}
                    }
                }
                thread::sleep(POLL);
            }
            Ok(())
        })();
        // A launcher that exits while leaving children behind ends its whole managed run.
        drop(hook_output);
        if run.status != "stopped" {
            let _ = child.start_kill();
        }
        drop(child);
        if let Some(pump) = pump {
            let deadline = Instant::now() + Duration::from_secs(2);
            while !pump.is_finished() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(5));
            }
            ensure!(
                pump.is_finished(),
                "log stream remained open after managed process tree exited"
            );
            pump.join()
                .map_err(|_| anyhow!("log writer stopped unexpectedly"))??;
        }
        monitor?;
        Ok(auto_stopped.then_some(lifetime))
    }
    pub fn pin(&self, target: &str, on: bool) -> Result<Run> {
        let _guard = self.exclusive()?;
        let mut run = self.resolve(target)?;
        ensure!(
            run.crossfade.is_none() || run.name.is_some() || !run.active(),
            "candidate is still warming up"
        );
        let path = self.dir(&run.id)?.join("pinned");
        if on {
            File::create(path)?;
        } else if path.exists() {
            fs::remove_file(path)?;
        }
        run.pinned = on;
        Ok(run)
    }
    pub(crate) fn transition_guard(&self, run: &Run) -> Result<File> {
        let guard = lock_file(&self.dir(&run.id)?.join("transition.lock"))?;
        guard
            .try_lock()
            .with_context(|| format!("{} is being restarted or taken down", run.id))?;
        Ok(guard)
    }
    pub(crate) fn transitioning(&self, run: &Run) -> Result<bool> {
        let path = self.dir(&run.id)?.join("transition.lock");
        lock_held(&path)
    }
    pub(crate) fn check_available(&self, run: &Run) -> Result<()> {
        ensure!(
            run.status != "stopping" && !self.transitioning(run)?,
            "{} is stopping or changing generation",
            run.id
        );
        Ok(())
    }
    pub fn stop(&self, target: &str, actor: Actor, action: Control) -> Result<Run> {
        let _guard = self.exclusive()?;
        self.stop_locked(self.resolve(target)?, actor, action)
    }
    pub fn stop_agent_runs(&self) -> Result<usize> {
        // Pin, launch and restart take this same lock. Select and mark exact
        // generations together, then let their supervisors drain independently.
        let _guard = self.exclusive()?;
        let mut requested = 0;
        let mut errors = Vec::new();
        for run in self.list()? {
            if run.actor != Actor::Agent
                || run.pinned
                || !matches!(run.status.as_str(), "starting" | "running")
            {
                continue;
            }
            let id = run.id.clone();
            match self.stop_locked(run, Actor::Human, Control::Stop) {
                Ok(_) => requested += 1,
                Err(e) => errors.push(format!("{id}: {e:#}")),
            }
        }
        ensure!(
            errors.is_empty(),
            "Stop requested for {requested} agent runs. Errors: {}",
            errors.join(", ")
        );
        Ok(requested)
    }
    fn stop_locked(&self, mut run: Run, actor: Actor, action: Control) -> Result<Run> {
        let reason = self.authorize(&run, actor, action)?;
        let dir = self.dir(&run.id)?;
        if run.status == "lost" {
            if let Some(reason) = reason {
                self.record_override(&dir, action, reason)?;
            }
            run.status = "stopped".into();
            run.stopped_by = Some(actor);
            run.ended_ms = Some(now());
            run.stop_method = Some("recovered".into());
            write_json(&self.dir(&run.id)?.join("state.json"), &run)?;
            return Ok(run);
        }
        if !run.active() {
            return Ok(run);
        }
        let force = action == Control::ForceStop;
        ensure!(
            !force || run.shutdown.is_some(),
            "this supervisor predates force stop; use ordinary stop for this generation"
        );
        let marker = dir.join(if force { "force.json" } else { "stop.json" });
        let signal = !marker.is_file() && (force || !dir.join("force.json").is_file());
        if (signal || matches!(action, Control::Restart | Control::Down))
            && let Some(reason) = reason
        {
            self.record_override(&dir, action, reason)?;
        }
        if signal {
            write_json(&marker, &actor)?;
        }
        self.read_run(&dir)
    }
    pub(crate) fn wait_for_stop(&self, mut run: Run) -> Result<Run> {
        let dir = self.dir(&run.id)?;
        while run.active() {
            thread::sleep(POLL);
            run = self.read_run(&dir)?;
        }
        ensure!(run.status != "lost", "supervisor disappeared during stop");
        Ok(run)
    }
    pub fn restart(&self, target: &str, actor: Actor) -> Result<Run> {
        let guard = self.exclusive()?;
        let run = self.resolve(target)?;
        ensure!(
            run.crossfade.is_none() || run.name.is_some(),
            "restart the named service instead of an unpublished candidate"
        );
        self.authorize(&run, actor, Control::Restart)?;
        let _transition = self.transition_guard(&run)?;
        if let Some(name) = &run.name {
            ensure!(
                self.resolve(name)?.id == run.id,
                "a newer run of {name} exists; restart the latest run"
            );
        }
        if let Some(blob) = crate::environment::saved(&self.dir(&run.id)?)? {
            crate::environment::restore(&blob)?;
        }
        let policy = crate::services::restart_policy(self, &run)?;
        let pending = self.stop_locked(run, actor, Control::Restart)?;
        drop(guard);
        let old = self.wait_for_stop(pending)?;
        let _guard = self.exclusive()?;
        let old = self.resolve(&old.id)?;
        old.allow_control(actor)?;
        if let Some(name) = &old.name {
            ensure!(
                self.resolve(name)?.id == old.id,
                "a newer run of {name} exists"
            );
        }
        let next = self.start_locked(
            old.name.clone(),
            old.argv.clone(),
            old.cwd.clone(),
            actor,
            Some(&old),
            policy,
        )?;
        crate::services::transfer(self, &old.id, &next)?;
        Ok(next)
    }
    pub fn wait(&self, target: &str, seconds: u64) -> Result<Run> {
        ensure!(seconds <= 120, "timeout must be at most 120 seconds");
        let mut run = self.resolve(target)?;
        let dir = self.dir(&run.id)?;
        let deadline = Instant::now() + Duration::from_secs(seconds);
        while run.active() && Instant::now() < deadline {
            thread::sleep(POLL);
            run = self.read_run(&dir)?;
        }
        Ok(run)
    }
    pub fn logs(&self, target: &str, cursor: Option<u64>) -> Result<LogPage> {
        self.log_page(target, cursor, PAGE)
    }
    pub fn log_page(&self, target: &str, cursor: Option<u64>, max_bytes: u64) -> Result<LogPage> {
        crate::logstore::read(&self.resolve(target)?, cursor, max_bytes, false)
    }
    pub fn plain_logs(&self, target: &str, cursor: Option<u64>, max_bytes: u64) -> Result<LogPage> {
        crate::logstore::read(&self.resolve(target)?, cursor, max_bytes, true)
    }
}
