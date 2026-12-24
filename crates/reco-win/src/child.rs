//! Запуск вспомогательных программ без окна и вместе со всеми их потомками.

use std::io;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::process::{Child, Command};

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation, SetInformationJobObject,
    TerminateJobObject,
};
use windows::Win32::System::Threading::{BELOW_NORMAL_PRIORITY_CLASS, CREATE_NO_WINDOW};

/// Процесс и всё, что он запустил. Останавливаются они тоже вместе.
pub struct Family {
    pub child: Child,
    job: HANDLE,
}

unsafe impl Send for Family {}

impl Family {
    /// `quiet` — уступать процессор остальным программам. `bound` — закрыть, когда закроется Reco.
    pub fn spawn(command: &mut Command, quiet: bool, bound: bool) -> io::Result<Self> {
        let priority = if quiet { BELOW_NORMAL_PRIORITY_CLASS.0 } else { 0 };
        let mut child = command.creation_flags(CREATE_NO_WINDOW.0 | priority).spawn()?;
        let job = unsafe {
            let job = CreateJobObjectW(None, None)?;
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            if bound {
                limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            }
            let size = size_of_val(&limits) as u32;
            let set = SetInformationJobObject(job, JobObjectExtendedLimitInformation, (&raw const limits).cast(), size)
                .and_then(|()| AssignProcessToJobObject(job, HANDLE(child.as_raw_handle())));
            if let Err(e) = set {
                let _ = child.kill();
                let _ = CloseHandle(job);
                return Err(e.into());
            }
            job
        };
        Ok(Self { child, job })
    }

    pub fn kill(&mut self) {
        let _ = unsafe { TerminateJobObject(self.job, 1) };
        let _ = self.child.wait();
    }
}

impl Drop for Family {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.job) };
    }
}
