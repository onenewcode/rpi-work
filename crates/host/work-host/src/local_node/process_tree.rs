//! Platform cleanup for a supervised Work node and its agent children.
#![allow(unsafe_code)]

pub(super) use imp::{Tree, configure};

#[cfg(windows)]
mod imp {
    use std::{
        os::windows::io::AsRawHandle,
        os::windows::process::CommandExt,
        process::{Child, Command},
    };
    use windows_sys::Win32::{
        Foundation::{CloseHandle, HANDLE},
        System::{
            JobObjects::{
                AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
                JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
                SetInformationJobObject,
            },
            Threading::CREATE_NO_WINDOW,
        },
    };
    pub fn configure(command: &mut Command) {
        command.creation_flags(CREATE_NO_WINDOW);
    }
    pub struct Tree(HANDLE);
    // SAFETY: the owned job handle is never accessed concurrently.
    unsafe impl Send for Tree {}
    impl Tree {
        pub fn attach(child: &Child) -> Result<Self, String> {
            // SAFETY: the job owns its handle and the child remains alive for assignment.
            unsafe {
                let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if handle.is_null() {
                    return Err("无法创建本机节点进程组".into());
                }
                let job = Self(handle);
                let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                if SetInformationJobObject(
                    handle,
                    JobObjectExtendedLimitInformation,
                    std::ptr::from_ref(&limits).cast(),
                    u32::try_from(std::mem::size_of_val(&limits))
                        .expect("Windows job limits fit in u32"),
                ) == 0
                    || AssignProcessToJobObject(handle, child.as_raw_handle()) == 0
                {
                    return Err("无法监督本机节点进程组".into());
                }
                Ok(job)
            }
        }
    }
    impl Drop for Tree {
        fn drop(&mut self) {
            // SAFETY: this is the sole owner of the job handle.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}
#[cfg(unix)]
mod imp {
    use std::{
        os::unix::process::CommandExt,
        process::{Child, Command},
    };
    pub fn configure(command: &mut Command) {
        command.process_group(0);
    }
    pub struct Tree(libc::pid_t);
    impl Tree {
        pub fn attach(child: &Child) -> Result<Self, String> {
            libc::pid_t::try_from(child.id())
                .map(Self)
                .map_err(|_| "本机节点进程组标识无效".into())
        }
    }
    impl Drop for Tree {
        fn drop(&mut self) {
            // SAFETY: the owned child was spawned in a distinct process group.
            unsafe {
                libc::kill(-self.0, libc::SIGKILL);
            }
        }
    }
}
