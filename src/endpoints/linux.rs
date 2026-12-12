use super::{Ports, Project, Run, Scope};
use std::{
    collections::HashMap,
    fs::{self, File},
    io::{BufRead, BufReader},
    os::fd::AsRawFd,
    path::{Path, PathBuf},
};

struct Stat {
    state: u8,
    group: u32,
    session: u32,
    start: u64,
    ticks: u64,
    rss: Option<u64>,
}

impl Stat {
    fn read(process: &Path) -> Option<Self> {
        let bytes = fs::read(process.join("stat")).ok()?;
        // The parenthesized command can contain spaces, ')' and non-UTF-8 bytes.
        let end = bytes.iter().rposition(|&b| b == b')')?;
        let mut fields = std::str::from_utf8(&bytes[end + 1..])
            .ok()?
            .split_whitespace();
        let state = fields.next()?.as_bytes()[0];
        let group = fields.nth(1)?.parse().ok()?;
        let session = fields.next()?.parse().ok()?;
        let user: u64 = fields.nth(7)?.parse().ok()?;
        let kernel: u64 = fields.next()?.parse().ok()?;
        let start = fields.nth(6)?.parse().ok()?;
        let rss = fields.nth(1).and_then(|v| v.parse().ok());
        Some(Self {
            state,
            group,
            session,
            start,
            ticks: user.saturating_add(kernel),
            rss,
        })
    }

    fn live(&self) -> bool {
        !matches!(self.state, b'Z' | b'X' | b'x')
    }
}

enum Anchor {
    Session(Scope),
    Leader { pid: u32, start: u64 },
}

impl Anchor {
    fn valid(&self) -> bool {
        match self {
            Self::Session(scope) => Stat::read(Path::new(&format!("/proc/{}", scope.pid)))
                .is_some_and(|stat| {
                    stat.live() && stat.start == scope.start && stat.session == scope.pid
                }),
            Self::Leader { pid, start } => Stat::read(Path::new(&format!("/proc/{pid}")))
                .is_some_and(|stat| stat.group == *pid && stat.start == *start),
        }
    }

    fn matches(&self, stat: &Stat) -> bool {
        match self {
            Self::Session(scope) => stat.session == scope.pid,
            Self::Leader { .. } => true,
        }
    }
}

pub(super) fn listeners(mut visit: impl FnMut(u64, u16)) -> std::io::Result<()> {
    for path in ["/proc/self/net/tcp", "/proc/self/net/tcp6"] {
        let file = match File::open(path) {
            Err(e) if path.ends_with("tcp6") && e.kind() == std::io::ErrorKind::NotFound => {
                continue;
            }
            result => result?,
        };
        for line in BufReader::new(file).lines().skip(1) {
            let line = line?;
            let mut fields = line.split_whitespace();
            let Some(local) = fields.nth(1) else { continue };
            // Linux TCP_LISTEN is state 0A. Inodes tie rows to a process's open FDs.
            if fields.nth(1) != Some("0A") {
                continue;
            }
            if let Some((_, port)) = local.rsplit_once(':')
                && let Ok(port) = u16::from_str_radix(port, 16)
                && let Some(inode) = fields.nth(5).and_then(|field| field.parse().ok())
            {
                visit(inode, port);
            }
        }
    }
    Ok(())
}

fn socket_inode(fd: PathBuf) -> Option<u64> {
    fs::read_link(fd)
        .ok()?
        .to_str()?
        .strip_prefix("socket:[")?
        .strip_suffix(']')?
        .parse()
        .ok()
}

fn anchors(project: &Project, runs: &[Run]) -> HashMap<u32, (usize, Anchor)> {
    let mut groups = HashMap::new();
    for (row, run) in runs.iter().enumerate().filter(|(_, run)| run.active()) {
        let Some(pid) = run.pid else { continue };
        let anchor = match Scope::read(project, run) {
            Some(scope) => Anchor::Session(scope),
            None => {
                let Some(start) = run.process_start else {
                    continue;
                };
                Anchor::Leader { pid, start }
            }
        };
        if anchor.valid() {
            groups.insert(pid, (row, anchor));
        }
    }
    groups
}

pub(crate) fn sample(project: &Project, runs: &[Run]) -> Vec<crate::metrics::Tree> {
    let groups = anchors(project, runs);
    let mut trees: Vec<crate::metrics::Tree> = runs.iter().map(|_| Default::default()).collect();
    if groups.is_empty() {
        return trees;
    }
    let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    if hz <= 0 || page <= 0 {
        return trees;
    }
    let Ok(processes) = fs::read_dir("/proc") else {
        return trees;
    };
    for entry in processes.flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        let Some(stat) = Stat::read(&entry.path()) else {
            continue;
        };
        let Some((row, anchor)) = groups.get(&stat.group) else {
            continue;
        };
        if !stat.live() || !anchor.matches(&stat) {
            continue;
        }
        let cpu_ns = (u128::from(stat.ticks) * 1_000_000_000 / hz as u128) as u64;
        let rss = stat.rss.and_then(|n| n.checked_mul(page as u64));
        trees[*row]
            .members
            .insert((pid, stat.start), crate::metrics::Counter { cpu_ns, rss });
    }
    for (_, (row, anchor)) in groups {
        if !anchor.valid() {
            trees[row] = Default::default();
        }
    }
    trees
}

pub(super) fn ports(project: &Project, runs: &[Run], exclusive: Option<u16>) -> Ports {
    let groups = anchors(project, runs);
    let mut found = Ports::new();
    if groups.is_empty() {
        return found;
    }
    let mut listeners = HashMap::new();
    let mut unowned = std::collections::BTreeSet::new();
    let scanned = self::listeners(|inode, port| {
        if exclusive == Some(port) {
            unowned.insert(inode);
        }
        listeners.insert(inode, port);
    });
    if listeners.is_empty() || (exclusive.is_some() && scanned.is_err()) {
        return found;
    }
    let Ok(processes) = fs::read_dir("/proc") else {
        return found;
    };
    for entry in processes.flatten() {
        if entry.file_name().to_string_lossy().parse::<u32>().is_err() {
            continue;
        }
        let path = entry.path();
        let Some(stat) = Stat::read(&path) else {
            continue;
        };
        let Some((row, anchor)) = groups.get(&stat.group) else {
            continue;
        };
        if !stat.live() || !anchor.matches(&stat) {
            continue;
        }
        // Relative lookups through the proc directory handle cannot silently
        // switch to a different process if its numeric PID is reused.
        let Ok(process) = File::open(path) else {
            continue;
        };
        let pinned = PathBuf::from(format!("/proc/self/fd/{}", process.as_raw_fd()));
        if !same_member(&pinned, &stat) {
            continue;
        }
        let Ok(entries) = fs::read_dir(pinned.join("fd")) else {
            continue;
        };
        let open: Vec<_> = entries
            .flatten()
            .filter_map(|entry| socket_inode(entry.path()))
            .filter_map(|inode| listeners.get(&inode).map(|port| (inode, *port)))
            .collect();
        if !open.is_empty() && same_member(&pinned, &stat) {
            let row = found.entry(*row).or_default();
            for (inode, port) in open {
                unowned.remove(&inode);
                row.insert(port);
            }
        }
    }
    for (_, (row, anchor)) in groups {
        if !anchor.valid() {
            found.remove(&row);
        }
    }
    if unowned.is_empty() {
        found
    } else {
        Ports::new()
    }
}

fn same_member(path: &Path, original: &Stat) -> bool {
    Stat::read(path).is_some_and(|stat| {
        stat.live()
            && stat.group == original.group
            && stat.session == original.session
            && stat.start == original.start
    })
}
