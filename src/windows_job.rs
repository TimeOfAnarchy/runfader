use anyhow::Result;
use sha2::{Digest, Sha256};
use std::{
    os::windows::io::{AsRawHandle, FromRawHandle, IntoRawHandle, OwnedHandle},
    path::Path,
};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};
use windows::Win32::System::Console::{
    GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
};

// Pipe-based clients wait for EOF even after the CLI exits. A detached
// supervisor must not inherit a second copy of its caller's transport.
pub fn isolate_transport() -> Result<()> {
    for which in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        if let Ok(handle) = unsafe { GetStdHandle(which) }
            && !handle.is_invalid()
        {
            unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT.0, Default::default()) }?;
        }
    }
    Ok(())
}
use windows::Win32::System::{
    JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    },
    Threading::GetCurrentProcess,
};

fn job_name(dir: &Path) -> windows::core::HSTRING {
    let hash = Sha256::digest(dir.as_os_str().as_encoded_bytes());
    windows::core::HSTRING::from(format!("Local\\Runfader-{hash:x}"))
}

// Windows closes the supervisor's non-inheritable handle on exit and kills the
// contained tree when the last handle closes. Observers only hold a QUERY
// handle for the duration of the membership snapshot.
pub fn contain_supervisor(dir: &Path) -> Result<HANDLE> {
    use windows::Win32::Foundation::{
        ERROR_ALREADY_EXISTS, ERROR_SUCCESS, GetLastError, SetLastError,
    };
    unsafe {
        SetLastError(ERROR_SUCCESS);
        let named = CreateJobObjectW(None, &job_name(dir));
        let occupied = GetLastError() == ERROR_ALREADY_EXISTS;
        let owned = match named {
            Ok(job) if !occupied => OwnedHandle::from_raw_handle(job.0),
            other => {
                if let Ok(existing) = other {
                    drop(OwnedHandle::from_raw_handle(existing.0));
                }
                // Job visibility is best effort. Containment still applies.
                OwnedHandle::from_raw_handle(CreateJobObjectW(None, None)?.0)
            }
        };
        let job = HANDLE(owned.as_raw_handle());
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &info as *const _ as _,
            std::mem::size_of_val(&info) as u32,
        )?;
        AssignProcessToJobObject(job, GetCurrentProcess())?;
        // Closing on function return would terminate this supervisor as well.
        Ok(HANDLE(owned.into_raw_handle()))
    }
}

pub fn tree_empty(job: HANDLE) -> Result<bool> {
    use windows::Win32::System::JobObjects::{
        JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JobObjectBasicAccountingInformation,
        QueryInformationJobObject,
    };
    let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
    unsafe {
        QueryInformationJobObject(
            Some(job),
            JobObjectBasicAccountingInformation,
            &mut info as *mut _ as _,
            std::mem::size_of_val(&info) as u32,
            None,
        )?;
    }
    Ok(info.ActiveProcesses <= 1)
}
unsafe extern "system" fn handle_interrupt(kind: u32) -> windows::core::BOOL {
    (kind == 0).into()
}
pub fn private_console() -> bool {
    use windows::Win32::System::Console::{GetConsoleProcessList, SetConsoleCtrlHandler};
    let mut pids = [0; 2];
    unsafe {
        GetConsoleProcessList(&mut pids) == 1
            && pids[0] == std::process::id()
            && SetConsoleCtrlHandler(None, false).is_ok()
            && SetConsoleCtrlHandler(Some(handle_interrupt), true).is_ok()
    }
}
pub fn interrupt() -> bool {
    use windows::Win32::System::Console::{CTRL_C_EVENT, GenerateConsoleCtrlEvent};
    unsafe { GenerateConsoleCtrlEvent(CTRL_C_EVENT, 0).is_ok() }
}
pub(crate) struct LiveProcess(OwnedHandle);

