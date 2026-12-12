use crate::{
    endpoints, metrics, services,
    store::{Project, Run},
    task,
};
use anyhow::{Result, ensure};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    io::Write,
    process::{Command, Stdio},
};

pub(super) fn clean(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}') {
                ' '
            } else {
                c
            }
        })
        .collect()
}

pub(super) fn label(run: &Run) -> String {
    if run.name.is_none() {
        let args = &run.argv;
        if (args.len() == 3 && args[0] == "/bin/sh" && args[1] == "-c")
            || (args.len() == 5
                && args[..4]
                    == [
                        "powershell.exe",
                        "-NoProfile",
                        "-NonInteractive",
                        "-Command",
                    ])
        {
            return clean(&args[args.len() - 1]);
        }
    }
    let task = run.argv.first().is_some_and(|s| s == task::MARKER);
    let name = if task {
        run.argv.get(2)
    } else {
        run.name.as_ref()
    };
    clean(&name.cloned().unwrap_or_else(|| run.argv.join(" ")))
}

#[derive(Default)]
pub(super) struct Snapshot {
    pub runs: Vec<Run>,
    pub groups: BTreeMap<String, Vec<String>>,
    pub metrics: HashMap<String, Value>,
    pub ports: HashMap<String, String>,
    pub warning: Option<String>,
}

impl Snapshot {
    pub fn read(project: &Project) -> Result<Self> {
        let mut inventory = project.inventory()?;
        let mut warning = (!inventory.issues.is_empty())
            .then(|| format!("{} unreadable records · run doctor", inventory.issues.len()));
        let groups = services::memberships(project).unwrap_or_else(|e| {
            warning = Some(format!("Groups unavailable · {e}"));
            BTreeMap::new()
        });
        inventory.runs.sort_by_key(|r| !r.active());
        let active = &inventory.runs[..inventory.runs.partition_point(Run::active)];
        let stats = metrics::sample_runs(project, active, false)?;
        let mut metrics = HashMap::new();
        for row in stats["runs"].as_array().into_iter().flatten() {
            if let Some(id) = row["id"].as_str() {
                metrics.insert(id.to_owned(), row.clone());
            }
        }
        let ports = endpoints::observed_ports(project, active)
            .into_iter()
            .map(|(index, items)| {
                (
                    active[index].id.clone(),
                    items
                        .iter()
                        .map(u16::to_string)
                        .collect::<Vec<_>>()
                        .join(", "),
                )
            })
            .collect();
        Ok(Self {
            runs: inventory.runs,
            groups,
            metrics,
            ports,
            warning,
        })
    }
    pub fn get(&self, id: &str) -> Option<&Run> {
        self.runs.iter().find(|r| r.id == id)
    }
}

#[derive(Default)]
pub(super) struct Samples {
    pub pid: Option<u32>,
    pub cpu: VecDeque<f64>,
    pub memory: VecDeque<f64>,
}
impl Samples {
    pub fn push(&mut self, run: &Run, row: &Value) {
        if row["pid"].as_u64() != run.pid.map(u64::from) {
            return;
        }
        if self.pid != run.pid {
            *self = Self {
                pid: run.pid,
                ..Self::default()
            };
        }
        for (buffer, key) in [
            (&mut self.cpu, "cpu_percent"),
            (&mut self.memory, "rss_bytes"),
        ] {
            if let Some(value) = row[key].as_f64() {
                if buffer.len() >= 32 {
                    buffer.pop_front();
                }
                buffer.push_back(value);
            }
        }
    }
}

// Action subprocesses keep long startup probes and shutdown hooks off the
// rendering thread. All lifecycle operations still go through the public CLI.
pub(super) fn execute(project: &Project, args: &[String], input: Option<Value>) -> Result<Value> {
    let mut command = Command::new(std::env::current_exe()?);
    command
        .current_dir(&project.root)
        .args(["--json", "--project"])
        .arg(&project.root)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        });
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let mut child = command.spawn()?;
    let sent = if let Some(input) = input {
        child
            .stdin
            .take()
            .expect("piped task input")
            .write_all(input.to_string().as_bytes())
    } else {
        Ok(())
    };
    let out = child.wait_with_output()?;
    ensure!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
    sent?;
    Ok(serde_json::from_slice(&out.stdout)?)
}

pub(super) fn shell(line: String) -> Vec<String> {
    #[cfg(windows)]
    let args = [
        "run",
        "--",
        "powershell.exe",
        "-NoProfile",
        "-NonInteractive",
        "-Command",
    ];
    #[cfg(not(windows))]
    let args = ["run", "--", "/bin/sh", "-c"];
    args.into_iter().map(str::to_owned).chain([line]).collect()
}
