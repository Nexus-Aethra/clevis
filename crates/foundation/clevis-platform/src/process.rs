//! Managed child processes for out-of-process workers.
//!
//! Workers are detached from the parent's console and terminated as a whole
//! process tree on [`ManagedChild::kill`]:
//!
//! - Unix: the child leads its own process group (`process_group(0)`) and
//!   `kill` sends `SIGKILL` to the whole group.
//! - Windows: the child is created with `CREATE_NO_WINDOW` and assigned to a
//!   Job Object configured with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`;
//!   `kill` calls `TerminateJobObject` and closing the job handle kills every
//!   remaining descendant (including when the parent dies unexpectedly).

use std::ffi::OsString;
use std::io;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};

/// A spawned worker process and its lifecycle controls.
pub struct ManagedChild {
    child: Child,
    #[cfg(windows)]
    job: isize,
}

/// Spawn `program` with `args`, detached from inherited stdio and without
/// opening a console window on Windows.
pub fn spawn_detached(program: &Path, args: &[OsString]) -> io::Result<ManagedChild> {
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let child = command.spawn()?;
    #[cfg(windows)]
    {
        match assign_job(&child) {
            Ok(job) => Ok(ManagedChild { child, job }),
            Err(error) => {
                // Fail closed: without a Job Object the worker tree could not
                // be terminated reliably (and descendants would survive the
                // host), so reap the just-spawned child and report the error.
                let mut child = child;
                let _ = child.kill();
                let _ = child.wait();
                Err(error)
            }
        }
    }
    #[cfg(not(windows))]
    {
        Ok(ManagedChild { child })
    }
}

impl ManagedChild {
    pub fn id(&self) -> u32 {
        self.child.id()
    }

    pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        self.child.try_wait()
    }

    pub fn wait(&mut self) -> io::Result<ExitStatus> {
        self.child.wait()
    }

    /// Terminate the worker and any descendants it spawned.
    pub fn kill(&mut self) -> io::Result<()> {
        #[cfg(unix)]
        {
            let pid = self.child.id() as i32;
            let rc = unsafe { libc::kill(-pid, libc::SIGKILL) };
            if rc == 0 {
                return Ok(());
            }
        }
        #[cfg(windows)]
        {
            let ok = unsafe {
                windows_sys::Win32::System::JobObjects::TerminateJobObject(self.job as _, 1)
            };
            if ok != 0 {
                return Ok(());
            }
        }
        self.child.kill()
    }
}

#[cfg(windows)]
impl Drop for ManagedChild {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.job as _);
        }
    }
}

#[cfg(windows)]
fn assign_job(child: &Child) -> io::Result<isize> {
    use std::mem::{size_of, zeroed};
    use std::os::windows::io::AsRawHandle;
    use std::ptr;
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    unsafe {
        let job = CreateJobObjectW(ptr::null(), ptr::null());
        if job.is_null() {
            return Err(io::Error::last_os_error());
        }
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = zeroed();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let configured = SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const core::ffi::c_void,
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        );
        if configured == 0 {
            let error = io::Error::last_os_error();
            CloseHandle(job);
            return Err(error);
        }
        if AssignProcessToJobObject(job, child.as_raw_handle() as _) == 0 {
            let error = io::Error::last_os_error();
            CloseHandle(job);
            return Err(error);
        }
        Ok(job as isize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spawns_waits_and_reaps_a_trivial_child() {
        #[cfg(windows)]
        let (program, args) = ("cmd", vec![OsString::from("/C"), OsString::from("exit 0")]);
        #[cfg(unix)]
        let (program, args) = ("sh", vec![OsString::from("-c"), OsString::from("exit 0")]);
        let mut child = spawn_detached(Path::new(program), &args).unwrap();
        assert!(child.id() > 0);
        let status = child.wait().unwrap();
        assert!(status.success());
    }

    #[test]
    fn kill_terminates_and_reaps_a_running_child() {
        #[cfg(windows)]
        let (program, args) = (
            "cmd",
            vec![
                OsString::from("/C"),
                OsString::from("ping -n 30 127.0.0.1 >nul"),
            ],
        );
        #[cfg(unix)]
        let (program, args) = ("sh", vec![OsString::from("-c"), OsString::from("sleep 30")]);
        let mut child = spawn_detached(Path::new(program), &args).unwrap();
        child.kill().unwrap();
        let status = child.wait().unwrap();
        assert!(!status.success());
    }
}
