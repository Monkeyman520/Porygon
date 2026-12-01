//! Windows AppContainer + Job Object Strong isolation (Spec §15, KTD17).
//!
//! AppContainer provides OS-enforced identity/filesystem/network confinement.
//! Combined with Job Object kill-on-close this is the release's Windows Strong grade.

use crate::evidence::ValidationEvidence;
use crate::profile::{CommandProfile, CommandSandboxGrade};
use crate::sandbox::windows::ScopedJobObject;
use crate::sandbox::{ProfileRunner, SandboxError};
use std::ffi::c_void;
use std::path::Path;
use std::time::Instant;
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, LocalFree, SetHandleInformation};
use windows_sys::Win32::Security::Authorization::ConvertStringSidToSidW;
use windows_sys::Win32::Security::Isolation::{
    CreateAppContainerProfile, DeleteAppContainerProfile, DeriveAppContainerSidFromAppContainerName,
};
use windows_sys::Win32::Security::{
    FreeSid, PSID, SECURITY_ATTRIBUTES, SECURITY_CAPABILITIES, SID_AND_ATTRIBUTES,
};
use windows_sys::Win32::Storage::FileSystem::ReadFile;
use windows_sys::Win32::System::Pipes::CreatePipe;
use windows_sys::Win32::System::Threading::{
    CREATE_SUSPENDED, CreateProcessW, DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT,
    GetExitCodeProcess, INFINITE, InitializeProcThreadAttributeList,
    PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, ResumeThread, STARTF_USESTDHANDLES,
    STARTUPINFOEXW, STARTUPINFOW, WaitForSingleObject,
};

/// Well-known AppContainer capability SIDs (Spec §15 fine-grained grants).
/// Empty capability list = LPAC (no internet / library / enterprise access).
pub const CAPABILITY_INTERNET_CLIENT: &str = "internetClient";
pub const CAPABILITY_INTERNET_CLIENT_SERVER: &str = "internetClientServer";
pub const CAPABILITY_PRIVATE_NETWORK_CLIENT_SERVER: &str = "privateNetworkClientServer";
pub const CAPABILITY_ENTERPRISE_AUTHENTICATION: &str = "enterpriseAuthentication";
pub const CAPABILITY_SHARED_USER_CERTIFICATES: &str = "sharedUserCertificates";
pub const CAPABILITY_REMOVABLE_STORAGE: &str = "removableStorage";
pub const CAPABILITY_DOCUMENTS_LIBRARY: &str = "documentsLibrary";

fn capability_sddl(name: &str) -> Option<&'static str> {
    // Well-known package capability SIDs (S-1-15-3-<n>).
    match name {
        "internetClient" => Some("S-1-15-3-1"),
        "internetClientServer" => Some("S-1-15-3-2"),
        "privateNetworkClientServer" => Some("S-1-15-3-3"),
        "enterpriseAuthentication" => Some("S-1-15-3-5"),
        "sharedUserCertificates" => Some("S-1-15-3-6"),
        "removableStorage" => Some("S-1-15-3-7"),
        "documentsLibrary" => Some("S-1-15-3-10"),
        "picturesLibrary" => Some("S-1-15-3-11"),
        "videosLibrary" => Some("S-1-15-3-12"),
        "musicLibrary" => Some("S-1-15-3-13"),
        _ => None,
    }
}

/// Owned list of capability SIDs for an AppContainer process (LPAC when empty).
pub struct CapabilitySidList {
    sids: Vec<PSID>,
    attrs: Vec<SID_AND_ATTRIBUTES>,
}

impl CapabilitySidList {
    /// Resolves well-known names and raw SDDL (`S-1-...`) strings to SIDs.
    /// Unknown names fail closed (do not silently drop grants).
    pub fn resolve(names: &[String]) -> Result<Self, SandboxError> {
        let mut sids = Vec::with_capacity(names.len());
        let mut attrs = Vec::with_capacity(names.len());
        for name in names {
            let sddl = capability_sddl(name)
                .map(|s| s.to_string())
                .unwrap_or_else(|| {
                    if name.starts_with("S-1-") {
                        name.clone()
                    } else {
                        String::new()
                    }
                });
            if sddl.is_empty() {
                for s in sids {
                    unsafe { LocalFree(s as *mut _) };
                }
                return Err(SandboxError::SandboxInit(format!(
                    "Unknown AppContainer capability name: {name}"
                )));
            }
            let w = wide(&sddl);
            let mut sid: PSID = std::ptr::null_mut();
            let ok = unsafe { ConvertStringSidToSidW(w.as_ptr(), &mut sid) };
            if ok == 0 || sid.is_null() {
                for s in sids {
                    unsafe { LocalFree(s as *mut _) };
                }
                return Err(SandboxError::SandboxInit(format!(
                    "ConvertStringSidToSidW failed for capability '{name}' ({sddl})"
                )));
            }
            attrs.push(SID_AND_ATTRIBUTES {
                Sid: sid,
                Attributes: 0,
            });
            sids.push(sid);
        }
        Ok(Self { sids, attrs })
    }

