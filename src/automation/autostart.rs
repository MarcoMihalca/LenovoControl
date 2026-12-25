use std::ffi::c_void;
use std::io::Write;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use thiserror::Error;

use crate::config::{reject_reparse_point, verify_open_handle_not_reparse};
use crate::i18n::tr;

const TASK_NAME: &str = r"\LenovoControl_AutoStart";
const TASK_NAME_LEGACY: &str = r"\LOQControl_AutoStart";
const RUN_SUBKEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Run";
const STARTUP_APPROVED_RUN_SUBKEY: &str =
    r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
const RUN_VALUE_NAME: &str = "LenovoControl";
const RUN_VALUE_NAME_LEGACY: &str = "LOQControl";
const STARTUP_APPROVED_ENABLED: [u8; 12] = [0x02, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const SECURITY_DESCRIPTOR_REVISION: u32 = 1;
const ACCESS_ALLOWED_ACE_TYPE: u8 = 0;

static XML_TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn known_folder_path(folder_id: &windows::core::GUID) -> Option<PathBuf> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{SHGetKnownFolderPath, KF_FLAG_DEFAULT};

    unsafe {
        let pwstr = SHGetKnownFolderPath(folder_id, KF_FLAG_DEFAULT, None).ok()?;
        let slice = pwstr.as_wide();
        let path = PathBuf::from(OsString::from_wide(slice));
        CoTaskMemFree(Some(pwstr.0.cast()));
        if path.is_absolute() {
            Some(path)
        } else {
            None
        }
    }
}

/// Resolves an absolute binary path under the OS-verified `System32` directory via
/// `SHGetKnownFolderPath(FOLDERID_System)` so elevated processes never trust `PATH`,
/// the current working directory, or the caller-controlled `SystemRoot` environment variable.
pub fn system32_exe(name: &str) -> PathBuf {
    use windows::Win32::UI::Shell::FOLDERID_System;
    let sys_dir =
        known_folder_path(&FOLDERID_System).unwrap_or_else(|| PathBuf::from(r"C:\Windows\System32"));
    sys_dir.join(name)
}

fn decode_schtasks_output(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xFF, 0xFE]) {
        let units: Vec<u16> = bytes[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&c| u16::from_le_bytes(c))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        let units: Vec<u16> = bytes[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&c| u16::from_be_bytes(c))
            .collect();
        return String::from_utf16_lossy(&units);
    }
    String::from_utf8_lossy(bytes).into_owned()
}

fn format_sid_string(sid: windows::Win32::Security::PSID) -> Option<String> {
    use windows::Win32::Security::{
        GetSidIdentifierAuthority, GetSidSubAuthority, GetSidSubAuthorityCount, IsValidSid,
    };

    if sid.is_invalid() {
        return None;
    }
    unsafe {
        if !IsValidSid(sid).as_bool() {
            return None;
        }
        let rev = *sid.0.cast::<u8>();
        let auth_ptr = GetSidIdentifierAuthority(sid);
        if auth_ptr.is_null() {
            return None;
        }
        let a = (*auth_ptr).Value;
        let authority = u64::from_be_bytes([0, 0, a[0], a[1], a[2], a[3], a[4], a[5]]);
        let count_ptr = GetSidSubAuthorityCount(sid);
        if count_ptr.is_null() {
            return None;
        }
        let count = *count_ptr;
        if count > 15 {
            return None;
        }
        let mut out = if authority <= u32::MAX as u64 {
            format!("S-{rev}-{authority}")
        } else {
            format!("S-{rev}-0x{authority:x}")
        };
        for i in 0..count {
            let sub_ptr = GetSidSubAuthority(sid, i as u32);
            if sub_ptr.is_null() {
                return None;
            }
            out.push('-');
            out.push_str(&(*sub_ptr).to_string());
        }
        Some(out)
    }
}

struct HandleGuard(windows::Win32::Foundation::HANDLE);

impl Drop for HandleGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = windows::Win32::Foundation::CloseHandle(self.0);
            }
        }
    }
}

/// Queries the real process token user SID (`OpenProcessToken` + `GetTokenInformation(TokenUser)`)
/// instead of trusting caller-controlled `USERNAME` / `USERDOMAIN` environment variables.
fn current_user_id() -> Option<String> {
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER};
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    unsafe {
        let mut raw_token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw_token).ok()?;
        let _token = HandleGuard(raw_token);

        let mut needed = 0u32;
        let _ = GetTokenInformation(raw_token, TokenUser, None, 0, &mut needed);
        if needed == 0 {
            return None;
        }
        let mut buf = vec![0u64; (needed as usize).div_ceil(std::mem::size_of::<u64>())];
        GetTokenInformation(
            raw_token,
            TokenUser,
            Some(buf.as_mut_ptr().cast()),
            needed,
            &mut needed,
        )
        .ok()?;
        let user = &*(buf.as_ptr().cast::<TOKEN_USER>());
        format_sid_string(user.User.Sid)
    }
}

/// Holds an explicit protected security descriptor granting `FILE_ALL_ACCESS` only to
/// `NT AUTHORITY\SYSTEM` and `BUILTIN\Administrators` (inheriting to children).
struct AdminOnlySecurityDescriptor {
    _sys_sid: Vec<u8>,
    _admin_sid: Vec<u8>,
    _acl_buf: Vec<u32>,
    sd: windows::Win32::Security::SECURITY_DESCRIPTOR,
}

