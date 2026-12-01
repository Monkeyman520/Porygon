//! OS sandbox isolation grades and platform probes (Spec §14, §15, KTD14/KTD17).
//!
//! A Job Object or seccomp alone is NOT a complete sandbox. Strong grade requires:
//! - Linux: Landlock filesystem restriction + `no_new_privs` (+ seccomp when available)
//! - Windows: AppContainer/LPAC + Job Object process-tree containment

use thiserror::Error;

#[derive(Debug, Error)]
pub enum IsolationError {
    #[error("I/O during isolation setup: {0}")]
    Io(#[from] std::io::Error),
    #[error("Isolation feature unavailable: {0}")]
    Unavailable(String),
    #[error("Isolation setup failed: {0}")]
    Setup(String),
}

/// Evaluated isolation grade for untrusted workers (Spec §14–§15).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum IsolationGrade {
    /// Full OS-enforced confinement claimed by the release (Landlock+no_new_privs / AppContainer+Job).
    StrongIsolated,
    /// Process-tree kill-on-close only (Windows Job Object). Not a complete sandbox.
    ProcessTreeContained,
    /// Explicitly weaker; requires human grant; never claims strong isolation.
    CompatibilityMode,
}

/// Probes and reports the best isolation grade this build can achieve.
pub fn available_grade() -> IsolationGrade {
    #[cfg(target_os = "linux")]
    {
        // Strong requires Landlock + seccomp (no_new_privs is applied at restrict time).
        if landlock::probe_abi().is_some() && landlock::seccomp_available() {
            IsolationGrade::StrongIsolated
        } else {
            IsolationGrade::CompatibilityMode
        }
    }
    #[cfg(windows)]
    {
        // Strong requires AppContainer (+ Job). Job alone is ProcessTreeContained.
        if windows_appcontainer::appcontainer_available() {
            IsolationGrade::StrongIsolated
        } else if windows_job::job_objects_available() {
            IsolationGrade::ProcessTreeContained
        } else {
            IsolationGrade::CompatibilityMode
        }
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        IsolationGrade::CompatibilityMode
    }
}

/// Human-readable description of what the grade actually enforces.
pub fn grade_description(grade: IsolationGrade) -> &'static str {
    match grade {
        IsolationGrade::StrongIsolated => {
            "OS-enforced filesystem + privilege + seccomp deny of net/exec (Landlock / AppContainer)"
        }
        IsolationGrade::ProcessTreeContained => {
            "Process-tree kill-on-close only (Job Object); not a complete sandbox"
        }
        IsolationGrade::CompatibilityMode => "No strong OS sandbox; compatibility mode only",
    }
}

#[cfg(target_os = "linux")]
pub mod landlock {
    use super::IsolationError;
    use std::os::unix::io::AsRawFd;
    use std::path::Path;

    /// landlock_create_ruleset(2) syscall number on x86_64/aarch64.
    const SYS_LANDLOCK_CREATE_RULESET: i64 = 444;
    const SYS_LANDLOCK_ADD_RULE: i64 = 445;
    const SYS_LANDLOCK_RESTRICT_SELF: i64 = 446;

    const LANDLOCK_CREATE_RULESET_VERSION: u32 = 1;

