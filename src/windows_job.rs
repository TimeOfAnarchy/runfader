use anyhow::Result;
use std::os::windows::io::{FromRawHandle, IntoRawHandle, OwnedHandle};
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

// The supervisor is the only holder. Windows closes this non-inheritable handle
// even on a crash and terminates the children that inherited its enclosing job.
pub fn contain_supervisor() -> Result<HANDLE> {
    unsafe {
        let job = CreateJobObjectW(None, None)?;
        let owned = OwnedHandle::from_raw_handle(job.0);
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
pub fn identity(pid: u32) -> Result<Option<u64>> {
    use windows::Win32::{
        Foundation::{ERROR_INVALID_PARAMETER, FILETIME, WAIT_OBJECT_0, WAIT_TIMEOUT},
        System::Threading::{
            GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
            WaitForSingleObject,
        },
    };
    unsafe {
        let handle = match OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
            false,
            pid,
        ) {
            Ok(h) => h,
            Err(e) if e.code() == ERROR_INVALID_PARAMETER.to_hresult() => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let _owned = OwnedHandle::from_raw_handle(handle.0);
        match WaitForSingleObject(handle, 0) {
            WAIT_OBJECT_0 => return Ok(None),
            WAIT_TIMEOUT => {}
            _ => anyhow::bail!("cannot query process {pid}"),
        }
        let (mut born, mut exit, mut kernel, mut user) = (
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
        );
        GetProcessTimes(handle, &mut born, &mut exit, &mut kernel, &mut user)?;
        Ok(Some(
            (u64::from(born.dwHighDateTime) << 32) | u64::from(born.dwLowDateTime),
        ))
    }
}