impl AdminOnlySecurityDescriptor {
    fn build() -> std::io::Result<Self> {
        use windows::Win32::Security::{
            AddAccessAllowedAceEx, CreateWellKnownSid, GetLengthSid, InitializeAcl,
            InitializeSecurityDescriptor, SetSecurityDescriptorControl, SetSecurityDescriptorDacl,
            SetSecurityDescriptorOwner, WinBuiltinAdministratorsSid, WinLocalSystemSid,
            ACCESS_ALLOWED_ACE, ACL, ACL_REVISION, CONTAINER_INHERIT_ACE, OBJECT_INHERIT_ACE,
            PSECURITY_DESCRIPTOR, PSID, SECURITY_DESCRIPTOR, SECURITY_MAX_SID_SIZE,
            SE_DACL_PROTECTED,
        };
        use windows::Win32::Storage::FileSystem::FILE_ALL_ACCESS;

        let mut sys_sid = vec![0u8; SECURITY_MAX_SID_SIZE as usize];
        let mut sys_len = sys_sid.len() as u32;
        let mut admin_sid = vec![0u8; SECURITY_MAX_SID_SIZE as usize];
        let mut admin_len = admin_sid.len() as u32;

        unsafe {
            let sys_psid = PSID(sys_sid.as_mut_ptr().cast());
            let admin_psid = PSID(admin_sid.as_mut_ptr().cast());
            CreateWellKnownSid(WinLocalSystemSid, PSID::default(), sys_psid, &mut sys_len)
                .map_err(|e| std::io::Error::other(format!("CreateWellKnownSid(SYSTEM): {e}")))?;
            CreateWellKnownSid(
                WinBuiltinAdministratorsSid,
                PSID::default(),
                admin_psid,
                &mut admin_len,
            )
            .map_err(|e| {
                std::io::Error::other(format!("CreateWellKnownSid(Administrators): {e}"))
            })?;

            let acl_bytes = std::mem::size_of::<ACL>()
                + 2 * (std::mem::size_of::<ACCESS_ALLOWED_ACE>() - std::mem::size_of::<u32>())
                + GetLengthSid(sys_psid) as usize
                + GetLengthSid(admin_psid) as usize;
            let acl_words = acl_bytes.div_ceil(std::mem::size_of::<u32>());
            let mut acl_buf = vec![0u32; acl_words];
            let acl_ptr = acl_buf.as_mut_ptr().cast::<ACL>();
            let acl_len = (acl_words * std::mem::size_of::<u32>()) as u32;

            InitializeAcl(acl_ptr, acl_len, ACL_REVISION)
                .map_err(|e| std::io::Error::other(format!("InitializeAcl: {e}")))?;
            let inherit_flags = OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE;
            AddAccessAllowedAceEx(
                acl_ptr,
                ACL_REVISION,
                inherit_flags,
                FILE_ALL_ACCESS.0,
                sys_psid,
            )
            .map_err(|e| std::io::Error::other(format!("AddAccessAllowedAceEx(SYSTEM): {e}")))?;
            AddAccessAllowedAceEx(
                acl_ptr,
                ACL_REVISION,
                inherit_flags,
                FILE_ALL_ACCESS.0,
                admin_psid,
            )
            .map_err(|e| {
                std::io::Error::other(format!("AddAccessAllowedAceEx(Administrators): {e}"))
            })?;

            let mut sd = SECURITY_DESCRIPTOR::default();
            let psd = PSECURITY_DESCRIPTOR((&mut sd as *mut SECURITY_DESCRIPTOR).cast());
            InitializeSecurityDescriptor(psd, SECURITY_DESCRIPTOR_REVISION)
                .map_err(|e| std::io::Error::other(format!("InitializeSecurityDescriptor: {e}")))?;
            SetSecurityDescriptorOwner(psd, admin_psid, false)
                .map_err(|e| std::io::Error::other(format!("SetSecurityDescriptorOwner: {e}")))?;
            SetSecurityDescriptorDacl(psd, true, Some(acl_ptr.cast_const()), false)
                .map_err(|e| std::io::Error::other(format!("SetSecurityDescriptorDacl: {e}")))?;
            SetSecurityDescriptorControl(psd, SE_DACL_PROTECTED, SE_DACL_PROTECTED).map_err(
                |e| std::io::Error::other(format!("SetSecurityDescriptorControl: {e}")),
            )?;

            Ok(Self {
                _sys_sid: sys_sid,
                _admin_sid: admin_sid,
                _acl_buf: acl_buf,
                sd,
            })
        }
    }

    fn as_psd(&mut self) -> windows::Win32::Security::PSECURITY_DESCRIPTOR {
        windows::Win32::Security::PSECURITY_DESCRIPTOR(
            (&mut self.sd as *mut windows::Win32::Security::SECURITY_DESCRIPTOR).cast(),
        )
    }

    fn as_security_attributes(&mut self) -> windows::Win32::Security::SECURITY_ATTRIBUTES {
        windows::Win32::Security::SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<windows::Win32::Security::SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: (&mut self.sd as *mut windows::Win32::Security::SECURITY_DESCRIPTOR)
                .cast(),
            bInheritHandle: false.into(),
        }
    }
}

fn is_system_or_admin_sid(sid: windows::Win32::Security::PSID) -> bool {
    use windows::Win32::Security::{
        IsWellKnownSid, WinBuiltinAdministratorsSid, WinLocalSystemSid,
    };
    if sid.is_invalid() {
        return false;
    }
    unsafe {
        IsWellKnownSid(sid, WinLocalSystemSid).as_bool()
            || IsWellKnownSid(sid, WinBuiltinAdministratorsSid).as_bool()
    }
}