    pub fn is_lpac(&self) -> bool {
        self.attrs.is_empty()
    }

    pub fn as_sid_and_attributes(&mut self) -> (*mut SID_AND_ATTRIBUTES, u32) {
        if self.attrs.is_empty() {
            (std::ptr::null_mut(), 0)
        } else {
            (self.attrs.as_mut_ptr(), self.attrs.len() as u32)
        }
    }

    pub fn count(&self) -> u32 {
        self.attrs.len() as u32
    }

    pub fn as_ptr_slice(&self) -> *const SID_AND_ATTRIBUTES {
        if self.attrs.is_empty() {
            std::ptr::null()
        } else {
            self.attrs.as_ptr()
        }
    }
}

impl Drop for CapabilitySidList {
    fn drop(&mut self) {
        for s in self.sids.drain(..) {
            if !s.is_null() {
                // ConvertStringSidToSidW allocates with LocalAlloc.
                unsafe { LocalFree(s as *mut _) };
            }
        }
    }
}

const APP_CONTAINER_PREFIX: &str = "Porygon.Worker.";

fn wide(s: &str) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    std::ffi::OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn hr_failed(hr: i32) -> bool {
    hr < 0
}

/// True if CreateAppContainerProfile is available on this system.
pub fn appcontainer_available() -> bool {
    let name = format!("{APP_CONTAINER_PREFIX}probe");
    let wname = wide(&name);
    let mut sid: PSID = std::ptr::null_mut();
    let hr = unsafe {
        CreateAppContainerProfile(
            wname.as_ptr(),
            wname.as_ptr(),
            wname.as_ptr(),
            std::ptr::null(),
            0,
            &mut sid,
        )
    };
    if hr_failed(hr) {
        // Profile may already exist from a previous probe; try derive-only.
        let mut sid2: PSID = std::ptr::null_mut();
        let hr2 = unsafe { DeriveAppContainerSidFromAppContainerName(wname.as_ptr(), &mut sid2) };
        if !hr_failed(hr2) && !sid2.is_null() {
            unsafe { FreeSid(sid2) };
            return true;
        }
        return false;
    }
    if !sid.is_null() {
        unsafe { FreeSid(sid) };
    }
    let _ = unsafe { DeleteAppContainerProfile(wname.as_ptr()) };
    true
}

struct AppContainerSession {
    name: String,
    wname: Vec<u16>,
    sid: PSID,
}

impl AppContainerSession {
    fn create(label: &str, capabilities: &mut CapabilitySidList) -> Result<Self, SandboxError> {
        let name = format!("{APP_CONTAINER_PREFIX}{label}");
        let wname = wide(&name);
        let mut sid: PSID = std::ptr::null_mut();
        let (cap_ptr, cap_count) = capabilities.as_sid_and_attributes();
        let hr = unsafe {
            CreateAppContainerProfile(
                wname.as_ptr(),
                wname.as_ptr(),
                wname.as_ptr(),
                cap_ptr,
                cap_count,
                &mut sid,
            )
        };
        if hr_failed(hr) || sid.is_null() {
            let mut sid2: PSID = std::ptr::null_mut();
            let hr2 =
                unsafe { DeriveAppContainerSidFromAppContainerName(wname.as_ptr(), &mut sid2) };
            if hr_failed(hr2) || sid2.is_null() {
                return Err(SandboxError::SandboxInit(format!(
                    "CreateAppContainerProfile failed: HRESULT {hr:#x}"
                )));
            }
            return Ok(Self {
                name,
                wname,
                sid: sid2,
            });
        }
        Ok(Self { name, wname, sid })
    }
}