impl LiveProcess {
    pub fn open(pid: u32) -> Result<Option<Self>> {
        use windows::Win32::{
            Foundation::ERROR_INVALID_PARAMETER,
            System::Threading::{
                OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
            },
        };
        let handle = match unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                false,
                pid,
            )
        } {
            Ok(handle) => handle,
            Err(e) if e.code() == ERROR_INVALID_PARAMETER.to_hresult() => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let process = Self(unsafe { OwnedHandle::from_raw_handle(handle.0) });
        Ok(process.alive()?.then_some(process))
    }

    fn handle(&self) -> HANDLE {
        HANDLE(self.0.as_raw_handle())
    }

    pub fn alive(&self) -> Result<bool> {
        use windows::Win32::{
            Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT},
            System::Threading::WaitForSingleObject,
        };
        match unsafe { WaitForSingleObject(self.handle(), 0) } {
            WAIT_OBJECT_0 => Ok(false),
            WAIT_TIMEOUT => Ok(true),
            _ => anyhow::bail!("cannot query process state"),
        }
    }

    pub fn start(&self) -> Result<u64> {
        Ok(self.times()?.0)
    }

    fn times(&self) -> Result<(u64, u64)> {
        use windows::Win32::{Foundation::FILETIME, System::Threading::GetProcessTimes};
        let (mut born, mut exit, mut kernel, mut user) = (
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
        );
        unsafe { GetProcessTimes(self.handle(), &mut born, &mut exit, &mut kernel, &mut user) }?;
        let ticks = |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
        Ok((
            ticks(born),
            ticks(kernel)
                .saturating_add(ticks(user))
                .saturating_mul(100),
        ))
    }

    pub(crate) fn counters(&self) -> Result<(u64, crate::metrics::Counter)> {
        use windows::Win32::System::ProcessStatus::{
            K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
        };
        let (start, cpu_ns) = self.times()?;
        let size = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        let mut counters = PROCESS_MEMORY_COUNTERS {
            cb: size,
            ..Default::default()
        };
        let rss = unsafe { K32GetProcessMemoryInfo(self.handle(), &mut counters, size) }
            .as_bool()
            .then_some(counters.WorkingSetSize as u64);
        anyhow::ensure!(self.alive()?, "process exited while sampling");
        Ok((start, crate::metrics::Counter { cpu_ns, rss }))
    }

    fn in_job(&self, job: HANDLE) -> bool {
        use windows::Win32::System::JobObjects::IsProcessInJob;
        let mut result = windows::core::BOOL::default();
        unsafe { IsProcessInJob(self.handle(), Some(job), &mut result) }.is_ok() && result.as_bool()
    }
}

pub fn identity(pid: u32) -> Result<Option<u64>> {
    LiveProcess::open(pid)?
        .map(|process| process.start())
        .transpose()
}

pub(crate) struct Members {
    pub processes: Vec<(u32, LiveProcess)>,
    pub partial: bool,
}

pub(crate) fn members(
    dir: &Path,
    supervisor_pid: u32,
    supervisor: &LiveProcess,
) -> Result<Members> {
    use windows::Win32::System::{JobObjects::OpenJobObjectW, SystemServices::JOB_OBJECT_QUERY};
    let job = unsafe { OpenJobObjectW(JOB_OBJECT_QUERY, false, &job_name(dir)) }?;
    let _job_owner = unsafe { OwnedHandle::from_raw_handle(job.0) };
    anyhow::ensure!(supervisor.in_job(job), "unexpected supervisor job");
    let mut processes = Vec::new();
    let mut partial = false;
    for pid in member_pids(job)?
        .into_iter()
        .filter(|&pid| pid != supervisor_pid)
    {
        match LiveProcess::open(pid) {
            Ok(Some(process)) if process.in_job(job) => processes.push((pid, process)),
            _ => partial = true,
        }
    }
    Ok(Members { processes, partial })
}

fn member_pids(job: HANDLE) -> Result<Vec<u32>> {
    use windows::Win32::{
        Foundation::ERROR_MORE_DATA,
        System::JobObjects::{
            JOBOBJECT_BASIC_PROCESS_ID_LIST, JobObjectBasicProcessIdList, QueryInformationJobObject,
        },
    };
    let offset = std::mem::offset_of!(JOBOBJECT_BASIC_PROCESS_ID_LIST, ProcessIdList);
    let header = offset / std::mem::size_of::<usize>();
    let mut size = 32;
    loop {
        let mut buffer = vec![0usize; header + size];
        let result = unsafe {
            QueryInformationJobObject(
                Some(job),
                JobObjectBasicProcessIdList,
                buffer.as_mut_ptr().cast(),
                std::mem::size_of_val(&buffer[..]) as u32,
                None,
            )
        };
        let list = buffer.as_ptr().cast::<JOBOBJECT_BASIC_PROCESS_ID_LIST>();
        // The API writes the count of all members even when the buffer is short.
        if let Err(err) = result {
            if err.code() == ERROR_MORE_DATA.to_hresult() && size < 65536 {
                size = (size * 2).max(unsafe { (*list).NumberOfAssignedProcesses } as usize);
                anyhow::ensure!(size <= 65536, "too many processes in job");
                continue;
            }
            return Err(err.into());
        }
        let count = unsafe { (*list).NumberOfProcessIdsInList } as usize;
        anyhow::ensure!(count <= size, "invalid job membership count");
        return Ok(buffer[header..header + count]
            .iter()
            .filter_map(|&pid| u32::try_from(pid).ok())
            .collect());
    }
}