fn verify_sd_owner_and_admin_dacl(
    psd: windows::Win32::Security::PSECURITY_DESCRIPTOR,
) -> (bool, bool) {
    use windows::Win32::Foundation::BOOL;
    use windows::Win32::Security::{
        GetAce, GetAclInformation, GetSecurityDescriptorControl, GetSecurityDescriptorDacl,
        GetSecurityDescriptorOwner, AclSizeInformation, ACCESS_ALLOWED_ACE, ACE_HEADER, ACL,
        ACL_SIZE_INFORMATION, PSID, SE_DACL_PROTECTED,
    };

    unsafe {
        let mut owner = PSID::default();
        let mut owner_defaulted = BOOL(0);
        if GetSecurityDescriptorOwner(psd, &mut owner, &mut owner_defaulted).is_err() {
            return (false, false);
        }
        let owner_ok = is_system_or_admin_sid(owner);

        let mut control = 0u16;
        let mut rev = 0u32;
        if GetSecurityDescriptorControl(psd, &mut control, &mut rev).is_err() {
            return (owner_ok, false);
        }
        let dacl_protected = (control & SE_DACL_PROTECTED.0) != 0;

        let mut dacl_present = BOOL(0);
        let mut dacl: *mut ACL = std::ptr::null_mut();
        let mut dacl_defaulted = BOOL(0);
        if GetSecurityDescriptorDacl(psd, &mut dacl_present, &mut dacl, &mut dacl_defaulted)
            .is_err()
        {
            return (owner_ok, false);
        }
        if !dacl_present.as_bool() || dacl.is_null() || !dacl_protected {
            return (owner_ok, false);
        }

        let mut size_info = ACL_SIZE_INFORMATION::default();
        if GetAclInformation(
            dacl.cast_const(),
            (&mut size_info as *mut ACL_SIZE_INFORMATION).cast(),
            std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32,
            AclSizeInformation,
        )
        .is_err()
            || size_info.AceCount == 0
        {
            return (owner_ok, false);
        }

        for i in 0..size_info.AceCount {
            let mut ace_ptr: *mut c_void = std::ptr::null_mut();
            if GetAce(dacl.cast_const(), i, &mut ace_ptr).is_err() || ace_ptr.is_null() {
                return (owner_ok, false);
            }
            let header = &*(ace_ptr.cast::<ACE_HEADER>());
            if header.AceType != ACCESS_ALLOWED_ACE_TYPE {
                return (owner_ok, false);
            }
            let ace = &*(ace_ptr.cast::<ACCESS_ALLOWED_ACE>());
            let sid = PSID(std::ptr::addr_of!(ace.SidStart).cast_mut().cast());
            if !is_system_or_admin_sid(sid) {
                return (owner_ok, false);
            }
        }
        (owner_ok, true)
    }
}

fn to_wide_null(s: &std::ffi::OsStr) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    s.encode_wide().chain(std::iter::once(0)).collect()
}

fn query_handle_security(
    handle: windows::Win32::Foundation::HANDLE,
) -> std::io::Result<Vec<u64>> {
    use windows::Win32::Security::{
        GetKernelObjectSecurity, DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION,
        PSECURITY_DESCRIPTOR,
    };

    let info_mask = (OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION).0;
    let mut needed = 0u32;
    unsafe {
        let _ = GetKernelObjectSecurity(
            handle,
            info_mask,
            PSECURITY_DESCRIPTOR(std::ptr::null_mut()),
            0,
            &mut needed,
        );
        if needed == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "Could not query directory security descriptor size",
            ));
        }
        let mut buf = vec![0u64; (needed as usize).div_ceil(std::mem::size_of::<u64>())];
        GetKernelObjectSecurity(
            handle,
            info_mask,
            PSECURITY_DESCRIPTOR(buf.as_mut_ptr().cast()),
            needed,
            &mut needed,
        )
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::PermissionDenied, e.to_string()))?;
        Ok(buf)
    }
}

fn verify_dir_handle_not_reparse(
    handle: windows::Win32::Foundation::HANDLE,
) -> std::io::Result<()> {
    use windows::Win32::Storage::FileSystem::{
        FileAttributeTagInfo, GetFileInformationByHandleEx, FILE_ATTRIBUTE_DIRECTORY,
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_TAG_INFO,
    };
    let mut info = FILE_ATTRIBUTE_TAG_INFO::default();
    unsafe {
        GetFileInformationByHandleEx(
            handle,
            FileAttributeTagInfo,
            (&mut info as *mut FILE_ATTRIBUTE_TAG_INFO).cast(),
            std::mem::size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
        )
        .map_err(|e| std::io::Error::other(e.to_string()))?;
    }
    if (info.FileAttributes & FILE_ATTRIBUTE_DIRECTORY.0) == 0 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "Staging path is not a directory",
        ));
    }
    if (info.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "Staging directory is a reparse point",
        ));
    }
    Ok(())
}

/// Ensures `%ProgramData%\LenovoControl` exists, is not a reparse point, is owned by
/// `SYSTEM` or `Administrators`, and enforces a protected `SYSTEM`+`Administrators`-only DACL.
/// Refuses outright if a non-admin user pre-created the directory.
fn ensure_secure_xml_staging_dir(
    stage_dir: &Path,
    admin_sd: &mut AdminOnlySecurityDescriptor,
) -> std::io::Result<()> {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, HANDLE, WIN32_ERROR};
    use windows::Win32::Security::{
        SetKernelObjectSecurity, DACL_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION,
        PSECURITY_DESCRIPTOR,
    };
    use windows::Win32::Storage::FileSystem::{
        CreateDirectoryW, CreateFileW, GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_LIST_DIRECTORY,
        FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING, READ_CONTROL,
        WRITE_DAC,
    };

    reject_reparse_point(stage_dir)?;
    let dir_w = to_wide_null(stage_dir.as_os_str());
    let sa = admin_sd.as_security_attributes();

    let created = unsafe { CreateDirectoryW(PCWSTR(dir_w.as_ptr()), Some(&sa)) };
    match created {
        Ok(()) => {}
        Err(err) if WIN32_ERROR::from_error(&err) == Some(ERROR_ALREADY_EXISTS) => {}
        Err(err) => {
            return Err(match WIN32_ERROR::from_error(&err) {
                Some(WIN32_ERROR(code)) => std::io::Error::from_raw_os_error(code as i32),
                None => std::io::Error::other(err.to_string()),
            });
        }
    }

    let handle = unsafe {
        CreateFileW(
            PCWSTR(dir_w.as_ptr()),
            (FILE_LIST_DIRECTORY | READ_CONTROL).0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            HANDLE::default(),
        )
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::PermissionDenied, e.to_string()))?
    };
    let _guard = HandleGuard(handle);
    verify_dir_handle_not_reparse(handle)?;

    let mut sd_buf = query_handle_security(handle)?;
    let psd = PSECURITY_DESCRIPTOR(sd_buf.as_mut_ptr().cast());
    let (owner_ok, dacl_ok) = verify_sd_owner_and_admin_dacl(psd);
    if !owner_ok {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "Refusing to use %ProgramData%\\LenovoControl because it is not owned by SYSTEM or Administrators",
        ));
    }
    if !dacl_ok {
        // Legacy LenovoControl directory owned by Administrators/SYSTEM with inherited Users ACEs:
        // tighten the DACL directly on a verified handle to the same directory object.
        let mut orig_info = BY_HANDLE_FILE_INFORMATION::default();
        unsafe {
            GetFileInformationByHandle(handle, &mut orig_info)
                .map_err(|e| std::io::Error::other(e.to_string()))?;
        }
        let write_handle = unsafe {
            CreateFileW(
                PCWSTR(dir_w.as_ptr()),
                (FILE_LIST_DIRECTORY | READ_CONTROL | WRITE_DAC).0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                HANDLE::default(),
            )
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::PermissionDenied, e.to_string()))?
        };
        let _wguard = HandleGuard(write_handle);
        verify_dir_handle_not_reparse(write_handle)?;
        let mut check_info = BY_HANDLE_FILE_INFORMATION::default();
        unsafe {
            GetFileInformationByHandle(write_handle, &mut check_info)
                .map_err(|e| std::io::Error::other(e.to_string()))?;
        }
        if orig_info.dwVolumeSerialNumber != check_info.dwVolumeSerialNumber
            || orig_info.nFileIndexHigh != check_info.nFileIndexHigh
            || orig_info.nFileIndexLow != check_info.nFileIndexLow
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "Staging directory changed while tightening permissions",
            ));
        }
        unsafe {
            SetKernelObjectSecurity(
                write_handle,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                admin_sd.as_psd(),
            )
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::PermissionDenied, e.to_string()))?;
        }
        let mut verified_buf = query_handle_security(write_handle)?;
        let (v_owner_ok, v_dacl_ok) =
            verify_sd_owner_and_admin_dacl(PSECURITY_DESCRIPTOR(verified_buf.as_mut_ptr().cast()));
        if !v_owner_ok || !v_dacl_ok {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "Failed to verify hardened DACL on %ProgramData%\\LenovoControl",
            ));
        }
    }
    Ok(())
}

