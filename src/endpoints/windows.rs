use super::{Ports, Project, Run, Scope};
use crate::windows_job::{self, LiveProcess};
use ::windows::Win32::{
    Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS},
    NetworkManagement::IpHelper::{
        GetExtendedTcpTable, MIB_TCP6ROW_OWNER_PID, MIB_TCPROW_OWNER_PID,
        TCP_TABLE_OWNER_PID_LISTENER,
    },
    Networking::WinSock::{ADDRESS_FAMILY, AF_INET, AF_INET6},
};
use std::{collections::HashMap, mem};

fn live_owner(pid: u32, start: u64) -> Option<LiveProcess> {
    let process = LiveProcess::open(pid).ok()??;
    (process.start().ok()? == start).then_some(process)
}

fn job_owners(project: &Project, run: &Run) -> Option<(LiveProcess, Vec<(u32, LiveProcess)>)> {
    let scope = Scope::read(project, run)?;
    let supervisor = live_owner(scope.pid, scope.start)?;
    let members = windows_job::members(&project.dir(&run.id).ok()?, scope.pid, &supervisor).ok()?;
    Some((supervisor, members))
}

pub(super) fn ports(project: &Project, runs: &[Run]) -> Ports {
    let mut owners: HashMap<u32, Vec<(usize, LiveProcess)>> = HashMap::new();
    let mut supervisors = HashMap::new();
    for (row, run) in runs.iter().enumerate().filter(|(_, run)| run.active()) {
        if let Some((supervisor, members)) = job_owners(project, run) {
            supervisors.insert(row, supervisor);
            for (pid, process) in members {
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
        let Some(table) = tcp_table(family) else {
            continue;
        };
        let [count, rows @ ..] = table.as_slice() else {
            continue;
        };
        for entry in rows.chunks_exact(stride).take(*count as usize) {
            if let Some(runs) = owners.get(&entry[owner]) {
                let port = u16::from_be(entry[local_port] as u16);
                for (row, process) in runs {
                    // Discard a PID if its original live process exited while
                    // taking the TCP snapshot.
                    if process.alive().unwrap_or(false) {
                        found.entry(*row).or_default().insert(port);
                    }
                }
            }
        }
    }
    found.retain(|row, _| {
        supervisors
            .get(row)
            .is_none_or(|supervisor| supervisor.alive().unwrap_or(false))
    });
    found
}

fn tcp_table(family: ADDRESS_FAMILY) -> Option<Vec<u32>> {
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
            return Some(buffer);
        }
        if status != ERROR_INSUFFICIENT_BUFFER.0 || size > 64 * 1024 * 1024 {
            break;
        }
    }
    None
}
