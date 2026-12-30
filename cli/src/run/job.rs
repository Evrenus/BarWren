//! A Windows job object that holds this process and everything it starts.

use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr;

use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_BREAKAWAY_OK,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectExtendedLimitInformation, SetInformationJobObject, TerminateJobObject,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

/// Closing the last handle kills every member, so a killed `barwren` leaves nothing behind.
/// Dropping it before [`Job::release`] ends this process too.
pub struct Job(OwnedHandle);

impl Job {
    /// Children join automatically when they start, so there is no moment without protection.
    pub fn contain_this_process() -> io::Result<Self> {
        // SAFETY: both pointers may be null: default security, no name, not inheritable.
        let raw = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
        if raw.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the call above succeeded, so we own this handle.
        let job = Self(unsafe { OwnedHandle::from_raw_handle(raw as _) });
        job.set_limits(JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_BREAKAWAY_OK)?;
        // SAFETY: the job handle is open and the pseudo handle is always valid.
        if unsafe { AssignProcessToJobObject(job.0.as_raw_handle() as _, GetCurrentProcess()) } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(job)
    }

    /// Lets programs that the job left running on purpose survive our exit.
    pub fn release(&self) -> io::Result<()> {
        self.set_limits(JOB_OBJECT_LIMIT_BREAKAWAY_OK)
    }

    /// Ends every member with `code`, including this process.
    pub fn terminate(&self, code: u32) {
        // SAFETY: the job handle is open.
        unsafe { TerminateJobObject(self.0.as_raw_handle() as _, code) };
    }

    fn set_limits(&self, flags: u32) -> io::Result<()> {
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = flags;
        // SAFETY: the pointer and size describe a live structure of the requested class.
        let ok = unsafe {
            SetInformationJobObject(
                self.0.as_raw_handle() as _,
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of_val(&limits) as u32,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}