fn create_secure_xml_file(
    temp_path: &Path,
    bytes: &[u8],
    admin_sd: &mut AdminOnlySecurityDescriptor,
) -> std::io::Result<std::fs::File> {
    use std::os::windows::io::FromRawHandle;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_SHARE_READ, OPEN_EXISTING,
    };

    let path_w = to_wide_null(temp_path.as_os_str());
    let sa = admin_sd.as_security_attributes();
    let write_handle = unsafe {
        CreateFileW(
            PCWSTR(path_w.as_ptr()),
            FILE_GENERIC_WRITE.0,
            FILE_SHARE_READ,
            Some(&sa),
            CREATE_NEW,
            FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT,
            HANDLE::default(),
        )
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::PermissionDenied, e.to_string()))?
    };
    let mut file = unsafe { std::fs::File::from_raw_handle(write_handle.0) };
    verify_open_handle_not_reparse(&file)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);

    // Re-open read-only denying write/delete sharing while schtasks.exe reads the XML.
    let read_handle = unsafe {
        CreateFileW(
            PCWSTR(path_w.as_ptr()),
            FILE_GENERIC_READ.0,
            FILE_SHARE_READ,
            None,
            OPEN_EXISTING,
            FILE_FLAG_OPEN_REPARSE_POINT,
            HANDLE::default(),
        )
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::PermissionDenied, e.to_string()))?
    };
    let read_file = unsafe { std::fs::File::from_raw_handle(read_handle.0) };
    verify_open_handle_not_reparse(&read_file)?;
    Ok(read_file)
}

struct TempXmlGuard(PathBuf);

impl Drop for TempXmlGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutostartMode {
    Disabled,
    Normal,
    Minimized,
}

impl AutostartMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Disabled => tr("Disabled", "Dezactivat"),
            Self::Normal => tr("Normal Window", "Fereastră Normală"),
            Self::Minimized => tr("Minimized to Tray", "Minimizat în Tray"),
        }
    }
}

struct RegKeyGuard(windows::Win32::System::Registry::HKEY);

impl Drop for RegKeyGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = windows::Win32::System::Registry::RegCloseKey(self.0);
            }
        }
    }
}

/// Decodes Windows Explorer's `StartupApproved\Run` binary flag:
/// an even first byte (`0x02`, `0x06`, ...) means enabled; an odd first byte
/// (`0x01`, `0x03`, ...) means disabled in Task Manager -> Startup apps.
pub fn decode_startup_approved_enabled(bytes: &[u8]) -> Option<bool> {
    bytes.first().map(|b| (b & 1) == 0)
}

/// Combines the Task Scheduler mode with Task Manager's `StartupApproved\Run` flag.
pub fn resolve_effective_autostart_mode(
    task_mode: AutostartMode,
    startup_approved_enabled: Option<bool>,
) -> AutostartMode {
    if startup_approved_enabled == Some(false) {
        AutostartMode::Disabled
    } else {
        task_mode
    }
}

/// Builds the `HKCU\...\Run` command line shown in Task Manager -> Startup apps.
pub fn build_run_command(exe_path: &str, minimized: bool) -> String {
    if minimized {
        format!("\"{exe_path}\" --from-autostart --minimized")
    } else {
        format!("\"{exe_path}\" --from-autostart")
    }
}

fn read_startup_approved_enabled() -> Option<bool> {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::Registry::{
        RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ, REG_BINARY,
        REG_VALUE_TYPE,
    };

    let subkey_w = to_wide_null(std::ffi::OsStr::new(STARTUP_APPROVED_RUN_SUBKEY));
    let val_w = to_wide_null(std::ffi::OsStr::new(RUN_VALUE_NAME));
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey_w.as_ptr()),
            0,
            KEY_READ,
            &mut hkey,
        ) != ERROR_SUCCESS
        {
            return None;
        }
        let _guard = RegKeyGuard(hkey);
        let mut val_type = REG_VALUE_TYPE::default();
        let mut buf = [0u8; 32];
        let mut len = buf.len() as u32;
        if RegQueryValueExW(
            hkey,
            PCWSTR(val_w.as_ptr()),
            None,
            Some(&mut val_type),
            Some(buf.as_mut_ptr()),
            Some(&mut len),
        ) != ERROR_SUCCESS
            || val_type != REG_BINARY
            || len == 0
        {
            return None;
        }
        decode_startup_approved_enabled(&buf[..(len as usize).min(buf.len())])
    }
}