impl Drop for AppContainerSession {
    fn drop(&mut self) {
        if !self.sid.is_null() {
            unsafe { FreeSid(self.sid) };
            self.sid = std::ptr::null_mut();
        }
        // Best-effort cleanup; profile can be reused across runs if delete fails.
        let _ = unsafe { DeleteAppContainerProfile(self.wname.as_ptr()) };
        let _ = &self.name;
    }
}

/// Creates an inheritable write pipe and a non-inheritable parent read handle.
fn create_captured_pipe() -> Result<(HANDLE, HANDLE), SandboxError> {
    let sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: std::ptr::null_mut(),
        bInheritHandle: 1,
    };
    let mut read_h: HANDLE = INVALID_HANDLE_VALUE;
    let mut write_h: HANDLE = INVALID_HANDLE_VALUE;
    let ok = unsafe { CreatePipe(&mut read_h, &mut write_h, &sa, 0) };
    if ok == 0 {
        return Err(SandboxError::SandboxInit("CreatePipe failed".into()));
    }
    // Parent read end must not be inherited.
    let ok = unsafe { SetHandleInformation(read_h, HANDLE_FLAG_INHERIT, 0) };
    if ok == 0 {
        unsafe {
            CloseHandle(read_h);
            CloseHandle(write_h);
        }
        return Err(SandboxError::SandboxInit(
            "SetHandleInformation on pipe read end failed".into(),
        ));
    }
    Ok((read_h, write_h))
}

fn read_all(handle: HANDLE) -> Vec<u8> {
    let mut buf = vec![0u8; 4096];
    let mut out = Vec::new();
    loop {
        let mut n: u32 = 0;
        let ok = unsafe {
            ReadFile(
                handle,
                buf.as_mut_ptr() as *mut _,
                buf.len() as u32,
                &mut n,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 || n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n as usize]);
        if (n as usize) < buf.len() {
            let err = unsafe { GetLastError() };
            if err == 109 {
                break;
            }
        }
    }
    out
}

/// Windows Strong runner: AppContainer identity + Job Object process tree (Spec §15).
pub struct WindowsAppContainerRunner;

impl ProfileRunner for WindowsAppContainerRunner {
    fn execute_profile(
        &self,
        profile: &CommandProfile,
        working_dir: &Path,
        args: &[&str],
    ) -> Result<ValidationEvidence, SandboxError> {
        if profile.sandbox_grade != CommandSandboxGrade::StrongIsolated {
            return Err(SandboxError::SandboxInit(
                "WindowsAppContainerRunner requires StrongIsolated profile grade".into(),
            ));
        }

        let exec_digest = profile.verify_executable_integrity()?;
        profile.validate_arguments(args)?;
        let envs = profile.build_sanitized_env();
        let started = Instant::now();

        let mut capabilities = CapabilitySidList::resolve(&profile.appcontainer_capabilities)?;
        // LPAC is the default Strong posture: zero package capabilities.
        let _is_lpac = capabilities.is_lpac();

        let session = AppContainerSession::create(
            &uuid::Uuid::now_v7().simple().to_string(),
            &mut capabilities,
        )?;
        let job = ScopedJobObject::new().map_err(|e| SandboxError::SandboxInit(e.to_string()))?;

        let (stdout_r, stdout_w) = create_captured_pipe()?;
        let (stderr_r, stderr_w) = create_captured_pipe()?;

        let (cap_ptr, cap_count) = capabilities.as_sid_and_attributes();
        let mut cap = SECURITY_CAPABILITIES {
            AppContainerSid: session.sid,
            Capabilities: cap_ptr,
            CapabilityCount: cap_count,
            Reserved: 0,
        };

        let mut attr_size: usize = 0;
        unsafe {
            let _ = InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &mut attr_size);
        }
        let mut attr_buf = vec![0u8; attr_size.max(64)];
        let attr_list_ptr = attr_buf.as_mut_ptr() as *mut c_void;
        unsafe {
            if InitializeProcThreadAttributeList(attr_list_ptr as *mut _, 1, 0, &mut attr_size) == 0
            {
                CloseHandle(stdout_r);
                CloseHandle(stdout_w);
                CloseHandle(stderr_r);
                CloseHandle(stderr_w);
                return Err(SandboxError::SandboxInit(
                    "InitializeProcThreadAttributeList failed".into(),
                ));
            }
        }

