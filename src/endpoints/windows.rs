use super::{Ports, Project, Run, Scope};
use crate::windows_job::{self, LiveProcess};
use ::windows::Win32::{
    Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_NOT_SUPPORTED, ERROR_SUCCESS},
    NetworkManagement::IpHelper::{
        GetExtendedTcpTable, MIB_TCP6ROW_OWNER_PID, MIB_TCPROW_OWNER_PID,
        TCP_TABLE_OWNER_PID_LISTENER,
    },
    Networking::WinSock::{ADDRESS_FAMILY, AF_INET, AF_INET6},
};
use std::{collections::HashMap, io, mem};

fn live_owner(pid: u32, start: u64) -> Option<LiveProcess> {
    let process = LiveProcess::open(pid).ok()??;
    (process.start().ok()? == start).then_some(process)
}

fn job_owners(project: &Project, run: &Run) -> Option<(LiveProcess, windows_job::Members)> {
    let scope = Scope::read(project, run)?;
    let supervisor = live_owner(scope.pid, scope.start)?;
    let members = windows_job::members(&project.dir(&run.id).ok()?, scope.pid, &supervisor).ok()?;
    Some((supervisor, members))
}

pub(crate) fn sample(project: &Project, runs: &[Run]) -> Vec<crate::metrics::Tree> {
    runs.iter()
        .map(|run| {
            let mut tree = crate::metrics::Tree::default();
            if !run.active() || run.pid.is_none() {
                return tree;
            }
            if let Some((supervisor, members)) = job_owners(project, run) {
                tree.partial = members.partial;
                for (pid, process) in members.processes {
                    if let Ok((start, counter)) = process.counters() {
                        tree.members.insert((pid, start), counter);
                    } else {
                        tree.partial = true;
                    }
                }
                if !supervisor.alive().unwrap_or(false) {
                    return Default::default();
                }
            } else if let (Some(pid), Some(start)) = (run.pid, run.process_start)
                && let Some(process) = live_owner(pid, start)
                && let Ok((_, counter)) = process.counters()
            {
                tree.partial = true;
                tree.members.insert((pid, start), counter);
            }
            tree
        })
        .collect()
}

pub(super) fn ports(project: &Project, runs: &[Run], exclusive: Option<u16>) -> Ports {
    let mut owners: HashMap<u32, Vec<(usize, LiveProcess)>> = HashMap::new();
    let mut supervisors = HashMap::new();
    for (row, run) in runs.iter().enumerate().filter(|(_, run)| run.active()) {
        if let Some((supervisor, members)) = job_owners(project, run) {
            supervisors.insert(row, supervisor);
            for (pid, process) in members.processes {
                owners.entry(pid).or_default().push((row, process));
            }
        } else if let (Some(pid), Some(start)) = (run.pid, run.process_start)
            && let Some(process) = live_owner(pid, start)
        {
            // A legacy or inaccessible job can still report its known main PID.
            owners.entry(pid).or_default().push((row, process));
        }
    }
    let mut found = Ports::new();
    if owners.is_empty() {
        return found;
    }
    let mut foreign = false;
    let scanned = listeners(|pid, port| {
        let mut owned = false;
        if let Some(runs) = owners.get(&pid) {
            for (row, process) in runs {
                if process.alive().unwrap_or(false) {
                    owned = true;
                    found.entry(*row).or_default().insert(port);
                }
            }
        }
        foreign |= exclusive == Some(port) && !owned;
    });
    if exclusive.is_some() && (foreign || scanned.is_err()) {
        return Ports::new();
    }
    found.retain(|row, _| {
        supervisors
            .get(row)
            .is_none_or(|supervisor| supervisor.alive().unwrap_or(false))
    });
    found
}

pub(super) fn listeners(mut visit: impl FnMut(u32, u16)) -> io::Result<()> {
    const WORD: usize = mem::size_of::<u32>();
    for (family, stride, owner, local_port) in [
        (
            AF_INET,
            mem::size_of::<MIB_TCPROW_OWNER_PID>() / WORD,
            mem::offset_of!(MIB_TCPROW_OWNER_PID, dwOwningPid) / WORD,
            mem::offset_of!(MIB_TCPROW_OWNER_PID, dwLocalPort) / WORD,
        ),
        (
            AF_INET6,
            mem::size_of::<MIB_TCP6ROW_OWNER_PID>() / WORD,
            mem::offset_of!(MIB_TCP6ROW_OWNER_PID, dwOwningPid) / WORD,
            mem::offset_of!(MIB_TCP6ROW_OWNER_PID, dwLocalPort) / WORD,
        ),
    ] {
        let table = match tcp_table(family) {
            Err(e)
                if family == AF_INET6 && e.raw_os_error() == Some(ERROR_NOT_SUPPORTED.0 as i32) =>
            {
                continue;
            }
            result => result?,
        };
        let [count, rows @ ..] = table.as_slice() else {
            continue;
        };
        for entry in rows.chunks_exact(stride).take(*count as usize) {
            visit(entry[owner], u16::from_be(entry[local_port] as u16));
        }
    }
    Ok(())
}

fn tcp_table(family: ADDRESS_FAMILY) -> io::Result<Vec<u32>> {
    const WORD: usize = mem::size_of::<u32>();
    let mut size = 16 * 1024;
    // The list can grow between the size response and the following call.
    for _ in 0..4 {
        let mut buffer = vec![0u32; (size as usize).div_ceil(WORD)];
        let status = unsafe {
            GetExtendedTcpTable(
                Some(buffer.as_mut_ptr().cast()),
                &mut size,
                false,
                family.0.into(),
                TCP_TABLE_OWNER_PID_LISTENER,
                0,
            )
        };
        if status == ERROR_SUCCESS.0 {
            return Ok(buffer);
        }
        if status != ERROR_INSUFFICIENT_BUFFER.0 || size > 64 * 1024 * 1024 {
            return Err(io::Error::from_raw_os_error(status as i32));
        }
    }
    Err(io::Error::other(
        "TCP listener table changed during inspection",
    ))
}