/// Returns `true` when the user has explicitly disabled `LenovoControl` inside
/// Task Manager -> Startup apps (`StartupApproved\Run`).
pub fn is_startup_approved_disabled() -> bool {
    read_startup_approved_enabled() == Some(false)
}

fn has_task_manager_run_entry() -> bool {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::Registry::{
        RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
    };

    let subkey_w = to_wide_null(std::ffi::OsStr::new(RUN_SUBKEY));
    let val_w = to_wide_null(std::ffi::OsStr::new(RUN_VALUE_NAME));
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey_w.as_ptr()),
            0,
            KEY_READ,
            &mut hkey,
        ) != ERROR_SUCCESS
        {
            return false;
        }
        let _guard = RegKeyGuard(hkey);
        let mut len = 0u32;
        RegQueryValueExW(
            hkey,
            PCWSTR(val_w.as_ptr()),
            None,
            None,
            None,
            Some(&mut len),
        ) == ERROR_SUCCESS
    }
}

fn write_task_manager_run_entry(
    exe_path: &str,
    minimized: bool,
    force_enable: bool,
) -> Result<(), AutostartError> {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::Registry::{
        RegCreateKeyExW, RegDeleteValueW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE,
        REG_BINARY, REG_OPTION_NON_VOLATILE, REG_SZ,
    };

    let run_subkey_w = to_wide_null(std::ffi::OsStr::new(RUN_SUBKEY));
    let val_w = to_wide_null(std::ffi::OsStr::new(RUN_VALUE_NAME));
    let legacy_w = to_wide_null(std::ffi::OsStr::new(RUN_VALUE_NAME_LEGACY));
    let cmd_w = to_wide_null(std::ffi::OsStr::new(&build_run_command(exe_path, minimized)));
    let cmd_bytes: &[u8] =
        unsafe { std::slice::from_raw_parts(cmd_w.as_ptr().cast(), cmd_w.len() * 2) };

    unsafe {
        let mut hkey = HKEY::default();
        let rc = RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(run_subkey_w.as_ptr()),
            0,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut hkey,
            None,
        );
        if rc != ERROR_SUCCESS {
            return Err(AutostartError::Registry(format!(
                "RegCreateKeyExW(Run) failed: {}",
                rc.0
            )));
        }
        let _guard = RegKeyGuard(hkey);
        let rc = RegSetValueExW(hkey, PCWSTR(val_w.as_ptr()), 0, REG_SZ, Some(cmd_bytes));
        if rc != ERROR_SUCCESS {
            return Err(AutostartError::Registry(format!(
                "RegSetValueExW(Run) failed: {}",
                rc.0
            )));
        }
        let _ = RegDeleteValueW(hkey, PCWSTR(legacy_w.as_ptr()));
    }

    // Preserve an existing Task Manager disabled state during background migration,
    // while explicitly re-enabling when the user selects Normal/Minimized in Settings.
    if force_enable || read_startup_approved_enabled().is_none() {
        let approved_subkey_w = to_wide_null(std::ffi::OsStr::new(STARTUP_APPROVED_RUN_SUBKEY));
        unsafe {
            let mut hkey = HKEY::default();
            let rc = RegCreateKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(approved_subkey_w.as_ptr()),
                0,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE,
                None,
                &mut hkey,
                None,
            );
            if rc != ERROR_SUCCESS {
                return Err(AutostartError::Registry(format!(
                    "RegCreateKeyExW(StartupApproved) failed: {}",
                    rc.0
                )));
            }
            let _guard = RegKeyGuard(hkey);
            let rc = RegSetValueExW(
                hkey,
                PCWSTR(val_w.as_ptr()),
                0,
                REG_BINARY,
                Some(&STARTUP_APPROVED_ENABLED),
            );
            if rc != ERROR_SUCCESS {
                return Err(AutostartError::Registry(format!(
                    "RegSetValueExW(StartupApproved) failed: {}",
                    rc.0
                )));
            }
            let _ = RegDeleteValueW(hkey, PCWSTR(legacy_w.as_ptr()));
        }
    }
    Ok(())
}

fn remove_task_manager_run_entry() {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::Registry::{
        RegDeleteValueW, RegOpenKeyExW, HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE,
    };

    for subkey in [RUN_SUBKEY, STARTUP_APPROVED_RUN_SUBKEY] {
        let subkey_w = to_wide_null(std::ffi::OsStr::new(subkey));
        unsafe {
            let mut hkey = HKEY::default();
            if RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey_w.as_ptr()),
                0,
                KEY_SET_VALUE,
                &mut hkey,
            ) == ERROR_SUCCESS
            {
                let _guard = RegKeyGuard(hkey);
                for name in [RUN_VALUE_NAME, RUN_VALUE_NAME_LEGACY] {
                    let val_w = to_wide_null(std::ffi::OsStr::new(name));
                    let _ = RegDeleteValueW(hkey, PCWSTR(val_w.as_ptr()));
                }
            }
        }
    }
}