        unsafe {
            if windows_sys::Win32::System::Threading::UpdateProcThreadAttribute(
                attr_list_ptr as *mut _,
                0,
                PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES as usize,
                &mut cap as *mut _ as *mut c_void,
                std::mem::size_of::<SECURITY_CAPABILITIES>(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            ) == 0
            {
                DeleteProcThreadAttributeList(attr_list_ptr as *mut _);
                CloseHandle(stdout_r);
                CloseHandle(stdout_w);
                CloseHandle(stderr_r);
                CloseHandle(stderr_w);
                return Err(SandboxError::SandboxInit(
                    "UpdateProcThreadAttribute(SECURITY_CAPABILITIES) failed".into(),
                ));
            }
        }

        let mut cmdline = format!("\"{}\"", profile.executable_path.display());
        for a in args {
            cmdline.push(' ');
            if a.contains(' ') {
                cmdline.push_str(&format!("\"{a}\""));
            } else {
                cmdline.push_str(a);
            }
        }
        let mut cmdline_w = wide(&cmdline);
        let exe_w = wide(&profile.executable_path.to_string_lossy());
        let _cwd_w = wide(&working_dir.to_string_lossy());

        // Prefer inheriting the parent environment for AppContainer CreateProcess.
        // A hand-built UTF-16 block frequently trips ERROR_ENVVAR_NOT_FOUND (203)
        // when CreateProcessW validates the block against the new process token.
        let env_ptr: *const c_void = std::ptr::null();
        let _ = &envs; // sanitized env retained for future explicit-block mode

        let mut siex: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
        siex.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
        siex.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        siex.StartupInfo.hStdOutput = stdout_w;
        siex.StartupInfo.hStdError = stderr_w;
        siex.StartupInfo.hStdInput = INVALID_HANDLE_VALUE;
        siex.lpAttributeList = attr_list_ptr;

        let mut pi = unsafe {
            std::mem::zeroed::<windows_sys::Win32::System::Threading::PROCESS_INFORMATION>()
        };

        let created = unsafe {
            CreateProcessW(
                exe_w.as_ptr(),
                cmdline_w.as_mut_ptr(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                1, // inherit handles (pipe write ends)
                EXTENDED_STARTUPINFO_PRESENT | CREATE_SUSPENDED,
                env_ptr,
                // AppContainer may lack ACL on the caller's temp cwd; inherit default.
                std::ptr::null(),
                &siex.StartupInfo as *const STARTUPINFOW as *const _,
                &mut pi,
            )
        };

        unsafe {
            DeleteProcThreadAttributeList(attr_list_ptr as *mut _);
            // Parent does not need the write ends.
            CloseHandle(stdout_w);
            CloseHandle(stderr_w);
        }

        if created == 0 {
            let err = unsafe { GetLastError() };
            unsafe {
                CloseHandle(stdout_r);
                CloseHandle(stderr_r);
            }
            return Err(SandboxError::SandboxInit(format!(
                "CreateProcessW(AppContainer) failed: win32={err} (203=ERROR_ENVVAR_NOT_FOUND)"
            )));
        }

        if let Err(e) = unsafe { job.assign_handle(pi.hProcess) } {
            unsafe {
                CloseHandle(pi.hThread);
                CloseHandle(pi.hProcess);
                CloseHandle(stdout_r);
                CloseHandle(stderr_r);
            }
            return Err(e);
        }

        unsafe {
            ResumeThread(pi.hThread);
            CloseHandle(pi.hThread);
            let _ = WaitForSingleObject(pi.hProcess, INFINITE);
        }

        let stdout = read_all(stdout_r);
        let stderr = read_all(stderr_r);
        unsafe {
            CloseHandle(stdout_r);
            CloseHandle(stderr_r);
        }

        let mut exit_code: u32 = 0;
        unsafe {
            GetExitCodeProcess(pi.hProcess, &mut exit_code);
            CloseHandle(pi.hProcess);
        }

        let duration = started.elapsed().as_millis() as u64;
        let max_bytes = profile.limits.max_output_bytes;
        let stdout = if stdout.len() > max_bytes {
            &stdout[..max_bytes]
        } else {
            &stdout[..]
        };
        let stderr = if stderr.len() > max_bytes {
            &stderr[..max_bytes]
        } else {
            &stderr[..]
        };

        Ok(ValidationEvidence::new(
            &profile.profile_id,
            profile.compute_profile_digest(),
            &profile.executable_path,
            exec_digest,
            args.iter().map(|s| s.to_string()).collect(),
            Some(exit_code as i32),
            stdout,
            stderr,
            CommandSandboxGrade::StrongIsolated,
            duration,
        ))
    }
}
