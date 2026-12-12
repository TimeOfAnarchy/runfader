//! Two short samples, one per project. No history or background sampler on disk.
//! CPU is the sum of elapsed user and kernel time (100% = one logical CPU).
use crate::store::{Project, Run, now};
use anyhow::Result;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    thread,
    time::{Duration, Instant},
};

#[derive(Default)]
pub(crate) struct Tree {
    // Match the creation timestamp as well as the PID across both samples.
    pub members: BTreeMap<(u32, u64), Counter>,
    pub partial: bool,
}
pub(crate) struct Counter {
    pub cpu_ns: u64,
    pub rss: Option<u64>,
}

fn usage(previous: &Tree, current: &Tree, elapsed: Duration) -> (Option<f64>, Option<u64>, bool) {
    let mut cpu = 0u64;
    let mut ram = 0u64;
    let mut matched = 0;
    let mut measured = 0;
    for (key, counter) in &current.members {
        if let Some(old) = previous.members.get(key)
            && let Some(diff) = counter.cpu_ns.checked_sub(old.cpu_ns)
        {
            cpu = cpu.saturating_add(diff);
            matched += 1;
        }
        if let Some(bytes) = counter.rss {
            ram = ram.saturating_add(bytes);
            measured += 1;
        }
    }
    let partial = previous.partial
        || current.partial
        || current.members.is_empty()
        || matched != current.members.len()
        || measured != current.members.len()
        || matched != previous.members.len();
    let percent = (matched > 0 && !elapsed.is_zero())
        .then(|| (cpu as f64 * 1000.0 / elapsed.as_nanos() as f64).round() / 10.);
    (percent, (measured > 0).then_some(ram), partial)
}

pub fn stats(project: &Project, target: Option<&str>) -> Result<Value> {
    let runs = match target {
        Some(id) => vec![project.resolve(id)?],
        None => project.active_runs()?,
    };
    sample_runs(project, &runs, target.is_some())
}

pub(crate) fn sample_runs(project: &Project, runs: &[Run], targeted: bool) -> Result<Value> {
    let started = Instant::now();
    let first = crate::endpoints::sample(project, runs);
    if first.iter().any(|tree| !tree.members.is_empty()) {
        thread::sleep(Duration::from_millis(250));
    }
    let elapsed = started.elapsed();
    let last = crate::endpoints::sample(project, runs);
    let mut rows = Vec::new();
    for ((run, old), new) in runs.iter().zip(&first).zip(&last) {
        let current = match project.resolve(&run.id) {
            Ok(current) => current,
            Err(_) if !targeted => continue,
            Err(e) => return Err(e),
        };
        if !targeted && !current.active() {
            continue;
        }
        let same = same_attempt(run, &current);
        let (cpu, ram, partial) = if same {
            usage(old, new, elapsed)
        } else {
            (None, None, true)
        };
        let mut row = json!({
            "id":current.id,"name":current.name,"pid":current.pid.filter(|_|current.active()),"status":current.status,
            "cpu_percent":cpu, "rss_bytes":ram, "processes":if same {new.members.len()} else {0},
            "actor":current.actor,"owner":current.owner,"pinned":current.pinned,
            "pending_restart":current.status=="stopping" && project.pending_restart(&current).ok().flatten().is_some()
        });
        if partial {
            row["partial"] = json!(true);
        }
        rows.push(row);
    }
    Ok(json!({"sample_ms":elapsed.as_millis(),"sampled_ms":now(),"runs":rows}))
}

fn same_attempt(before: &Run, after: &Run) -> bool {
    before.active()
        && after.active()
        && before.pid.is_some()
        && before.pid == after.pid
        && before.process_start == after.process_start
}

pub fn print(value: &Value) {
    println!("{:>9}  {:>10}  {:>5}  RUN", "CPU", "RAM", "PROCS");
    for r in value["runs"].as_array().into_iter().flatten() {
        let cpu = r["cpu_percent"]
            .as_f64()
            .map(|n| format!("{n:.1}%"))
            .unwrap_or_else(|| "-".into());
        let ram = r["rss_bytes"]
            .as_u64()
            .map(|n| format!("{:.1} MiB", n as f64 / 1048576.))
            .unwrap_or_else(|| "-".into());
        println!(
            "{cpu:>9}  {ram:>10}  {:>5}  {}  {}{}",
            r["processes"].as_u64().unwrap_or_default(),
            r["name"].as_str().unwrap_or(""),
            r["id"].as_str().unwrap_or_default(),
            if r["partial"] == true {
                " (partial)"
            } else {
                ""
            }
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn missing_memory_is_not_reported_as_zero() {
        let mut sample = Tree::default();
        sample.members.insert(
            (42, 1),
            Counter {
                cpu_ns: 0,
                rss: None,
            },
        );
        assert_eq!(
            usage(&sample, &sample, Duration::from_secs(1)),
            (Some(0.), None, true)
        );
        sample.members.insert(
            (43, 1),
            Counter {
                cpu_ns: 0,
                rss: Some(4096),
            },
        );
        assert_eq!(
            usage(&sample, &sample, Duration::from_secs(1)),
            (Some(0.), Some(4096), true)
        );
    }

    #[test]
    fn sums_cpu_across_children_and_does_not_count_recycled_pids() {
        let sample = |items: &[(u32, u64, u64, u64)]| Tree {
            partial: false,
            members: items
                .iter()
                .map(|&(pid, start, cpu, rss)| {
                    (
                        (pid, start),
                        Counter {
                            cpu_ns: cpu,
                            rss: Some(rss),
                        },
                    )
                })
                .collect(),
        };
        let before = sample(&[(1, 100, 0, 50), (2, 200, 40, 50)]);
        let after = sample(&[(1, 100, 700_000_000, 20), (2, 200, 800_000_040, 100)]);
        assert_eq!(
            usage(&before, &after, Duration::from_secs(1)),
            (Some(150.), Some(120), false)
        );
        let changed = sample(&[(1, 400, 900_000_000, 50)]);
        assert_eq!(
            usage(&before, &changed, Duration::from_secs(1)),
            (None, Some(50), true)
        );
    }
}