#[derive(Debug, Error)]
pub enum AutostartError {
    #[error("Could not determine executable path: {0}")]
    ExePath(#[from] std::io::Error),
    #[error("schtasks failed: {0}")]
    Schtasks(String),
    #[error("Registry update failed: {0}")]
    Registry(String),
}

pub fn is_autostart_enabled() -> bool {
    current_autostart_mode() != AutostartMode::Disabled
}

#[derive(Debug, PartialEq, Eq)]
enum TaskQueryResult {
    Found(String),
    NotFound,
    Error(String),
}

fn classify_schtasks_query_error(stderr: &str) -> TaskQueryResult {
    let lower = stderr.to_ascii_lowercase();
    if lower.contains("access is denied")
        || lower.contains("acces refuzat")
        || lower.contains("accesul este refuzat")
        || lower.contains("zugriff verweigert")
    {
        return TaskQueryResult::Error(stderr.trim().to_string());
    }
    if lower.contains("cannot find")
        || lower.contains("does not exist")
        || lower.contains("nu poate găsi")
        || lower.contains("nu poate gasi")
        || lower.contains("nu există")
        || lower.contains("nu exista")
    {
        return TaskQueryResult::NotFound;
    }
    TaskQueryResult::Error(stderr.trim().to_string())
}

fn query_task_xml_by_name(task_name: &str) -> TaskQueryResult {
    let output = match Command::new(system32_exe("schtasks.exe"))
        .args(["/Query", "/TN", task_name, "/XML"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
    {
        Ok(o) => o,
        Err(err) => return TaskQueryResult::Error(err.to_string()),
    };
    if output.status.success() {
        return TaskQueryResult::Found(decode_schtasks_output(&output.stdout));
    }
    let stderr = decode_schtasks_output(&output.stderr);
    classify_schtasks_query_error(&stderr)
}

fn query_task_xml() -> TaskQueryResult {
    query_task_xml_by_name(TASK_NAME)
}

fn extract_xml_tag_body<'a>(xml: &'a str, tag: &str) -> Option<&'a str> {
    let open = format!("<{tag}");
    let close = format!("</{tag}>");
    let mut search_from = 0usize;
    while let Some(rel_start) = xml[search_from..].find(&open) {
        let start = search_from + rel_start;
        let after_name = start + open.len();
        let next_ch = xml[after_name..].chars().next()?;
        if next_ch == '>' || next_ch.is_ascii_whitespace() {
            let gt = after_name + xml[after_name..].find('>')?;
            if xml[after_name..gt].trim_end().ends_with('/') {
                return Some("");
            }
            let body_start = gt + 1;
            let body_end = body_start + xml[body_start..].find(&close)?;
            return Some(&xml[body_start..body_end]);
        }
        search_from = after_name;
    }
    None
}

pub fn parse_autostart_mode_from_xml(xml: &str) -> AutostartMode {
    let Some(args) = extract_xml_tag_body(xml, "Arguments") else {
        return AutostartMode::Normal;
    };
    if args.split_whitespace().any(|tok| tok == "--minimized") {
        AutostartMode::Minimized
    } else {
        AutostartMode::Normal
    }
}

pub fn current_autostart_mode() -> AutostartMode {
    let task_mode = match query_task_xml() {
        TaskQueryResult::Found(xml) => parse_autostart_mode_from_xml(&xml),
        TaskQueryResult::NotFound => AutostartMode::Disabled,
        TaskQueryResult::Error(err) => {
            tracing::warn!("Could not query autostart task {TASK_NAME}: {err}");
            AutostartMode::Disabled
        }
    };
    if task_mode == AutostartMode::Disabled {
        return AutostartMode::Disabled;
    }
    resolve_effective_autostart_mode(task_mode, read_startup_approved_enabled())
}

fn xml_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
    out
}

/// Builds a Task Scheduler 1.2 XML definition that runs elevated (`HighestAvailable`) at user
/// logon **even on battery** (`DisallowStartIfOnBatteries=false`, `StopIfGoingOnBatteries=false`)
/// and with no execution timeout (`PT0S`), optionally pinned to a specific Windows user/SID.
pub fn build_task_xml_for_user(exe_path: &str, minimized: bool, user_id: Option<&str>) -> String {
    let escaped_exe = xml_escape(exe_path);
    let args_tag = if minimized {
        "\r\n      <Arguments>--from-autostart --minimized</Arguments>"
    } else {
        "\r\n      <Arguments>--from-autostart</Arguments>"
    };
    let trigger_user_tag = user_id
        .map(str::trim)
        .filter(|u| !u.is_empty())
        .map(|u| format!("\r\n      <UserId>{}</UserId>", xml_escape(u)))
        .unwrap_or_default();
    let principal_user_tag = user_id
        .map(str::trim)
        .filter(|u| !u.is_empty())
        .map(|u| format!("      <UserId>{}</UserId>\r\n", xml_escape(u)))
        .unwrap_or_default();
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-16\"?>\r\n\
<Task version=\"1.2\" xmlns=\"http://schemas.microsoft.com/windows/2004/02/mit/task\">\r\n\
  <Triggers>\r\n\
    <LogonTrigger>\r\n\
      <Enabled>true</Enabled>{trigger_user_tag}\r\n\
    </LogonTrigger>\r\n\
  </Triggers>\r\n\
  <Principals>\r\n\
    <Principal id=\"Author\">\r\n\
{principal_user_tag}      <LogonType>InteractiveToken</LogonType>\r\n\
      <RunLevel>HighestAvailable</RunLevel>\r\n\
    </Principal>\r\n\
  </Principals>\r\n\
  <Settings>\r\n\
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>\r\n\
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>\r\n\
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>\r\n\
    <AllowHardTerminate>false</AllowHardTerminate>\r\n\
    <StartWhenAvailable>true</StartWhenAvailable>\r\n\
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>\r\n\
    <AllowStartOnDemand>true</AllowStartOnDemand>\r\n\
    <Enabled>true</Enabled>\r\n\
    <Hidden>false</Hidden>\r\n\
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>\r\n\
  </Settings>\r\n\
  <Actions Context=\"Author\">\r\n\
    <Exec>\r\n\
      <Command>\"{escaped_exe}\"</Command>{args_tag}\r\n\
    </Exec>\r\n\
  </Actions>\r\n\
</Task>\r\n"
    )
}

pub fn build_task_xml(exe_path: &str, minimized: bool) -> String {
    build_task_xml_for_user(exe_path, minimized, current_user_id().as_deref())
}

fn encode_utf16le_bom(s: &str) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(2 + s.len() * 2);
    bytes.extend_from_slice(&[0xFF, 0xFE]);
    for unit in s.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    bytes
}

fn secure_xml_staging_dir() -> PathBuf {
    use windows::Win32::UI::Shell::FOLDERID_ProgramData;
    let base = known_folder_path(&FOLDERID_ProgramData)
        .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
    base.join("LenovoControl")
}

/// Pure helper deciding whether a legacy `\LOQControl_AutoStart` task should be migrated to
/// `\LenovoControl_AutoStart`, returning the preserved `AutostartMode` when migration applies.
pub fn resolve_legacy_task_migration(
    current_xml: Option<&str>,
    legacy_xml: Option<&str>,
) -> Option<AutostartMode> {
    if current_xml.is_some() {
        return None;
    }
    legacy_xml.map(parse_autostart_mode_from_xml)
}