    // Access rights (ABI 1+)
    const LANDLOCK_ACCESS_FS_EXECUTE: u64 = 1 << 0;
    const LANDLOCK_ACCESS_FS_WRITE_FILE: u64 = 1 << 1;
    const LANDLOCK_ACCESS_FS_READ_FILE: u64 = 1 << 2;
    const LANDLOCK_ACCESS_FS_READ_DIR: u64 = 1 << 3;
    const LANDLOCK_ACCESS_FS_REMOVE_DIR: u64 = 1 << 4;
    const LANDLOCK_ACCESS_FS_REMOVE_FILE: u64 = 1 << 5;
    const LANDLOCK_ACCESS_FS_MAKE_CHAR: u64 = 1 << 6;
    const LANDLOCK_ACCESS_FS_MAKE_DIR: u64 = 1 << 7;
    const LANDLOCK_ACCESS_FS_MAKE_REG: u64 = 1 << 8;
    const LANDLOCK_ACCESS_FS_MAKE_SOCK: u64 = 1 << 9;
    const LANDLOCK_ACCESS_FS_MAKE_FIFO: u64 = 1 << 10;
    const LANDLOCK_ACCESS_FS_MAKE_BLOCK: u64 = 1 << 11;
    const LANDLOCK_ACCESS_FS_MAKE_SYM: u64 = 1 << 12;
    #[allow(dead_code)]
    const LANDLOCK_ACCESS_FS_REFER: u64 = 1 << 13;
    #[allow(dead_code)]
    const LANDLOCK_ACCESS_FS_TRUNCATE: u64 = 1 << 14;