/// Migrates a legacy `\LOQControl_AutoStart` task to `\LenovoControl_AutoStart` (pointing at the
/// current executable) and upgrades older tasks created with `DisallowStartIfOnBatteries=true`.
pub fn upgrade_legacy_task_if_needed() {
    let current = query_task_xml();
    let current_xml = match &current {
        TaskQueryResult::Found(xml) => Some(xml.as_str()),
        TaskQueryResult::NotFound => None,
        TaskQueryResult::Error(err) => {
            tracing::warn!("Skipping autostart migration check ({TASK_NAME} query failed: {err})");
            return;
        }
    };
    let legacy_xml = if current_xml.is_none() {
        match query_task_xml_by_name(TASK_NAME_LEGACY) {
            TaskQueryResult::Found(xml) => Some(xml),
            TaskQueryResult::NotFound => None,
            TaskQueryResult::Error(err) => {
                tracing::warn!("Could not query legacy autostart task {TASK_NAME_LEGACY}: {err}");
                None
            }
        }
    } else {
        None
    };
    if let Some(mode) = resolve_legacy_task_migration(current_xml, legacy_xml.as_deref()) {
        if let Err(err) = set_autostart_mode(mode) {
            tracing::warn!("Could not migrate legacy autostart task: {err}");
        } else {
            let _ = Command::new(system32_exe("schtasks.exe"))
                .args(["/Delete", "/TN", TASK_NAME_LEGACY, "/F"])
                .creation_flags(CREATE_NO_WINDOW)
                .output();
            tracing::info!("Migrated \\LOQControl_AutoStart -> \\LenovoControl_AutoStart (mode={mode:?})");
        }
        return;
    }

    let Some(xml) = current_xml else {
        return;
    };
    let needs_battery_upgrade = xml
        .contains("<DisallowStartIfOnBatteries>true</DisallowStartIfOnBatteries>")
        || xml.contains("<StopIfGoingOnBatteries>true</StopIfGoingOnBatteries>");
    let needs_sync_flag = extract_xml_tag_body(xml, "Arguments")
        .is_none_or(|args| !args.split_whitespace().any(|tok| tok == "--from-autostart"));
    let needs_run_entry = !has_task_manager_run_entry();

    if needs_battery_upgrade || needs_sync_flag {
        let mode = parse_autostart_mode_from_xml(xml);
        if let Err(err) = set_autostart_mode_inner(mode, false) {
            tracing::warn!("Could not upgrade legacy autostart task: {err}");
        } else {
            tracing::info!(
                "Upgraded \\LenovoControl_AutoStart task XML (battery-safe + Task Manager sync, mode={mode:?})"
            );
        }
    } else if needs_run_entry {
        let mode = parse_autostart_mode_from_xml(xml);
        if let Ok(exe) = std::env::current_exe() {
            if let Err(err) = write_task_manager_run_entry(
                &exe.to_string_lossy(),
                mode == AutostartMode::Minimized,
                false,
            ) {
                tracing::warn!("Could not register Task Manager startup entry: {err}");
            }
        }
    }
}

fn set_autostart_mode_inner(
    mode: AutostartMode,
    force_enable_registry: bool,
) -> Result<(), AutostartError> {
    let schtasks = system32_exe("schtasks.exe");
    match mode {
        AutostartMode::Disabled => {
            let output = Command::new(&schtasks)
                .args(["/Delete", "/TN", TASK_NAME, "/F"])
                .creation_flags(CREATE_NO_WINDOW)
                .output()?;
            // Also clean up any leftover legacy LOQControl task (ignore not-found)
            let _ = Command::new(&schtasks)
                .args(["/Delete", "/TN", TASK_NAME_LEGACY, "/F"])
                .creation_flags(CREATE_NO_WINDOW)
                .output();
            remove_task_manager_run_entry();
            if !output.status.success() {
                match query_task_xml() {
                    TaskQueryResult::NotFound => {}
                    TaskQueryResult::Found(_) | TaskQueryResult::Error(_) => {
                        let stderr = decode_schtasks_output(&output.stderr);
                        return Err(AutostartError::Schtasks(stderr.trim().to_string()));
                    }
                }
            }
        }
        AutostartMode::Normal | AutostartMode::Minimized => {
            let exe = std::env::current_exe()?;
            let exe_str = exe.to_string_lossy();
            let minimized = mode == AutostartMode::Minimized;
            let xml = build_task_xml(&exe_str, minimized);

            let stage_dir = secure_xml_staging_dir();
            let mut admin_sd = AdminOnlySecurityDescriptor::build()?;
            ensure_secure_xml_staging_dir(&stage_dir, &mut admin_sd)?;

            let pid = std::process::id();
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let seq = XML_TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let temp_path = stage_dir.join(format!("autostart_{pid}_{nanos}_{seq}.xml"));
            let _temp_guard = TempXmlGuard(temp_path.clone());
            let read_lock =
                create_secure_xml_file(&temp_path, &encode_utf16le_bom(&xml), &mut admin_sd)?;

            let output = Command::new(&schtasks)
                .args([
                    "/Create",
                    "/TN",
                    TASK_NAME,
                    "/XML",
                    &temp_path.to_string_lossy(),
                    "/F",
                ])
                .creation_flags(CREATE_NO_WINDOW)
                .output();
            drop(read_lock);
            drop(_temp_guard);

            let output = output?;
            if !output.status.success() {
                let stderr = decode_schtasks_output(&output.stderr);
                return Err(AutostartError::Schtasks(stderr.trim().to_string()));
            }
            write_task_manager_run_entry(&exe_str, minimized, force_enable_registry)?;
        }
    }
    Ok(())
}