    const LANDLOCK_RULE_PATH_BENEATH: i32 = 1;
    const PR_SET_NO_NEW_PRIVS: i32 = 38;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct LandlockRulesetAttr {
        handled_access_fs: u64,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct LandlockPathBeneathAttr {
        allowed_access: u64,
        parent_fd: i32,
    }

    fn syscall3(n: i64, a: u64, b: u64, c: u64) -> i64 {
        #[cfg(target_arch = "x86_64")]
        unsafe {
            let ret: i64;
            std::arch::asm!(
                "syscall",
                inlateout("rax") n => ret,
                in("rdi") a,
                in("rsi") b,
                in("rdx") c,
                lateout("rcx") _,
                lateout("r11") _,
            );
            ret
        }
        #[cfg(target_arch = "aarch64")]
        unsafe {
            let ret: i64;
            std::arch::asm!(
                "svc 0",
                in("x8") n,
                inlateout("x0") a => ret,
                in("x1") b,
                in("x2") c,
            );
            ret
        }
        #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
        {
            let _ = (n, a, b, c);
            -1
        }
    }

    /// Returns Landlock ABI version if the kernel supports it.
    pub fn probe_abi() -> Option<u32> {
        let ret = syscall3(
            SYS_LANDLOCK_CREATE_RULESET,
            std::ptr::null::<LandlockRulesetAttr>() as u64,
            0,
            LANDLOCK_CREATE_RULESET_VERSION as u64,
        );
        if ret < 0 { None } else { Some(ret as u32) }
    }

    fn set_no_new_privs() -> Result<(), IsolationError> {
        let ret = unsafe { libc::prctl(PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) };
        if ret != 0 {
            return Err(IsolationError::Setup(
                "prctl(PR_SET_NO_NEW_PRIVS) failed".into(),
            ));
        }
        Ok(())
    }

    /// Restricts the current thread/process to only `allowed_root` (and its subtree)
    /// for filesystem access. Must be called after `PR_SET_NO_NEW_PRIVS` and before exec.
    pub fn restrict_to_path(allowed_root: &Path) -> Result<(), IsolationError> {
        if probe_abi().is_none() {
            return Err(IsolationError::Unavailable(
                "Landlock not supported by kernel".into(),
            ));
        }
        set_no_new_privs()?;

        let handled = LANDLOCK_ACCESS_FS_EXECUTE
            | LANDLOCK_ACCESS_FS_WRITE_FILE
            | LANDLOCK_ACCESS_FS_READ_FILE
            | LANDLOCK_ACCESS_FS_READ_DIR
            | LANDLOCK_ACCESS_FS_REMOVE_DIR
            | LANDLOCK_ACCESS_FS_REMOVE_FILE
            | LANDLOCK_ACCESS_FS_MAKE_CHAR
            | LANDLOCK_ACCESS_FS_MAKE_DIR
            | LANDLOCK_ACCESS_FS_MAKE_REG
            | LANDLOCK_ACCESS_FS_MAKE_SOCK
            | LANDLOCK_ACCESS_FS_MAKE_FIFO
            | LANDLOCK_ACCESS_FS_MAKE_BLOCK
            | LANDLOCK_ACCESS_FS_MAKE_SYM;

        let attr = LandlockRulesetAttr {
            handled_access_fs: handled,
        };

        let ruleset_fd = syscall3(
            SYS_LANDLOCK_CREATE_RULESET,
            &attr as *const _ as u64,
            std::mem::size_of::<LandlockRulesetAttr>() as u64,
            0,
        );
        if ruleset_fd < 0 {
            return Err(IsolationError::Setup(format!(
                "landlock_create_ruleset failed: {}",
                std::io::Error::last_os_error()
            )));
        }

        let dir = std::fs::File::open(allowed_root)?;
        let path_attr = LandlockPathBeneathAttr {
            allowed_access: handled,
            parent_fd: dir.as_raw_fd(),
        };
        let add_ret = syscall3(
            SYS_LANDLOCK_ADD_RULE,
            ruleset_fd as u64,
            LANDLOCK_RULE_PATH_BENEATH as u64,
            &path_attr as *const _ as u64,
        );
        if add_ret != 0 {
            unsafe { libc::close(ruleset_fd as i32) };
            return Err(IsolationError::Setup(format!(
                "landlock_add_rule failed: {}",
                std::io::Error::last_os_error()
            )));
        }

        let restrict_ret = syscall3(SYS_LANDLOCK_RESTRICT_SELF, ruleset_fd as u64, 0, 0);
        unsafe { libc::close(ruleset_fd as i32) };
        if restrict_ret != 0 {
            return Err(IsolationError::Setup(format!(
                "landlock_restrict_self failed: {}",
                std::io::Error::last_os_error()
            )));
        }

        Ok(())
    }

    /// True if the kernel accepts SECCOMP_SET_MODE_FILTER (syscall SYS_seccomp).
    pub fn seccomp_available() -> bool {
        // SYS_seccomp: 317 (x86_64), 277 (aarch64)
        #[cfg(target_arch = "x86_64")]
        const SYS_SECCOMP: i64 = 317;
        #[cfg(target_arch = "aarch64")]
        const SYS_SECCOMP: i64 = 277;
        #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
        const SYS_SECCOMP: i64 = -1;

        if SYS_SECCOMP < 0 {
            return false;
        }
        // Probe: invalid filter pointer should return EFAULT/EINVAL, not ENOSYS.
        let ret = unsafe { libc::syscall(SYS_SECCOMP, 1u64, 0u64, 0u64) };
        let err = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
        ret == -1 && err != libc::ENOSYS
    }

    /// Installs a seccomp-BPF filter that kills network, process-spawn, and ptrace
    /// syscalls (Spec §14: no network, no process authority). Requires no_new_privs.
    pub fn install_seccomp_net_exec_deny() -> Result<(), IsolationError> {
        use std::mem;

        const SECCOMP_SET_MODE_FILTER: u64 = 1;
        #[cfg(target_arch = "x86_64")]
        const SYS_SECCOMP: i64 = 317;
        #[cfg(target_arch = "aarch64")]
        const SYS_SECCOMP: i64 = 277;
        #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
        const SYS_SECCOMP: i64 = -1;

        const SECCOMP_RET_KILL_PROCESS: u32 = 0x8000_0000;
        const SECCOMP_RET_ALLOW: u32 = 0x7fff_0000;

        const BPF_LD: u16 = 0x00;
        const BPF_W: u16 = 0x00;
        const BPF_ABS: u16 = 0x20;
        const BPF_JMP: u16 = 0x05;
        const BPF_JEQ: u16 = 0x10;
        const BPF_K: u16 = 0x00;
        const BPF_RET: u16 = 0x06;

        #[repr(C)]
        #[derive(Clone, Copy)]
        struct SockFilter {
            code: u16,
            jt: u8,
            jf: u8,
            k: u32,
        }
        #[repr(C)]
        struct SockFprog {
            len: u16,
            filter: *const SockFilter,
        }

        fn stmt(code: u16, k: u32) -> SockFilter {
            SockFilter {
                code,
                jt: 0,
                jf: 0,
                k,
            }
        }
        fn jump(code: u16, k: u32, jt: u8, jf: u8) -> SockFilter {
            SockFilter { code, jt, jf, k }
        }

        // x86_64 / aarch64 syscall numbers for forbidden operations
        #[cfg(target_arch = "x86_64")]
        let banned: &[u32] = &[
            41,  // socket
            42,  // connect
            43,  // accept
            44,  // sendto
            45,  // recvfrom
            46,  // sendmsg
            47,  // recvmsg
            48,  // shutdown
            49,  // bind
            50,  // listen
            53,  // socketpair
            56,  // clone
            57,  // fork
            58,  // vfork
            59,  // execve
            101, // ptrace
            288, // accept4
            310, // process_vm_readv
            311, // process_vm_writev
            322, // execveat
            435, // clone3
        ];
        #[cfg(target_arch = "aarch64")]
        let banned: &[u32] = &[
            198, // socket
            203, // connect
            202, // accept
            206, // sendto
            207, // recvfrom
            211, // sendmsg
            212, // recvmsg
            210, // shutdown
            200, // bind
            201, // listen
            199, // socketpair
            220, // clone
            221, // execve
            117, // ptrace
            281, // execveat
            435, // clone3
        ];
        #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
        let banned: &[u32] = &[];

        #[cfg(target_arch = "x86_64")]
        const AUDIT_ARCH: u32 = 0xc000_003e;
        #[cfg(target_arch = "aarch64")]
        const AUDIT_ARCH: u32 = 0xc000_00b7;
        #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
        const AUDIT_ARCH: u32 = 0;

        let mut insns: Vec<SockFilter> = Vec::with_capacity(4 + banned.len() * 2 + 1);
        // Load arch
        insns.push(stmt(BPF_LD | BPF_W | BPF_ABS, 4));
        // If arch matches, skip kill (jt=1); else kill
        insns.push(jump(BPF_JMP | BPF_JEQ | BPF_K, AUDIT_ARCH, 1, 0));
        insns.push(stmt(BPF_RET | BPF_K, SECCOMP_RET_KILL_PROCESS));
        // Load syscall number
        insns.push(stmt(BPF_LD | BPF_W | BPF_ABS, 0));
        for nr in banned {
            insns.push(jump(BPF_JMP | BPF_JEQ | BPF_K, *nr, 0, 1));
            insns.push(stmt(BPF_RET | BPF_K, SECCOMP_RET_KILL_PROCESS));
        }
        insns.push(stmt(BPF_RET | BPF_K, SECCOMP_RET_ALLOW));

        let prog = SockFprog {
            len: insns.len() as u16,
            filter: insns.as_ptr(),
        };

        let ret = unsafe {
            libc::syscall(
                SYS_SECCOMP,
                SECCOMP_SET_MODE_FILTER,
                0u64,
                &prog as *const _,
            )
        };
        if ret != 0 {
            return Err(IsolationError::Setup(format!(
                "seccomp(SECCOMP_SET_MODE_FILTER) failed: {}",
                std::io::Error::last_os_error()
            )));
        }
        let _ = mem::size_of::<SockFilter>();
        Ok(())
    }

    /// Full Strong isolation for untrusted workers: Landlock FS + no_new_privs + seccomp deny net/exec.
    pub fn apply_strong_isolation(allowed_root: &Path) -> Result<(), IsolationError> {
        restrict_to_path(allowed_root)?;
        install_seccomp_net_exec_deny()?;
        Ok(())
    }
}

#[cfg(windows)]
pub mod windows_job {
    use super::IsolationError;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
        JOB_OBJECT_LIMIT_JOB_MEMORY, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };

    pub fn job_objects_available() -> bool {
        unsafe {
            let h = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if h.is_null() || h == INVALID_HANDLE_VALUE {
                return false;
            }
            CloseHandle(h);
            true
        }
    }

    /// Job Object with kill-on-close, optional memory and active-process limits.
    pub struct ScopedJobObject {
        handle: HANDLE,
    }

    impl ScopedJobObject {
        pub fn new(
            max_memory_bytes: Option<u64>,
            max_processes: Option<u32>,
        ) -> Result<Self, IsolationError> {
            unsafe {
                let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if handle.is_null() || handle == INVALID_HANDLE_VALUE {
                    return Err(IsolationError::Setup("CreateJobObjectW failed".into()));
                }

                let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                if let Some(mem) = max_memory_bytes {
                    info.JobMemoryLimit = mem as usize;
                    info.BasicLimitInformation.LimitFlags |= JOB_OBJECT_LIMIT_JOB_MEMORY;
                }
                if let Some(n) = max_processes {
                    info.BasicLimitInformation.ActiveProcessLimit = n;
                    info.BasicLimitInformation.LimitFlags |= JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
                }

                let res = SetInformationJobObject(
                    handle,
                    JobObjectExtendedLimitInformation,
                    &info as *const _ as *const std::ffi::c_void,
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                );
                if res == 0 {
                    CloseHandle(handle);
                    return Err(IsolationError::Setup(
                        "SetInformationJobObject failed".into(),
                    ));
                }
                Ok(Self { handle })
            }
        }

        pub fn assign(&self, process: impl AsRawHandle) -> Result<(), IsolationError> {
            unsafe {
                let h = process.as_raw_handle() as HANDLE;
                if AssignProcessToJobObject(self.handle, h) == 0 {
                    return Err(IsolationError::Setup(
                        "AssignProcessToJobObject failed".into(),
                    ));
                }
                Ok(())
            }
        }
    }

    impl Drop for ScopedJobObject {
        fn drop(&mut self) {
            unsafe {
                if !self.handle.is_null() && self.handle != INVALID_HANDLE_VALUE {
                    CloseHandle(self.handle);
                }
            }
        }
    }
}

/// Lightweight AppContainer availability probe (full runner lives in command-runner).
#[cfg(windows)]
pub mod windows_appcontainer {
    use windows_sys::Win32::Security::FreeSid;
    use windows_sys::Win32::Security::Isolation::{
        CreateAppContainerProfile, DeleteAppContainerProfile,
        DeriveAppContainerSidFromAppContainerName,
    };

    pub fn appcontainer_available() -> bool {
        use std::os::windows::ffi::OsStrExt;
        let name: Vec<u16> = std::ffi::OsStr::new("Porygon.IsolationProbe")
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut sid: *mut std::ffi::c_void = std::ptr::null_mut();
        let hr = unsafe {
            CreateAppContainerProfile(
                name.as_ptr(),
                name.as_ptr(),
                name.as_ptr(),
                std::ptr::null(),
                0,
                &mut sid,
            )
        };
        if hr < 0 {
            let mut sid2: *mut std::ffi::c_void = std::ptr::null_mut();
            let hr2 =
                unsafe { DeriveAppContainerSidFromAppContainerName(name.as_ptr(), &mut sid2) };
            if hr2 >= 0 && !sid2.is_null() {
                unsafe { FreeSid(sid2) };
                return true;
            }
            return false;
        }
        if !sid.is_null() {
            unsafe { FreeSid(sid) };
        }
        let _ = unsafe { DeleteAppContainerProfile(name.as_ptr()) };
        true
    }
}

/// Applies Landlock restriction in a Unix child before exec (used via `Command::pre_exec`).
#[cfg(target_os = "linux")]
pub unsafe fn pre_exec_landlock(allowed_root: *const u8) -> std::io::Result<()> {
    let path = {
        let cstr = std::ffi::CStr::from_ptr(allowed_root as *const i8);
        std::path::PathBuf::from(cstr.to_string_lossy().into_owned())
    };
    landlock::restrict_to_path(&path).map_err(|e| std::io::Error::other(e.to_string()))
}