pub fn set_autostart_mode(mode: AutostartMode) -> Result<(), AutostartError> {
    set_autostart_mode_inner(mode, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_and_parses_battery_safe_task_xml() {
        let min_xml = build_task_xml_for_user(r"C:\Apps\lenovo-control.exe", true, None);
        assert!(min_xml.contains("<Arguments>--from-autostart --minimized</Arguments>"));
        assert!(min_xml.contains("<DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>"));
        assert!(min_xml.contains("<StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>"));
        assert_eq!(parse_autostart_mode_from_xml(&min_xml), AutostartMode::Minimized);

        let norm_xml = build_task_xml_for_user(r"C:\Apps\lenovo-control.exe", false, None);
        assert!(norm_xml.contains("<Arguments>--from-autostart</Arguments>"));
        assert!(!norm_xml.contains("--minimized"));
        assert_eq!(parse_autostart_mode_from_xml(&norm_xml), AutostartMode::Normal);

        assert_eq!(
            resolve_legacy_task_migration(None, Some(&min_xml)),
            Some(AutostartMode::Minimized)
        );
        assert_eq!(
            resolve_legacy_task_migration(None, Some(&norm_xml)),
            Some(AutostartMode::Normal)
        );
        assert_eq!(
            resolve_legacy_task_migration(Some(&norm_xml), Some(&min_xml)),
            None
        );
        assert_eq!(resolve_legacy_task_migration(None, None), None);
    }

    #[test]
    fn system32_schtasks_path_is_absolute_and_task_xml_pins_user() {
        let path = system32_exe("schtasks.exe");
        assert!(path.is_absolute(), "expected absolute path, got {path:?}");
        let lowered = path.to_string_lossy().to_ascii_lowercase();
        assert!(lowered.ends_with(r"\system32\schtasks.exe"), "path={lowered}");

        let xml = build_task_xml_for_user(
            r"C:\Program Files\LenovoControl\lenovo-control.exe",
            true,
            Some(r"PC\Alice"),
        );
        assert!(xml.contains(r"<UserId>PC\Alice</UserId>"));

        let utf16 = encode_utf16le_bom(&xml);
        assert_eq!(decode_schtasks_output(&utf16), xml);
    }

    #[test]
    fn parses_minimized_strictly_inside_arguments_tag() {
        let path_with_flag =
            build_task_xml_for_user(r"C:\Apps\--minimized\lenovo-control.exe", false, None);
        assert_eq!(
            parse_autostart_mode_from_xml(&path_with_flag),
            AutostartMode::Normal
        );

        let extra_suffix = "<Exec><Command>\"app.exe\"</Command><Arguments>--minimized-extra</Arguments></Exec>";
        assert_eq!(
            parse_autostart_mode_from_xml(extra_suffix),
            AutostartMode::Normal
        );

        let with_other_arg =
            "<Exec><Command>\"app.exe\"</Command><Arguments>  --foo --minimized  </Arguments></Exec>";
        assert_eq!(
            parse_autostart_mode_from_xml(with_other_arg),
            AutostartMode::Minimized
        );

        let with_attr =
            "<Exec><Command>\"app.exe\"</Command><Arguments xml:space=\"preserve\">--minimized</Arguments></Exec>";
        assert_eq!(
            parse_autostart_mode_from_xml(with_attr),
            AutostartMode::Minimized
        );
    }

    #[test]
    fn classifies_schtasks_errors_and_queries_real_token_sid() {
        assert_eq!(
            classify_schtasks_query_error("ERROR: The system cannot find the file specified."),
            TaskQueryResult::NotFound
        );
        assert_eq!(
            classify_schtasks_query_error("EROARE: Sistemul nu poate găsi fișierul specificat."),
            TaskQueryResult::NotFound
        );
        assert!(matches!(
            classify_schtasks_query_error("ERROR: Access is denied."),
            TaskQueryResult::Error(_)
        ));
        assert!(matches!(
            classify_schtasks_query_error("EROARE: Accesul este refuzat."),
            TaskQueryResult::Error(_)
        ));
        assert!(matches!(
            classify_schtasks_query_error("ERROR: Unexpected failure"),
            TaskQueryResult::Error(_)
        ));

        let sid = current_user_id().expect("process token SID");
        assert!(sid.starts_with("S-1-"), "expected SID string, got {sid}");

        let sid_xml = build_task_xml_for_user(r"C:\Apps\lenovo-control.exe", true, Some(&sid));
        assert!(sid_xml.contains(&format!("<UserId>{sid}</UserId>")));
    }

    #[test]
    fn admin_only_security_descriptor_verifies_owner_and_protected_dacl() {
        let mut sd = AdminOnlySecurityDescriptor::build().expect("build admin-only SD");
        let (owner_ok, dacl_ok) = verify_sd_owner_and_admin_dacl(sd.as_psd());
        assert!(owner_ok, "owner should be SYSTEM or Administrators");
        assert!(dacl_ok, "DACL should be protected SYSTEM/Administrators-only");
    }

    #[test]
    fn startup_approved_and_run_command_sync_helpers() {
        assert_eq!(decode_startup_approved_enabled(&[]), None);
        assert_eq!(decode_startup_approved_enabled(&[0x02, 0, 0, 0]), Some(true));
        assert_eq!(decode_startup_approved_enabled(&[0x06, 0, 0, 0]), Some(true));
        assert_eq!(decode_startup_approved_enabled(&[0x03, 0, 0, 0]), Some(false));
        assert_eq!(decode_startup_approved_enabled(&[0x01, 0, 0, 0]), Some(false));

        assert_eq!(
            resolve_effective_autostart_mode(AutostartMode::Minimized, Some(false)),
            AutostartMode::Disabled
        );
        assert_eq!(
            resolve_effective_autostart_mode(AutostartMode::Normal, Some(true)),
            AutostartMode::Normal
        );
        assert_eq!(
            resolve_effective_autostart_mode(AutostartMode::Minimized, None),
            AutostartMode::Minimized
        );
        assert_eq!(
            resolve_effective_autostart_mode(AutostartMode::Disabled, Some(true)),
            AutostartMode::Disabled
        );

        assert_eq!(
            build_run_command(r"C:\Apps\lenovo-control.exe", true),
            r#""C:\Apps\lenovo-control.exe" --from-autostart --minimized"#
        );
        assert_eq!(
            build_run_command(r"C:\Apps\lenovo-control.exe", false),
            r#""C:\Apps\lenovo-control.exe" --from-autostart"#
        );
    }
}
