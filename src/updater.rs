use std::ffi::c_void;
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    CloseHandle, ERROR_INVALID_PARAMETER, ERROR_SUCCESS, HANDLE, HWND,
};
use windows::Win32::Security::Cryptography::{
    BCryptCloseAlgorithmProvider, BCryptCreateHash, BCryptDestroyHash, BCryptFinishHash,
    BCryptGetProperty, BCryptHashData, BCryptOpenAlgorithmProvider, BCRYPT_ALG_HANDLE,
    BCRYPT_HANDLE, BCRYPT_HASH_HANDLE, BCRYPT_OBJECT_LENGTH,
    BCRYPT_OPEN_ALGORITHM_PROVIDER_FLAGS, BCRYPT_SHA256_ALGORITHM,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY, HKEY_LOCAL_MACHINE,
    KEY_READ, KEY_SET_VALUE, REG_SZ, REG_VALUE_TYPE,
};
use windows::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

use crate::config::{
    atomic_replace_file, is_reparse_point_error, reject_reparse_point,
    verify_open_handle_not_reparse,
};
use crate::i18n::{is_ro, tr};

static EXPECTED_STAGED_SHA256: Mutex<Option<String>> = Mutex::new(None);

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Permanent Inno Setup `AppId` UUID shared verbatim with `installer/lenovo-control.iss`.
pub const INNO_APP_ID: &str = "B8E4C1A2-7D3F-4E9B-A5C6-2F18D4E79A31";

pub const APP_EXE_ASSET: &str = "lenovo-control.exe";
pub const CHECKSUMS_ASSET: &str = "SHA256SUMS.txt";
pub const UPDATE_TMP_NAME: &str = "lenovo-control.update.tmp";
pub const UPDATE_STAGED_NAME: &str = "lenovo-control.update.exe";
pub const UPDATE_APPLY_TMP_NAME: &str = "lenovo-control.apply.tmp";

const UNINSTALLER_NAME: &str = "unins000.exe";
const GITHUB_API_HOST: &str = "api.github.com";
const GITHUB_WEB_HOST: &str = "github.com";
const GITHUB_RELEASES_PATH: &str = "/repos/MarcoMihalca/LenovoControl/releases/latest";
const ALLOWED_RELEASE_URL_PREFIX: &str = "https://github.com/MarcoMihalca/LenovoControl/releases/";
const MAX_METADATA_BYTES: u64 = 256 * 1024;
const MAX_CHECKSUM_BYTES: u64 = 64 * 1024;
const MAX_BINARY_BYTES: u64 = 64 * 1024 * 1024;
const PROGRESS_EMIT_INTERVAL: Duration = Duration::from_millis(80);
const PARENT_EXIT_WAIT_MS: u32 = 15_000;
const SWAP_RETRY_ATTEMPTS: usize = 10;
const SWAP_RETRY_DELAY: Duration = Duration::from_millis(500);
const WAIT_OBJECT_0_RAW: u32 = 0;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseInfo {
    pub tag_name: String,
    pub html_url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum UpdateState {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available(ReleaseInfo),
    Downloading {
        info: ReleaseInfo,
        downloaded: u64,
        total: Option<u64>,
    },
    Verifying(ReleaseInfo),
    ReadyToInstall {
        info: ReleaseInfo,
        staged_path: PathBuf,
    },
    Applying,
    Error {
        message: String,
        fallback_url: Option<String>,
    },
}

// Minimal WinHTTP FFI (winhttp.dll is built into Windows; avoids pulling in heavy HTTP crates)
type HInternet = *mut c_void;

const WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY: u32 = 4;
const WINHTTP_ACCESS_TYPE_DEFAULT_PROXY: u32 = 0;
const INTERNET_DEFAULT_HTTPS_PORT: u16 = 443;
const WINHTTP_FLAG_SECURE: u32 = 0x0080_0000;
const WINHTTP_QUERY_CONTENT_LENGTH: u32 = 5;
const WINHTTP_QUERY_STATUS_CODE: u32 = 19;
const WINHTTP_QUERY_FLAG_NUMBER: u32 = 0x2000_0000;
const WINHTTP_OPTION_REDIRECT_POLICY: u32 = 88;
const WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP: u32 = 1;
const WINHTTP_ADDREQ_FLAG_ADD: u32 = 0x2000_0000;

#[link(name = "winhttp")]
extern "system" {
    fn WinHttpOpen(
        user_agent: *const u16,
        access_type: u32,
        proxy: *const u16,
        proxy_bypass: *const u16,
        flags: u32,
    ) -> HInternet;
    fn WinHttpSetTimeouts(
        handle: HInternet,
        resolve_timeout: i32,
        connect_timeout: i32,
        send_timeout: i32,
        receive_timeout: i32,
    ) -> i32;
    fn WinHttpSetOption(
        handle: HInternet,
        option: u32,
        buffer: *const c_void,
        buffer_length: u32,
    ) -> i32;
    fn WinHttpConnect(
        session: HInternet,
        server_name: *const u16,
        server_port: u16,
        reserved: u32,
    ) -> HInternet;
    fn WinHttpOpenRequest(
        connect: HInternet,
        verb: *const u16,
        object_name: *const u16,
        version: *const u16,
        referrer: *const u16,
        accept_types: *const *const u16,
        flags: u32,
    ) -> HInternet;
    fn WinHttpAddRequestHeaders(
        request: HInternet,
        headers: *const u16,
        headers_length: u32,
        modifiers: u32,
    ) -> i32;
    fn WinHttpSendRequest(
        request: HInternet,
        headers: *const u16,
        headers_length: u32,
        optional: *const c_void,
        optional_length: u32,
        total_length: u32,
        context: usize,
    ) -> i32;
    fn WinHttpReceiveResponse(request: HInternet, reserved: *mut c_void) -> i32;
    fn WinHttpQueryHeaders(
        request: HInternet,
        info_level: u32,
        name: *const u16,
        buffer: *mut c_void,
        buffer_length: *mut u32,
        index: *mut u32,
    ) -> i32;
    fn WinHttpReadData(
        request: HInternet,
        buffer: *mut c_void,
        number_of_bytes_to_read: u32,
        number_of_bytes_read: *mut u32,
    ) -> i32;
    fn WinHttpCloseHandle(handle: HInternet) -> i32;
}

struct WinHttpGuard(HInternet);
impl Drop for WinHttpGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

struct ProcessHandleGuard(HANDLE);
impl Drop for ProcessHandleGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

struct RegKeyGuard(HKEY);
impl Drop for RegKeyGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }
}

struct BcryptAlgGuard(BCRYPT_ALG_HANDLE);
impl Drop for BcryptAlgGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = BCryptCloseAlgorithmProvider(self.0, 0);
            }
        }
    }
}

struct BcryptHashGuard(BCRYPT_HASH_HANDLE);
impl Drop for BcryptHashGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = BCryptDestroyHash(self.0);
            }
        }
    }
}

struct Sha256Hasher {
    // Drop order is declaration order: destroy hash before freeing its backing buffer or closing alg.
    hash: BcryptHashGuard,
    _obj_buf: Vec<u8>,
    _alg: BcryptAlgGuard,
}

impl Sha256Hasher {
    fn new() -> Result<Self, String> {
        unsafe {
            let mut alg_handle = BCRYPT_ALG_HANDLE::default();
            let status = BCryptOpenAlgorithmProvider(
                &mut alg_handle,
                BCRYPT_SHA256_ALGORITHM,
                PCWSTR::null(),
                BCRYPT_OPEN_ALGORITHM_PROVIDER_FLAGS(0),
            );
            if status.is_err() {
                return Err(tr(
                    "Could not initialize SHA-256 verification.",
                    "Nu s-a putut inițializa verificarea SHA-256.",
                )
                .into());
            }
            let alg = BcryptAlgGuard(alg_handle);

            let mut obj_len_bytes = [0u8; 4];
            let mut cb_result = 0u32;
            let prop_status = BCryptGetProperty(
                BCRYPT_HANDLE(alg.0 .0),
                BCRYPT_OBJECT_LENGTH,
                Some(&mut obj_len_bytes),
                &mut cb_result,
                0,
            );
            if prop_status.is_err() {
                return Err(tr(
                    "Could not query SHA-256 buffer size.",
                    "Nu s-a putut interoga dimensiunea buffer-ului SHA-256.",
                )
                .into());
            }
            let obj_len = u32::from_le_bytes(obj_len_bytes) as usize;
            let mut obj_buf = vec![0u8; obj_len];

            let mut hash_handle = BCRYPT_HASH_HANDLE::default();
            let create_status = BCryptCreateHash(
                alg.0,
                &mut hash_handle,
                Some(&mut obj_buf),
                None,
                0,
            );
            if create_status.is_err() {
                return Err(tr(
                    "Could not create SHA-256 hasher.",
                    "Nu s-a putut crea calculatorul SHA-256.",
                )
                .into());
            }
            Ok(Self {
                hash: BcryptHashGuard(hash_handle),
                _obj_buf: obj_buf,
                _alg: alg,
            })
        }
    }

    fn update(&mut self, data: &[u8]) -> Result<(), String> {
        if data.is_empty() {
            return Ok(());
        }
        unsafe {
            let status = BCryptHashData(self.hash.0, data, 0);
            if status.is_err() {
                return Err(tr(
                    "SHA-256 verification failed while hashing the download.",
                    "Verificarea SHA-256 a eșuat în timpul procesării fișierului descărcat.",
                )
                .into());
            }
        }
        Ok(())
    }

    fn finish(self) -> Result<[u8; 32], String> {
        let mut digest = [0u8; 32];
        unsafe {
            let status = BCryptFinishHash(self.hash.0, &mut digest, 0);
            if status.is_err() {
                return Err(tr(
                    "Could not finalize SHA-256 verification.",
                    "Nu s-a putut finaliza verificarea SHA-256.",
                )
                .into());
            }
        }
        Ok(digest)
    }
}

/// Computes the SHA-256 digest of `data` via Windows `BCrypt`.
pub fn sha256_bytes(data: &[u8]) -> Result<[u8; 32], String> {
    let mut hasher = Sha256Hasher::new()?;
    hasher.update(data)?;
    hasher.finish()
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn map_reparse_or_io_error(err: &std::io::Error) -> String {
    if is_reparse_point_error(err) {
        tr(
            "Blocked: the application folder uses a symbolic link or junction — move LenovoControl to a standard folder and try again.",
            "Blocat: folderul aplicației folosește un link simbolic sau o joncțiune — mută LenovoControl într-un folder standard și încearcă din nou.",
        )
        .into()
    } else if err.kind() == std::io::ErrorKind::PermissionDenied {
        tr(
            "Permission denied writing to the application folder — make sure LenovoControl is running as Administrator and the folder is writable.",
            "Acces refuzat la scrierea în folderul aplicației — asigură-te că LenovoControl rulează ca Administrator și că folderul permite scrierea.",
        )
        .into()
    } else if let Some(code) = err.raw_os_error() {
        if is_ro() {
            format!(
                "Nu s-a putut scrie fișierul de actualizare pe disc (cod eroare {code}) — verifică spațiul liber și încearcă din nou."
            )
        } else {
            format!(
                "Could not write the update file to disk (error code {code}) — check available disk space and try again."
            )
        }
    } else {
        tr(
            "Could not write the update file to disk — check available disk space and try again.",
            "Nu s-a putut scrie fișierul de actualizare pe disc — verifică spațiul liber și încearcă din nou.",
        )
        .into()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PreReleaseId {
    Numeric(u64),
    AlphaNum(String),
}

impl Ord for PreReleaseId {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        match (self, other) {
            (Self::Numeric(a), Self::Numeric(b)) => a.cmp(b),
            (Self::Numeric(_), Self::AlphaNum(_)) => std::cmp::Ordering::Less,
            (Self::AlphaNum(_), Self::Numeric(_)) => std::cmp::Ordering::Greater,
            (Self::AlphaNum(a), Self::AlphaNum(b)) => a.cmp(b),
        }
    }
}

impl PartialOrd for PreReleaseId {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SemVer {
    major: u32,
    minor: u32,
    patch: u32,
    pre: Vec<PreReleaseId>,
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        let core = (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch));
        if core != std::cmp::Ordering::Equal {
            return core;
        }
        match (self.pre.is_empty(), other.pre.is_empty()) {
            (true, true) => std::cmp::Ordering::Equal,
            (true, false) => std::cmp::Ordering::Greater,
            (false, true) => std::cmp::Ordering::Less,
            (false, false) => self.pre.cmp(&other.pre),
        }
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

fn parse_numeric_core(part: &str) -> Option<u32> {
    if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if part.len() > 1 && part.starts_with('0') {
        return None;
    }
    part.parse::<u32>().ok()
}

fn parse_semver_full(raw: &str) -> Option<SemVer> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let without_v = match trimmed.as_bytes().first() {
        Some(b'v' | b'V') => &trimmed[1..],
        _ => trimmed,
    };
    if without_v.is_empty() || matches!(without_v.as_bytes().first(), Some(b'v' | b'V')) {
        return None;
    }

    let (before_build, build) = match without_v.split_once('+') {
        Some((a, b)) => (a, Some(b)),
        None => (without_v, None),
    };
    if let Some(meta) = build {
        if meta.is_empty() {
            return None;
        }
        for id in meta.split('.') {
            if id.is_empty()
                || !id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            {
                return None;
            }
        }
    }

    let (core, pre_raw) = match before_build.split_once('-') {
        Some((a, b)) => (a, Some(b)),
        None => (before_build, None),
    };

    let mut parts = core.split('.');
    let major = parse_numeric_core(parts.next()?)?;
    let minor = parse_numeric_core(parts.next()?)?;
    let patch = parse_numeric_core(parts.next()?)?;
    if parts.next().is_some() {
        return None;
    }

    let mut pre = Vec::new();
    if let Some(p_str) = pre_raw {
        if p_str.is_empty() {
            return None;
        }
        for id in p_str.split('.') {
            if id.is_empty()
                || !id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            {
                return None;
            }
            if id.bytes().all(|b| b.is_ascii_digit()) {
                if id.len() > 1 && id.starts_with('0') {
                    return None;
                }
                pre.push(PreReleaseId::Numeric(id.parse::<u64>().ok()?));
            } else {
                pre.push(PreReleaseId::AlphaNum(id.to_string()));
            }
        }
    }

    Some(SemVer {
        major,
        minor,
        patch,
        pre,
    })
}

/// Parses a strict 3-part SemVer string like `"v0.1.7"` or `"0.2.0-beta.1"` into
/// `(major, minor, patch)`, rejecting multi-`v` prefixes and non-3-part versions.
pub fn parse_semver(raw: &str) -> Option<(u32, u32, u32)> {
    let parsed = parse_semver_full(raw)?;
    Some((parsed.major, parsed.minor, parsed.patch))
}

/// Returns `true` when `latest` is strictly newer than `current` per SemVer 2.0 precedence.
pub fn is_newer_version(current: &str, latest: &str) -> bool {
    match (parse_semver_full(current), parse_semver_full(latest)) {
        (Some(cur), Some(lat)) => lat > cur,
        _ => false,
    }
}

/// Validates that a GitHub release tag is a safe, canonical SemVer-like token (`[A-Za-z0-9._-]`,
/// no `..`, no leading/trailing `.`, no slashes or query characters).
pub fn is_valid_release_tag(tag: &str) -> bool {
    let trimmed = tag.trim();
    if trimmed.is_empty()
        || trimmed.len() != tag.len()
        || trimmed.contains("..")
        || trimmed.starts_with('.')
        || trimmed.ends_with('.')
    {
        return false;
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return false;
    }
    parse_semver_full(trimmed).is_some()
}

/// Builds the canonical GitHub Release download path for `asset` under `tag`, rejecting unsafe tags
/// or asset names.
pub fn build_release_asset_path(tag: &str, asset: &str) -> Option<String> {
    if !is_valid_release_tag(tag) || asset.is_empty() {
        return None;
    }
    if !asset
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        || asset.contains("..")
    {
        return None;
    }
    Some(format!(
        "/MarcoMihalca/LenovoControl/releases/download/{tag}/{asset}"
    ))
}

fn decode_hex_32(hex: &str) -> Option<[u8; 32]> {
    if hex.len() != 64 || !hex.is_ascii() {
        return None;
    }
    let bytes = hex.as_bytes();
    let mut out = [0u8; 32];
    for (i, slot) in out.iter_mut().enumerate() {
        let hi = hex_nibble(bytes[i * 2])?;
        let lo = hex_nibble(bytes[i * 2 + 1])?;
        *slot = (hi << 4) | lo;
    }
    Some(out)
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Extracts the 32-byte SHA-256 digest for `filename` (exact match) from a `SHA256SUMS.txt` file.
/// Handles UTF-8 BOM, CRLF, single or multiple spaces, optional leading `*` binary marker, and
/// uppercase/lowercase hex while ignoring unrelated entries.
pub fn parse_sha256sums_for(content: &str, filename: &str) -> Option<[u8; 32]> {
    let clean = content.strip_prefix('\u{feff}').unwrap_or(content);
    for raw_line in clean.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut split = line.splitn(2, |c: char| c.is_ascii_whitespace());
        let hash_part = split.next()?.trim();
        let rest = split.next()?.trim_start();
        let entry_name = rest.strip_prefix('*').unwrap_or(rest).trim_end();
        if entry_name == filename {
            return decode_hex_32(hash_part);
        }
    }
    None
}

/// Compares two 32-byte digests in constant time.
pub fn constant_time_eq(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn bytes_to_hex(bytes: &[u8; 32]) -> String {
    let mut s = String::with_capacity(64);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

const RESERVED_WINDOWS_STEMS: [&str; 22] = [
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Validates `--target-name` as a plain sibling `.exe` filename (no path separators, drive letters,
/// NTFS alternate data streams, `..`, NULs, control chars, bare `.exe`, reserved Windows device
/// stems, uninstaller binary, or reserved update staging names).
pub fn validate_target_name(name: &str) -> Option<String> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.len() != name.len() || trimmed.len() <= 4 {
        return None;
    }
    if trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains(':')
        || trimmed.contains('\0')
        || trimmed.contains("..")
        || trimmed
            .chars()
            .any(|c| c.is_control() || matches!(c, '<' | '>' | '"' | '|' | '?' | '*'))
    {
        return None;
    }
    if !trimmed.to_ascii_lowercase().ends_with(".exe") {
        return None;
    }
    let stem = trimmed.split('.').next().unwrap_or("");
    if stem.is_empty()
        || RESERVED_WINDOWS_STEMS
            .iter()
            .any(|reserved| reserved.eq_ignore_ascii_case(stem))
    {
        return None;
    }
    if trimmed.eq_ignore_ascii_case(UPDATE_TMP_NAME)
        || trimmed.eq_ignore_ascii_case(UPDATE_STAGED_NAME)
        || trimmed.eq_ignore_ascii_case(UPDATE_APPLY_TMP_NAME)
        || trimmed.eq_ignore_ascii_case(UNINSTALLER_NAME)
    {
        return None;
    }
    Some(trimmed.to_string())
}

struct JsonCursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonCursor<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            bytes: input.as_bytes(),
            pos: 0,
        }
    }

    fn skip_ws(&mut self) {
        while let Some(&b) = self.bytes.get(self.pos) {
            if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn consume_byte(&mut self, expected: u8) -> Option<()> {
        if self.peek() == Some(expected) {
            self.pos += 1;
            Some(())
        } else {
            None
        }
    }

    fn parse_hex4(&mut self) -> Option<u16> {
        let mut val = 0u16;
        for _ in 0..4 {
            let b = *self.bytes.get(self.pos)?;
            self.pos += 1;
            let digit = hex_nibble(b)? as u16;
            val = (val << 4) | digit;
        }
        Some(val)
    }

    fn parse_string(&mut self) -> Option<String> {
        self.consume_byte(b'"')?;
        let mut out = String::new();
        while let Some(&b) = self.bytes.get(self.pos) {
            match b {
                b'"' => {
                    self.pos += 1;
                    return Some(out);
                }
                b'\\' => {
                    self.pos += 1;
                    let esc = *self.bytes.get(self.pos)?;
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000C}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let unit = self.parse_hex4()?;
                            if (0xD800..=0xDBFF).contains(&unit) {
                                self.consume_byte(b'\\')?;
                                self.consume_byte(b'u')?;
                                let low = self.parse_hex4()?;
                                if !(0xDC00..=0xDFFF).contains(&low) {
                                    return None;
                                }
                                let code_point = 0x1_0000
                                    + (((unit as u32 - 0xD800) << 10) | (low as u32 - 0xDC00));
                                out.push(char::from_u32(code_point)?);
                            } else if (0xDC00..=0xDFFF).contains(&unit) {
                                return None;
                            } else {
                                out.push(char::from_u32(unit as u32)?);
                            }
                        }
                        _ => return None,
                    }
                }
                0x00..=0x1F => return None,
                0x20..=0x7F => {
                    out.push(b as char);
                    self.pos += 1;
                }
                _ => {
                    let rest = std::str::from_utf8(&self.bytes[self.pos..]).ok()?;
                    let ch = rest.chars().next()?;
                    out.push(ch);
                    self.pos += ch.len_utf8();
                }
            }
        }
        None
    }

    fn skip_value(&mut self, depth: usize) -> Option<()> {
        if depth > 64 {
            return None;
        }
        self.skip_ws();
        match self.peek()? {
            b'"' => {
                let _ = self.parse_string()?;
                Some(())
            }
            b'{' => {
                self.pos += 1;
                self.skip_ws();
                if self.peek() == Some(b'}') {
                    self.pos += 1;
                    return Some(());
                }
                loop {
                    self.skip_ws();
                    let _ = self.parse_string()?;
                    self.skip_ws();
                    self.consume_byte(b':')?;
                    self.skip_value(depth + 1)?;
                    self.skip_ws();
                    match self.peek()? {
                        b',' => self.pos += 1,
                        b'}' => {
                            self.pos += 1;
                            return Some(());
                        }
                        _ => return None,
                    }
                }
            }
            b'[' => {
                self.pos += 1;
                self.skip_ws();
                if self.peek() == Some(b']') {
                    self.pos += 1;
                    return Some(());
                }
                loop {
                    self.skip_value(depth + 1)?;
                    self.skip_ws();
                    match self.peek()? {
                        b',' => self.pos += 1,
                        b']' => {
                            self.pos += 1;
                            return Some(());
                        }
                        _ => return None,
                    }
                }
            }
            b't' => self.consume_literal(b"true"),
            b'f' => self.consume_literal(b"false"),
            b'n' => self.consume_literal(b"null"),
            b'-' | b'0'..=b'9' => self.skip_number(),
            _ => None,
        }
    }

    fn consume_literal(&mut self, lit: &[u8]) -> Option<()> {
        if self.bytes.get(self.pos..self.pos + lit.len()) == Some(lit) {
            self.pos += lit.len();
            Some(())
        } else {
            None
        }
    }

    fn skip_number(&mut self) -> Option<()> {
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        match self.peek()? {
            b'0' => self.pos += 1,
            b'1'..=b'9' => {
                self.pos += 1;
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.pos += 1;
                }
            }
            _ => return None,
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return None;
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return None;
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        Some(())
    }
}

/// Parses a top-level JSON object and extracts the string value for `key`, strictly honoring
/// object nesting, string escaping (including `\uXXXX` surrogate pairs), duplicate-key rejection,
/// and full syntax validation.
fn extract_json_string(json: &str, key: &str) -> Option<String> {
    let mut cur = JsonCursor::new(json);
    cur.skip_ws();
    cur.consume_byte(b'{')?;
    cur.skip_ws();
    if cur.peek() == Some(b'}') {
        cur.pos += 1;
        cur.skip_ws();
        return None;
    }

    let mut found: Option<String> = None;
    loop {
        cur.skip_ws();
        let field_name = cur.parse_string()?;
        cur.skip_ws();
        cur.consume_byte(b':')?;
        cur.skip_ws();
        if field_name == key {
            if found.is_some() {
                return None;
            }
            if cur.peek() == Some(b'"') {
                found = Some(cur.parse_string()?);
            } else {
                cur.skip_value(1)?;
                return None;
            }
        } else {
            cur.skip_value(1)?;
        }
        cur.skip_ws();
        match cur.peek()? {
            b',' => cur.pos += 1,
            b'}' => {
                cur.pos += 1;
                cur.skip_ws();
                if cur.pos != cur.bytes.len() {
                    return None;
                }
                return found;
            }
            _ => return None,
        }
    }
}

fn is_safe_release_url(url: &str) -> bool {
    url.starts_with(ALLOWED_RELEASE_URL_PREFIX)
        && !url.contains("..")
        && !url.contains('\\')
        && !url.contains('?')
        && !url.contains('#')
        && !url.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// Parses GitHub `/releases/latest` JSON and validates the release tag and URL against this repo.
pub fn parse_github_release_json(json: &str) -> Result<ReleaseInfo, String> {
    let tag_name = extract_json_string(json, "tag_name")
        .filter(|s| is_valid_release_tag(s))
        .ok_or_else(|| {
            tr(
                "Invalid release information from GitHub — please try again later.",
                "Informații de versiune invalide de la GitHub — încearcă din nou mai târziu.",
            )
            .to_string()
        })?;
    let canonical_url = format!("{ALLOWED_RELEASE_URL_PREFIX}tag/{tag_name}");
    let html_url = match extract_json_string(json, "html_url") {
        Some(u) if u == canonical_url && is_safe_release_url(&u) => u,
        _ => canonical_url,
    };
    Ok(ReleaseInfo { tag_name, html_url })
}

/// Queries GitHub Releases over HTTPS via native WinHTTP (blocking — run on a background thread).
pub fn check_latest_release() -> Result<Option<ReleaseInfo>, String> {
    let body = winhttp_get_text(
        GITHUB_API_HOST,
        GITHUB_RELEASES_PATH,
        "Accept: application/vnd.github+json\r\n",
        8_000,
        MAX_METADATA_BYTES,
    )?;
    let info = parse_github_release_json(&body)?;
    if is_newer_version(CURRENT_VERSION, &info.tag_name) {
        Ok(Some(info))
    } else {
        Ok(None)
    }
}

/// Opens a validated GitHub release URL in the user's default browser.
pub fn open_release_url(url: &str) -> bool {
    if !is_safe_release_url(url) {
        return false;
    }
    let verb = to_wide_null("open");
    let target = to_wide_null(url);
    unsafe {
        let res = ShellExecuteW(
            HWND::default(),
            PCWSTR(verb.as_ptr()),
            PCWSTR(target.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
        (res.0 as isize) > 32
    }
}

enum StreamError {
    Cancelled,
    Message(String),
}

fn winhttp_get_text(
    host: &str,
    path: &str,
    headers: &str,
    receive_timeout_ms: i32,
    max_bytes: u64,
) -> Result<String, String> {
    let never_cancel = AtomicBool::new(false);
    let mut buf = Vec::with_capacity(8192);
    winhttp_stream_https(
        host,
        path,
        headers,
        receive_timeout_ms,
        max_bytes,
        &never_cancel,
        |chunk, _| {
            buf.extend_from_slice(chunk);
            Ok(())
        },
    )
    .map_err(|e| match e {
        StreamError::Cancelled => tr("Cancelled.", "Anulat.").into(),
        StreamError::Message(m) => m,
    })?;
    String::from_utf8(buf).map_err(|_| {
        tr(
            "Unexpected response format from GitHub — please try again later.",
            "Format de răspuns neașteptat de la GitHub — încearcă din nou mai târziu.",
        )
        .into()
    })
}

fn winhttp_stream_https<FChunk>(
    host: &str,
    path: &str,
    headers: &str,
    receive_timeout_ms: i32,
    max_bytes: u64,
    cancel: &AtomicBool,
    mut on_chunk: FChunk,
) -> Result<(u64, Option<u64>), StreamError>
where
    FChunk: FnMut(&[u8], Option<u64>) -> Result<(), String>,
{
    if cancel.load(Ordering::Relaxed) {
        return Err(StreamError::Cancelled);
    }

    let ua = to_wide_null(&format!("LenovoControl/{CURRENT_VERSION}"));
    let host_w = to_wide_null(host);
    let verb_w = to_wide_null("GET");
    let path_w = to_wide_null(path);
    let headers_w = if headers.is_empty() {
        None
    } else {
        Some(to_wide_null(headers))
    };

    unsafe {
        let mut session = WinHttpOpen(
            ua.as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            ptr::null(),
            ptr::null(),
            0,
        );
        if session.is_null() {
            session = WinHttpOpen(
                ua.as_ptr(),
                WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                ptr::null(),
                ptr::null(),
                0,
            );
        }
        if session.is_null() {
            return Err(StreamError::Message(
                tr(
                    "Could not initialize network session — check your Windows network settings.",
                    "Nu s-a putut inițializa conexiunea de rețea — verifică setările de rețea Windows.",
                )
                .into(),
            ));
        }
        let _session = WinHttpGuard(session);
        let _ = WinHttpSetTimeouts(session, 5_000, 8_000, 8_000, receive_timeout_ms);

        let connect = WinHttpConnect(session, host_w.as_ptr(), INTERNET_DEFAULT_HTTPS_PORT, 0);
        if connect.is_null() {
            return Err(StreamError::Message(
                tr(
                    "Could not connect to GitHub — check your internet connection.",
                    "Nu s-a putut stabili conexiunea cu GitHub — verifică conexiunea la internet.",
                )
                .into(),
            ));
        }
        let _connect = WinHttpGuard(connect);

        let request = WinHttpOpenRequest(
            connect,
            verb_w.as_ptr(),
            path_w.as_ptr(),
            ptr::null(),
            ptr::null(),
            ptr::null(),
            WINHTTP_FLAG_SECURE,
        );
        if request.is_null() {
            return Err(StreamError::Message(
                tr(
                    "Could not prepare update request — please try again.",
                    "Nu s-a putut pregăti cererea de actualizare — încearcă din nou.",
                )
                .into(),
            ));
        }
        let _request = WinHttpGuard(request);

        let policy = WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP;
        if WinHttpSetOption(
            request,
            WINHTTP_OPTION_REDIRECT_POLICY,
            (&policy as *const u32).cast(),
            std::mem::size_of::<u32>() as u32,
        ) == 0
        {
            return Err(StreamError::Message(
                tr(
                    "Could not enforce HTTPS redirect policy — update aborted.",
                    "Nu s-a putut aplica politica de securitate HTTPS — actualizare anulată.",
                )
                .into(),
            ));
        }

        if let Some(ref hw) = headers_w {
            let _ = WinHttpAddRequestHeaders(request, hw.as_ptr(), u32::MAX, WINHTTP_ADDREQ_FLAG_ADD);
        }

        if WinHttpSendRequest(request, ptr::null(), 0, ptr::null(), 0, 0, 0) == 0 {
            return Err(StreamError::Message(
                tr(
                    "Network unreachable or offline — check your internet connection.",
                    "Rețea indisponibilă sau offline — verifică conexiunea la internet.",
                )
                .into(),
            ));
        }
        if WinHttpReceiveResponse(request, ptr::null_mut()) == 0 {
            return Err(StreamError::Message(
                tr(
                    "No response from GitHub — please try again later.",
                    "Niciun răspuns de la GitHub — încearcă din nou mai târziu.",
                )
                .into(),
            ));
        }

        let mut status_code: u32 = 0;
        let mut status_len = std::mem::size_of::<u32>() as u32;
        let mut idx: u32 = 0;
        if WinHttpQueryHeaders(
            request,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            ptr::null(),
            (&mut status_code as *mut u32).cast(),
            &mut status_len,
            &mut idx,
        ) == 0
        {
            return Err(StreamError::Message(
                tr(
                    "Could not verify HTTP status from GitHub — please try again later.",
                    "Nu s-a putut verifica codul de stare HTTP de la GitHub — încearcă din nou mai târziu.",
                )
                .into(),
            ));
        }
        if status_code != 200 {
            return Err(StreamError::Message(if is_ro() {
                format!(
                    "GitHub a răspuns cu eroarea HTTP {status_code} — încearcă din nou mai târziu."
                )
            } else {
                format!("GitHub returned HTTP {status_code} — please try again later.")
            }));
        }

        let content_length = query_content_length(request);
        if let Some(total) = content_length {
            if total > max_bytes {
                return Err(StreamError::Message(
                    tr(
                        "Update file exceeds the maximum allowed size.",
                        "Fișierul de actualizare depășește dimensiunea maximă permisă.",
                    )
                    .into(),
                ));
            }
        }
        on_chunk(&[], content_length).map_err(StreamError::Message)?;

        let mut downloaded: u64 = 0;
        let mut chunk = [0u8; 16 * 1024];
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(StreamError::Cancelled);
            }
            let mut read = 0u32;
            if WinHttpReadData(
                request,
                chunk.as_mut_ptr().cast(),
                chunk.len() as u32,
                &mut read,
            ) == 0
            {
                return Err(StreamError::Message(
                    tr(
                        "Connection interrupted while downloading the update — please try again.",
                        "Conexiunea a fost întreruptă în timpul descărcării actualizării — încearcă din nou.",
                    )
                    .into(),
                ));
            }
            if read == 0 {
                break;
            }
            let next_total = downloaded.saturating_add(read as u64);
            if next_total > max_bytes {
                return Err(StreamError::Message(
                    tr(
                        "Update file exceeds the maximum allowed size.",
                        "Fișierul de actualizare depășește dimensiunea maximă permisă.",
                    )
                    .into(),
                ));
            }
            on_chunk(&chunk[..read as usize], content_length).map_err(StreamError::Message)?;
            downloaded = next_total;
        }

        Ok((downloaded, content_length))
    }
}

unsafe fn query_content_length(request: HInternet) -> Option<u64> {
    let mut wide = [0u16; 64];
    let mut byte_len = std::mem::size_of_val(&wide) as u32;
    let mut idx = 0u32;
    if WinHttpQueryHeaders(
        request,
        WINHTTP_QUERY_CONTENT_LENGTH,
        ptr::null(),
        wide.as_mut_ptr().cast(),
        &mut byte_len,
        &mut idx,
    ) == 0
    {
        return None;
    }
    let u16_len = (byte_len as usize) / 2;
    let s = String::from_utf16_lossy(&wide[..u16_len.min(wide.len())]);
    s.trim().parse::<u64>().ok()
}

fn err_state(info: &ReleaseInfo, message: impl Into<String>) -> UpdateState {
    UpdateState::Error {
        message: message.into(),
        fallback_url: Some(info.html_url.clone()),
    }
}

/// Downloads `SHA256SUMS.txt` and `lenovo-control.exe` for `info`, verifies the PE magic and
/// SHA-256 digest in constant time, and atomically stages `lenovo-control.update.exe` next to the
/// running executable. Blocking — run on a dedicated background thread.
pub fn download_and_verify_release<F>(
    info: &ReleaseInfo,
    cancel: &AtomicBool,
    mut on_state: F,
) -> UpdateState
where
    F: FnMut(UpdateState),
{
    *EXPECTED_STAGED_SHA256.lock() = None;

    let Some(sums_path) = build_release_asset_path(&info.tag_name, CHECKSUMS_ASSET) else {
        return err_state(
            info,
            tr(
                "Invalid release tag format.",
                "Format invalid pentru tag-ul versiunii.",
            ),
        );
    };
    let Some(exe_asset_path) = build_release_asset_path(&info.tag_name, APP_EXE_ASSET) else {
        return err_state(
            info,
            tr(
                "Invalid release tag format.",
                "Format invalid pentru tag-ul versiunii.",
            ),
        );
    };

    let exe_path = match std::env::current_exe() {
        Ok(p) => p,
        Err(_) => {
            return err_state(
                info,
                tr(
                    "Could not locate the running executable.",
                    "Nu s-a putut determina calea executabilului curent.",
                ),
            );
        }
    };
    let Some(exe_dir) = exe_path.parent() else {
        return err_state(
            info,
            tr(
                "Could not locate the application folder.",
                "Nu s-a putut determina folderul aplicației.",
            ),
        );
    };
    let tmp_path = exe_dir.join(UPDATE_TMP_NAME);
    let staged_path = exe_dir.join(UPDATE_STAGED_NAME);

    for candidate in [exe_dir, &tmp_path, &staged_path] {
        if let Err(err) = reject_reparse_point(candidate) {
            return err_state(info, map_reparse_or_io_error(&err));
        }
    }

    on_state(UpdateState::Downloading {
        info: info.clone(),
        downloaded: 0,
        total: None,
    });

    // 1. Fetch and parse SHA256SUMS.txt before downloading the larger binary
    let mut sums_buf = Vec::with_capacity(256);
    match winhttp_stream_https(
        GITHUB_WEB_HOST,
        &sums_path,
        "Accept: application/octet-stream\r\n",
        15_000,
        MAX_CHECKSUM_BYTES,
        cancel,
        |chunk, _| {
            sums_buf.extend_from_slice(chunk);
            Ok(())
        },
    ) {
        Ok(_) => {}
        Err(StreamError::Cancelled) => return UpdateState::Available(info.clone()),
        Err(StreamError::Message(msg)) => return err_state(info, msg),
    }

    let sums_text = match String::from_utf8(sums_buf) {
        Ok(s) => s,
        Err(_) => {
            return err_state(
                info,
                tr(
                    "SHA256SUMS.txt is not valid UTF-8.",
                    "Fișierul SHA256SUMS.txt nu este UTF-8 valid.",
                ),
            );
        }
    };
    let Some(expected_hash) = parse_sha256sums_for(&sums_text, APP_EXE_ASSET) else {
        return err_state(
            info,
            tr(
                "Release checksum for lenovo-control.exe is missing or invalid in SHA256SUMS.txt.",
                "Checksum-ul pentru lenovo-control.exe lipsește sau este invalid în SHA256SUMS.txt.",
            ),
        );
    };

    if cancel.load(Ordering::Relaxed) {
        return UpdateState::Available(info.clone());
    }

    // 2. Remove any stale regular tmp file and create a fresh one exclusively
    if fs::symlink_metadata(&tmp_path).is_ok() {
        if let Err(err) = reject_reparse_point(&tmp_path) {
            return err_state(info, map_reparse_or_io_error(&err));
        }
        if let Err(err) = fs::remove_file(&tmp_path) {
            return err_state(info, map_reparse_or_io_error(&err));
        }
    }
    let mut file = match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp_path)
    {
        Ok(f) => f,
        Err(err) => return err_state(info, map_reparse_or_io_error(&err)),
    };

    let mut hasher = match Sha256Hasher::new() {
        Ok(h) => h,
        Err(msg) => {
            drop(file);
            let _ = fs::remove_file(&tmp_path);
            return err_state(info, msg);
        }
    };

    let mut magic = [0u8; 2];
    let mut magic_len = 0usize;
    let mut written: u64 = 0;
    let mut last_emit = Instant::now();
    let mut emitted_initial_total = false;

    let stream_res = winhttp_stream_https(
        GITHUB_WEB_HOST,
        &exe_asset_path,
        "Accept: application/octet-stream\r\n",
        30_000,
        MAX_BINARY_BYTES,
        cancel,
        |chunk, total| {
            if chunk.is_empty() {
                if !emitted_initial_total {
                    emitted_initial_total = true;
                    on_state(UpdateState::Downloading {
                        info: info.clone(),
                        downloaded: 0,
                        total,
                    });
                    last_emit = Instant::now();
                }
                return Ok(());
            }
            if magic_len < 2 {
                let take = (2 - magic_len).min(chunk.len());
                magic[magic_len..magic_len + take].copy_from_slice(&chunk[..take]);
                magic_len += take;
            }
            file.write_all(chunk)
                .map_err(|e| map_reparse_or_io_error(&e))?;
            hasher.update(chunk)?;
            written = written.saturating_add(chunk.len() as u64);
            if last_emit.elapsed() >= PROGRESS_EMIT_INTERVAL {
                on_state(UpdateState::Downloading {
                    info: info.clone(),
                    downloaded: written,
                    total,
                });
                last_emit = Instant::now();
            }
            Ok(())
        },
    );

    let (final_downloaded, final_expected_len) = match stream_res {
        Ok(pair) => pair,
        Err(StreamError::Cancelled) => {
            drop(file);
            let _ = fs::remove_file(&tmp_path);
            return UpdateState::Available(info.clone());
        }
        Err(StreamError::Message(msg)) => {
            drop(file);
            let _ = fs::remove_file(&tmp_path);
            return err_state(info, msg);
        }
    };

    // 3. Verify length, PE magic header, and SHA-256 digest in constant time
    on_state(UpdateState::Verifying(info.clone()));
    if final_downloaded == 0
        || final_expected_len.is_some_and(|exp| exp != final_downloaded)
    {
        drop(file);
        let _ = fs::remove_file(&tmp_path);
        return err_state(
            info,
            tr(
                "Downloaded file is incomplete — please try again.",
                "Fișierul descărcat este incomplet — încearcă din nou.",
            ),
        );
    }
    if magic_len < 2 || &magic != b"MZ" {
        drop(file);
        let _ = fs::remove_file(&tmp_path);
        return err_state(
            info,
            tr(
                "Downloaded file is not a valid Windows executable.",
                "Fișierul descărcat nu este un executabil Windows valid.",
            ),
        );
    }
    let actual_hash = match hasher.finish() {
        Ok(h) => h,
        Err(msg) => {
            drop(file);
            let _ = fs::remove_file(&tmp_path);
            return err_state(info, msg);
        }
    };
    if !constant_time_eq(&actual_hash, &expected_hash) {
        drop(file);
        let _ = fs::remove_file(&tmp_path);
        return err_state(
            info,
            tr(
                "SHA-256 checksum mismatch — the downloaded update was discarded for safety.",
                "Checksum SHA-256 diferit — actualizarea descărcată a fost ștearsă pentru siguranță.",
            ),
        );
    }

    if let Err(err) = file.sync_all() {
        drop(file);
        let _ = fs::remove_file(&tmp_path);
        return err_state(info, map_reparse_or_io_error(&err));
    }
    drop(file);

    if let Err(err) = reject_reparse_point(&staged_path) {
        let _ = fs::remove_file(&tmp_path);
        return err_state(info, map_reparse_or_io_error(&err));
    }
    if let Err(err) = atomic_replace_file(&tmp_path, &staged_path) {
        let _ = fs::remove_file(&tmp_path);
        return err_state(info, map_reparse_or_io_error(&err));
    }

    *EXPECTED_STAGED_SHA256.lock() = Some(bytes_to_hex(&actual_hash));

    UpdateState::ReadyToInstall {
        info: info.clone(),
        staged_path,
    }
}

fn open_staged_locked_read(path: &Path) -> std::io::Result<fs::File> {
    reject_reparse_point(path)?;
    let mut opts = fs::OpenOptions::new();
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows::Win32::Storage::FileSystem::{FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ};
        // Deny write and delete sharing while hashing/executing/copying the verified staged binary.
        opts.share_mode(FILE_SHARE_READ.0)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0);
    }
    let file = opts.open(path)?;
    verify_open_handle_not_reparse(&file)?;
    if !file.metadata()?.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "Staged update path is not a regular file",
        ));
    }
    Ok(file)
}

fn hash_file_handle(file: &mut fs::File) -> Result<[u8; 32], String> {
    file.seek(SeekFrom::Start(0))
        .map_err(|e| map_reparse_or_io_error(&e))?;
    let mut hasher = Sha256Hasher::new()?;
    let mut buf = [0u8; 64 * 1024];
    let mut total: u64 = 0;
    let mut magic = [0u8; 2];
    let mut magic_len = 0usize;
    loop {
        let n = file.read(&mut buf).map_err(|e| map_reparse_or_io_error(&e))?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        if total > MAX_BINARY_BYTES {
            return Err(tr(
                "Update file exceeds the maximum allowed size.",
                "Fișierul de actualizare depășește dimensiunea maximă permisă.",
            )
            .into());
        }
        if magic_len < 2 {
            let take = (2 - magic_len).min(n);
            magic[magic_len..magic_len + take].copy_from_slice(&buf[..take]);
            magic_len += take;
        }
        hasher.update(&buf[..n])?;
    }
    if total == 0 || magic_len < 2 || &magic != b"MZ" {
        return Err(tr(
            "Staged update file is not a valid Windows executable.",
            "Fișierul de actualizare pregătit nu este un executabil Windows valid.",
        )
        .into());
    }
    hasher.finish()
}

fn parse_expected_sha256_arg(args: &[String]) -> Option<&str> {
    let pos = args.iter().position(|a| a == "--expected-sha256")?;
    let value = args.get(pos + 1)?;
    if decode_hex_32(value).is_some() {
        Some(value.as_str())
    } else {
        None
    }
}

/// Spawns the verified staged binary with
/// `--apply-update <pid> --target-name <exe_name> --expected-sha256 <hex>`.
/// Re-verifies the staged file's SHA-256 while holding a non-write/non-delete-sharing handle
/// across process creation. Callers must exit cleanly right after this returns `Ok(())`.
pub fn spawn_apply_update(staged_path: &Path) -> Result<(), String> {
    let expected_hex = EXPECTED_STAGED_SHA256
        .lock()
        .clone()
        .ok_or_else(|| {
            tr(
                "Update verification state is missing — please download the update again.",
                "Starea de verificare a actualizării lipsește — descarcă actualizarea din nou.",
            )
            .to_string()
        })?;
    let expected_hash = decode_hex_32(&expected_hex).ok_or_else(|| {
        tr(
            "Update verification digest is invalid — please download the update again.",
            "Hash-ul de verificare a actualizării este invalid — descarcă actualizarea din nou.",
        )
        .to_string()
    })?;

    let exe_path = std::env::current_exe().map_err(|_| {
        tr(
            "Could not locate the running executable.",
            "Nu s-a putut determina calea executabilului curent.",
        )
        .to_string()
    })?;
    let exe_dir = exe_path.parent().ok_or_else(|| {
        tr(
            "Could not locate the application folder.",
            "Nu s-a putut determina folderul aplicației.",
        )
        .to_string()
    })?;
    let expected_staged = exe_dir.join(UPDATE_STAGED_NAME);
    if !paths_equal_ascii_ci(staged_path, &expected_staged) || !expected_staged.is_file() {
        return Err(tr(
            "Staged update file is missing — please download the update again.",
            "Fișierul de actualizare pregătit lipsește — descarcă actualizarea din nou.",
        )
        .into());
    }
    let mut staged_file =
        open_staged_locked_read(&expected_staged).map_err(|e| map_reparse_or_io_error(&e))?;
    let actual_hash = hash_file_handle(&mut staged_file)?;
    if !constant_time_eq(&actual_hash, &expected_hash) {
        return Err(tr(
            "Staged update file changed after verification — aborted for safety. Please download the update again.",
            "Fișierul de actualizare a fost modificat după verificare — operațiune anulată pentru siguranță. Descarcă actualizarea din nou.",
        )
        .into());
    }

    let raw_target_name = exe_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    let target_name = validate_target_name(raw_target_name).ok_or_else(|| {
        tr(
            "Unsupported executable filename for in-place update.",
            "Nume de fișier executabil nesuportat pentru actualizarea automată.",
        )
        .to_string()
    })?;

    let pid = std::process::id().to_string();
    let spawn_res = Command::new(&expected_staged)
        .args([
            "--apply-update",
            &pid,
            "--target-name",
            &target_name,
            "--expected-sha256",
            &expected_hex,
        ])
        .spawn();
    drop(staged_file);
    spawn_res.map_err(|e| {
        if is_ro() {
            format!("Nu s-a putut porni procesul de actualizare: {e}")
        } else {
            format!("Could not launch the update installer process: {e}")
        }
    })?;
    Ok(())
}

fn paths_equal_ascii_ci(a: &Path, b: &Path) -> bool {
    normalize_path_str(a) == normalize_path_str(b)
}

fn normalize_path_str(p: &Path) -> String {
    let s = p.to_string_lossy().replace('/', "\\");
    s.trim_end_matches('\\').to_ascii_lowercase()
}

fn wait_for_parent_exit(parent_pid: u32) -> Result<(), String> {
    if parent_pid == 0 {
        return Err(tr(
            "Invalid parent process ID supplied to the updater.",
            "ID de proces părinte invalid transmis actualizatorului.",
        )
        .into());
    }
    unsafe {
        match OpenProcess(PROCESS_SYNCHRONIZE, false, parent_pid) {
            Ok(handle) => {
                let _guard = ProcessHandleGuard(handle);
                let wait = WaitForSingleObject(handle, PARENT_EXIT_WAIT_MS);
                if wait.0 == WAIT_OBJECT_0_RAW {
                    Ok(())
                } else {
                    Err(tr(
                        "LenovoControl is still running. Please close it and run the update again.",
                        "LenovoControl rulează încă. Închide aplicația și reia actualizarea.",
                    )
                    .into())
                }
            }
            Err(err) if err.code() == ERROR_INVALID_PARAMETER.to_hresult() => {
                // Parent process has already exited
                Ok(())
            }
            Err(_) => Err(tr(
                "Could not verify that LenovoControl has exited. Please close it and run the update again.",
                "Nu s-a putut verifica închiderea LenovoControl. Închide aplicația și reia actualizarea.",
            )
            .into()),
        }
    }
}

fn retry_io<F>(attempts: usize, delay: Duration, mut op: F) -> std::io::Result<()>
where
    F: FnMut() -> std::io::Result<()>,
{
    let total = attempts.max(1);
    for attempt in 0..total {
        match op() {
            Ok(()) => return Ok(()),
            Err(err) => {
                let raw = err.raw_os_error();
                let is_sharing = err.kind() == std::io::ErrorKind::PermissionDenied
                    || matches!(raw, Some(32 | 33 | 5));
                if is_sharing && attempt + 1 < total && !delay.is_zero() {
                    std::thread::sleep(delay);
                } else {
                    return Err(err);
                }
            }
        }
    }
    unreachable!()
}

fn format_rollback_failure_message(
    backup: &Path,
    orig_err: &std::io::Error,
    rollback_err: &std::io::Error,
) -> String {
    let backup_name = backup
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("lenovo-control.exe.old");
    if is_ro() {
        format!(
            "Actualizarea a eșuat ({orig_err}) și restaurarea automată a eșuat ({rollback_err}). Backup-ul original se află încă în fișierul '{backup_name}' — redenumește-l manual pentru a restaura aplicația."
        )
    } else {
        format!(
            "Update swap failed ({orig_err}) and automatic rollback also failed ({rollback_err}). The original executable is still preserved as '{backup_name}' — rename it back manually to restore the app."
        )
    }
}

fn copy_handle_to_new_file(src: &mut fs::File, dst: &Path) -> std::io::Result<()> {
    src.seek(SeekFrom::Start(0))?;
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0);
    }
    let mut out = opts.open(dst)?;
    if let Err(err) = verify_open_handle_not_reparse(&out) {
        drop(out);
        let _ = fs::remove_file(dst);
        return Err(err);
    }
    let copy_res = (|| -> std::io::Result<()> {
        let mut buf = [0u8; 64 * 1024];
        loop {
            let n = src.read(&mut buf)?;
            if n == 0 {
                break;
            }
            out.write_all(&buf[..n])?;
        }
        out.sync_all()
    })();
    drop(out);
    if let Err(err) = copy_res {
        let _ = fs::remove_file(dst);
        return Err(err);
    }
    Ok(())
}

/// Replaces `target` with a fresh copy of `staged` via `apply_tmp`, backing up any existing
/// `target` to `backup` and rolling back if the final replacement fails.
pub fn swap_executable_files(
    staged: &Path,
    target: &Path,
    apply_tmp: &Path,
    backup: &Path,
) -> Result<(), String> {
    swap_executable_files_with_retry(staged, target, apply_tmp, backup, SWAP_RETRY_ATTEMPTS, SWAP_RETRY_DELAY)
}

fn swap_executable_files_with_retry(
    staged: &Path,
    target: &Path,
    apply_tmp: &Path,
    backup: &Path,
    attempts: usize,
    delay: Duration,
) -> Result<(), String> {
    for candidate in [staged, target, apply_tmp, backup] {
        reject_reparse_point(candidate).map_err(|e| map_reparse_or_io_error(&e))?;
    }
    let mut staged_file =
        open_staged_locked_read(staged).map_err(|e| map_reparse_or_io_error(&e))?;
    swap_from_handle_with_retry(&mut staged_file, target, apply_tmp, backup, attempts, delay)
}

fn swap_from_handle_with_retry(
    staged_file: &mut fs::File,
    target: &Path,
    apply_tmp: &Path,
    backup: &Path,
    attempts: usize,
    delay: Duration,
) -> Result<(), String> {
    for candidate in [target, apply_tmp, backup] {
        reject_reparse_point(candidate).map_err(|e| map_reparse_or_io_error(&e))?;
    }

    if fs::symlink_metadata(apply_tmp).is_ok() {
        let _ = fs::remove_file(apply_tmp);
    }
    retry_io(attempts, delay, || copy_handle_to_new_file(staged_file, apply_tmp))
        .map_err(|e| map_reparse_or_io_error(&e))?;

    let had_target = fs::symlink_metadata(target).is_ok();
    if had_target {
        if let Err(err) = retry_io(attempts, delay, || atomic_replace_file(target, backup)) {
            let _ = fs::remove_file(apply_tmp);
            return Err(map_reparse_or_io_error(&err));
        }
    }

    if let Err(err) = retry_io(attempts, delay, || atomic_replace_file(apply_tmp, target)) {
        let rollback_err = if had_target && fs::symlink_metadata(backup).is_ok() {
            atomic_replace_file(backup, target).err()
        } else {
            None
        };
        let _ = fs::remove_file(apply_tmp);
        if let Some(rb_err) = rollback_err {
            return Err(format_rollback_failure_message(backup, &err, &rb_err));
        }
        return Err(map_reparse_or_io_error(&err));
    }

    Ok(())
}

/// Updates Inno Setup's `DisplayVersion` registry value when the updated executable sits inside
/// the installer's recorded `InstallLocation`. Errors are logged and ignored.
fn sync_installer_display_version(install_dir: &Path) {
    let subkey = format!(
        "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\{{{INNO_APP_ID}}}_is1"
    );
    let subkey_w = to_wide_null(&subkey);
    unsafe {
        let mut raw_key = HKEY::default();
        if RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(subkey_w.as_ptr()),
            0,
            KEY_READ | KEY_SET_VALUE,
            &mut raw_key,
        ) != ERROR_SUCCESS
        {
            return;
        }
        let key = RegKeyGuard(raw_key);

        let loc_name = to_wide_null("InstallLocation");
        let mut reg_type = REG_VALUE_TYPE::default();
        let mut byte_len = 0u32;
        if RegQueryValueExW(
            key.0,
            PCWSTR(loc_name.as_ptr()),
            None,
            Some(&mut reg_type),
            None,
            Some(&mut byte_len),
        ) != ERROR_SUCCESS
            || reg_type != REG_SZ
            || byte_len == 0
            || byte_len > 8192
        {
            return;
        }
        let mut buf = vec![0u8; byte_len as usize];
        if RegQueryValueExW(
            key.0,
            PCWSTR(loc_name.as_ptr()),
            None,
            Some(&mut reg_type),
            Some(buf.as_mut_ptr()),
            Some(&mut byte_len),
        ) != ERROR_SUCCESS
        {
            return;
        }
        let u16_len = (byte_len as usize) / 2;
        let mut wide: Vec<u16> = buf[..u16_len * 2]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&c| u16::from_le_bytes(c))
            .collect();
        while wide.last() == Some(&0) {
            wide.pop();
        }
        let recorded = PathBuf::from(String::from_utf16_lossy(&wide));
        if !paths_equal_ascii_ci(&recorded, install_dir) {
            return;
        }

        let ver_name = to_wide_null("DisplayVersion");
        let ver_wide = to_wide_null(CURRENT_VERSION);
        let ver_bytes: &[u8] =
            std::slice::from_raw_parts(ver_wide.as_ptr().cast(), ver_wide.len() * 2);
        let _ = RegSetValueExW(key.0, PCWSTR(ver_name.as_ptr()), 0, REG_SZ, Some(ver_bytes));
    }
}

/// Executes the staged `--apply-update` worker flow. Must be called before acquiring the
/// single-instance mutex so the exiting parent does not block replacement.
/// Reads `--expected-sha256 <hex>` from `std::env::args()`, verifies the opened staged binary
/// handle before copying, and copies from that same verified handle.
pub fn run_apply_update(parent_pid: u32, target_name: &str) -> Result<(), String> {
    let args: Vec<String> = std::env::args().collect();
    let expected_hex = parse_expected_sha256_arg(&args).ok_or_else(|| {
        tr(
            "Missing or invalid --expected-sha256 verification digest.",
            "Lipsește sau este invalid hash-ul de verificare --expected-sha256.",
        )
        .to_string()
    })?;
    let expected_hash = decode_hex_32(expected_hex).ok_or_else(|| {
        tr(
            "Invalid --expected-sha256 verification digest.",
            "Hash de verificare --expected-sha256 invalid.",
        )
        .to_string()
    })?;

    let safe_name = validate_target_name(target_name).ok_or_else(|| {
        tr(
            "Invalid target executable name supplied to the updater.",
            "Nume de executabil țintă invalid transmis actualizatorului.",
        )
        .to_string()
    })?;

    let self_exe = std::env::current_exe().map_err(|_| {
        tr(
            "Could not locate the running updater executable.",
            "Nu s-a putut determina calea actualizatorului.",
        )
        .to_string()
    })?;
    let self_name = self_exe
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    if !self_name.eq_ignore_ascii_case(UPDATE_STAGED_NAME) {
        return Err(tr(
            "Update mode can only run from the staged lenovo-control.update.exe binary.",
            "Modul de actualizare poate rula doar din fișierul pregătit lenovo-control.update.exe.",
        )
        .into());
    }
    let dir = self_exe.parent().ok_or_else(|| {
        tr(
            "Could not locate the application folder.",
            "Nu s-a putut determina folderul aplicației.",
        )
        .to_string()
    })?;

    let target = dir.join(&safe_name);
    let apply_tmp = dir.join(UPDATE_APPLY_TMP_NAME);
    let backup = dir.join(format!("{safe_name}.old"));

    for candidate in [&self_exe, &target, &apply_tmp, &backup] {
        reject_reparse_point(candidate).map_err(|e| map_reparse_or_io_error(&e))?;
    }

    wait_for_parent_exit(parent_pid)?;

    // Open with FILE_SHARE_READ (denies write/delete), verify SHA-256 on the handle,
    // and copy directly from that verified handle without reopening by path.
    let mut staged_file =
        open_staged_locked_read(&self_exe).map_err(|e| map_reparse_or_io_error(&e))?;
    let actual_hash = hash_file_handle(&mut staged_file)?;
    if !constant_time_eq(&actual_hash, &expected_hash) {
        return Err(tr(
            "Staged update SHA-256 mismatch — aborted for safety.",
            "Hash-ul SHA-256 al actualizării nu corespunde — operațiune anulată pentru siguranță.",
        )
        .into());
    }

    swap_from_handle_with_retry(
        &mut staged_file,
        &target,
        &apply_tmp,
        &backup,
        SWAP_RETRY_ATTEMPTS,
        SWAP_RETRY_DELAY,
    )?;
    drop(staged_file);
    sync_installer_display_version(dir);

    Command::new(&target).spawn().map_err(|e| {
        if is_ro() {
            format!("Actualizarea a fost instalată, dar aplicația nu a putut fi repornită: {e}")
        } else {
            format!("Update installed, but LenovoControl could not be relaunched: {e}")
        }
    })?;
    Ok(())
}

/// Removes only the fixed-name staging/backup files in `dir` when each exists and passes
/// [`reject_reparse_point`]. Unrelated files are never touched.
pub fn cleanup_stale_update_files_in(dir: &Path, current_exe_name: Option<&str>) {
    let mut names = vec![
        UPDATE_TMP_NAME.to_string(),
        UPDATE_STAGED_NAME.to_string(),
        UPDATE_APPLY_TMP_NAME.to_string(),
    ];
    if let Some(exe_name) = current_exe_name.and_then(validate_target_name) {
        names.push(format!("{exe_name}.old"));
    } else {
        names.push(format!("{APP_EXE_ASSET}.old"));
    }

    for name in names {
        let candidate = dir.join(name);
        if fs::symlink_metadata(&candidate).is_ok() && reject_reparse_point(&candidate).is_ok() {
            let _ = fs::remove_file(&candidate);
        }
    }
}

/// Removes stale update staging/backup files beside the running executable on normal startup.
pub fn cleanup_stale_update_files() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let Some(dir) = exe.parent() else {
        return;
    };
    let exe_name = exe.file_name().and_then(|n| n.to_str());
    cleanup_stale_update_files_in(dir, exe_name);
}

/// Returns the sibling Inno Setup `unins000.exe` path when running an installed copy and the path
/// passes [`reject_reparse_point`].
pub fn installed_uninstaller_path() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    let candidate = dir.join(UNINSTALLER_NAME);
    if fs::symlink_metadata(&candidate).is_ok_and(|m| m.is_file())
        && reject_reparse_point(&candidate).is_ok()
    {
        Some(candidate)
    } else {
        None
    }
}

/// Launches the sibling Inno Setup uninstaller. Callers should exit cleanly when this returns `Ok`.
pub fn launch_uninstaller() -> Result<(), String> {
    let unins = installed_uninstaller_path().ok_or_else(|| {
        tr(
            "Uninstaller not found — this copy appears to be portable.",
            "Dezinstalatorul nu a fost găsit — această copie pare să fie portabilă.",
        )
        .to_string()
    })?;
    Command::new(&unins).spawn().map_err(|e| {
        if is_ro() {
            format!("Nu s-a putut porni dezinstalatorul: {e}")
        } else {
            format!("Could not launch the uninstaller: {e}")
        }
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn to_hex(bytes: &[u8; 32]) -> String {
        let mut s = String::with_capacity(64);
        for b in bytes {
            s.push_str(&format!("{b:02x}"));
        }
        s
    }

    #[test]
    fn semver_parsing_and_comparison() {
        assert_eq!(parse_semver("v0.1.7"), Some((0, 1, 7)));
        assert_eq!(parse_semver("0.2.0-beta.1"), Some((0, 2, 0)));
        assert_eq!(parse_semver("0.2.0+build.42"), Some((0, 2, 0)));
        assert!(parse_semver("vv0.1.12").is_none());
        assert!(parse_semver("1.2").is_none());
        assert!(parse_semver("1.2.3.4").is_none());
        assert!(parse_semver("01.2.3").is_none());
        assert!(parse_semver("1.2.3-").is_none());
        assert!(parse_semver("1.2.3+").is_none());
        assert!(parse_semver("1.2.3-alpha..1").is_none());
        assert!(parse_semver("1.2.3-01").is_none());

        assert!(is_newer_version("0.1.7", "v0.1.8"));
        assert!(is_newer_version("0.1.10", "v0.1.11"));
        assert!(!is_newer_version("0.1.11", "v0.1.11"));
        assert!(!is_newer_version("0.1.11", "v0.1.10"));
        assert!(!is_newer_version("0.1.11", "invalid"));

        // SemVer 2.0 prerelease precedence
        assert!(is_newer_version("0.1.11", "0.1.12-alpha.1"));
        assert!(is_newer_version("0.1.12-alpha.1", "0.1.12"));
        assert!(!is_newer_version("0.1.12", "0.1.12-alpha.1"));
        assert!(is_newer_version("0.1.12-alpha.1", "0.1.12-alpha.2"));
        assert!(is_newer_version("0.1.12-alpha.2", "0.1.12-alpha.10"));
        assert!(is_newer_version("0.1.12-1", "0.1.12-alpha"));
        assert!(is_newer_version("0.1.12-alpha", "0.1.12-alpha.1"));
        assert!(!is_newer_version("0.1.12+build.1", "0.1.12+build.2"));
    }

    #[test]
    fn canonical_release_asset_urls_reject_injection() {
        assert_eq!(
            build_release_asset_path("v0.1.12", APP_EXE_ASSET).as_deref(),
            Some("/MarcoMihalca/LenovoControl/releases/download/v0.1.12/lenovo-control.exe")
        );
        assert_eq!(
            build_release_asset_path("v0.1.12-rc.1", CHECKSUMS_ASSET).as_deref(),
            Some("/MarcoMihalca/LenovoControl/releases/download/v0.1.12-rc.1/SHA256SUMS.txt")
        );
        assert!(build_release_asset_path("v0.1.12/../evil", APP_EXE_ASSET).is_none());
        assert!(build_release_asset_path("v0.1.12?x=1", APP_EXE_ASSET).is_none());
        assert!(build_release_asset_path("v0.1.12 ", APP_EXE_ASSET).is_none());
        assert!(build_release_asset_path("not-a-ver", APP_EXE_ASSET).is_none());
    }

    #[test]
    fn parses_github_release_json_and_validates_url() {
        let sample = r#"{"tag_name":"v0.1.12","html_url":"https://github.com/MarcoMihalca/LenovoControl/releases/tag/v0.1.12"}"#;
        let info = parse_github_release_json(sample).unwrap();
        assert_eq!(info.tag_name, "v0.1.12");
        assert_eq!(
            info.html_url,
            "https://github.com/MarcoMihalca/LenovoControl/releases/tag/v0.1.12"
        );

        let spoofed = r#"{"tag_name":"v0.2.0","html_url":"https://evil.example/payload"}"#;
        let safe = parse_github_release_json(spoofed).unwrap();
        assert_eq!(
            safe.html_url,
            "https://github.com/MarcoMihalca/LenovoControl/releases/tag/v0.2.0"
        );

        let traversal = r#"{"tag_name":"v0.2.0","html_url":"https://github.com/MarcoMihalca/LenovoControl/releases/../../other/repo"}"#;
        let safe_trav = parse_github_release_json(traversal).unwrap();
        assert_eq!(
            safe_trav.html_url,
            "https://github.com/MarcoMihalca/LenovoControl/releases/tag/v0.2.0"
        );

        // Nested fields or strings containing "tag_name" must NOT shadow the top-level field
        let nested = r#"{"body":"mention \"tag_name\":\"v9.9.9\" here","author":{"tag_name":"v8.8.8"},"tag_name":"v\u0030.1.12","assets":[{"html_url":"https://evil.example"}]}"#;
        let parsed_nested = parse_github_release_json(nested).unwrap();
        assert_eq!(parsed_nested.tag_name, "v0.1.12");
        assert_eq!(
            parsed_nested.html_url,
            "https://github.com/MarcoMihalca/LenovoControl/releases/tag/v0.1.12"
        );

        // Duplicate top-level key rejected, surrogate pairs decoded cleanly
        assert!(extract_json_string(r#"{"tag_name":"v0.1.12","tag_name":"v9.9.9"}"#, "tag_name").is_none());
        assert_eq!(extract_json_string(r#"{"note":"\uD83D\uDE00"}"#, "note").as_deref(), Some("\u{1F600}"));
        assert!(is_safe_release_url("https://github.com/MarcoMihalca/LenovoControl/releases/tag/v0.1.12"));
        assert!(!is_safe_release_url("https://github.com/MarcoMihalca/LenovoControl/releases/../evil"));
        assert!(!is_safe_release_url("https://github.com/MarcoMihalca/LenovoControl/releases/tag/v0.1.12?a=1"));
        assert!(!is_safe_release_url("https://github.com/MarcoMihalca/LenovoControl/releases/tag/v0.1.12#x"));
        assert!(!is_safe_release_url("https://github.com/MarcoMihalca/LenovoControl/releases/tag/v0.1.12\n"));
        assert!(!is_safe_release_url("https://github.com/MarcoMihalca/LenovoControl/releases\\tag"));

        let bad_tag = r#"{"tag_name":"v0.1.12/../../evil"}"#;
        assert!(parse_github_release_json(bad_tag).is_err());
    }

    #[test]
    fn parses_sha256sums_with_bom_crlf_multi_asset_and_decoys() {
        let setup_hash = "1111111111111111111111111111111111111111111111111111111111111111";
        let decoy_hash = "2222222222222222222222222222222222222222222222222222222222222222";
        let exe_hash_upper = "BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD";
        let content = format!(
            "\u{feff}{setup_hash}  LenovoControl-Setup-v0.1.12.exe\r\n\
             {decoy_hash}  not-lenovo-control.exe\r\n\
             {exe_hash_upper} *lenovo-control.exe\r\n"
        );
        let parsed = parse_sha256sums_for(&content, APP_EXE_ASSET).expect("match exe");
        assert_eq!(to_hex(&parsed), exe_hash_upper.to_ascii_lowercase());

        // Single space also accepted
        let single_space = format!("{exe_hash_upper} lenovo-control.exe\n");
        assert!(parse_sha256sums_for(&single_space, APP_EXE_ASSET).is_some());

        // Short/invalid hex and missing file rejected
        assert!(parse_sha256sums_for("abcd  lenovo-control.exe\n", APP_EXE_ASSET).is_none());
        assert!(parse_sha256sums_for(&format!("{decoy_hash}  other.exe\n"), APP_EXE_ASSET).is_none());
    }

    #[test]
    fn bcrypt_sha256_known_vectors_and_constant_time_eq() {
        let empty = sha256_bytes(b"").expect("hash empty");
        assert_eq!(
            to_hex(&empty),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        let abc = sha256_bytes(b"abc").expect("hash abc");
        assert_eq!(
            to_hex(&abc),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert!(constant_time_eq(&abc, &abc));
        assert!(!constant_time_eq(&abc, &empty));
    }

    #[test]
    fn validates_target_exe_name_strictly() {
        assert_eq!(
            validate_target_name("lenovo-control.exe").as_deref(),
            Some("lenovo-control.exe")
        );
        assert_eq!(
            validate_target_name("Lenovo-Control.EXE").as_deref(),
            Some("Lenovo-Control.EXE")
        );
        assert_eq!(validate_target_name("MyApp.exe").as_deref(), Some("MyApp.exe"));

        assert!(validate_target_name("").is_none());
        assert!(validate_target_name(".exe").is_none());
        assert!(validate_target_name("LENOVO-CONTROL.UPDATE.EXE").is_none());
        assert!(validate_target_name("lenovo-control.update.tmp").is_none());
        assert!(validate_target_name("lenovo-control.apply.tmp").is_none());
        assert!(validate_target_name("lenovo-control.exe:stream").is_none());
        assert!(validate_target_name("..\\lenovo-control.exe").is_none());
        assert!(validate_target_name("sub/lenovo-control.exe").is_none());
        assert!(validate_target_name("C:lenovo-control.exe").is_none());
        assert!(validate_target_name("lenovo-control.bat").is_none());
        assert!(validate_target_name(" lenovo-control.exe").is_none());
        assert!(validate_target_name("CON.exe").is_none());
        assert!(validate_target_name("nul.foo.exe").is_none());
        assert!(validate_target_name("COM1.exe").is_none());
        assert!(validate_target_name("LPT9.exe").is_none());
        assert!(validate_target_name("unins000.exe").is_none());
    }

    #[test]
    fn expected_sha256_arg_parent_pid_zero_and_rollback_message() {
        let valid_hex = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let args = vec![
            "lenovo-control.update.exe".to_string(),
            "--expected-sha256".to_string(),
            valid_hex.to_string(),
        ];
        assert_eq!(parse_expected_sha256_arg(&args), Some(valid_hex));
        let bad_args = vec![
            "lenovo-control.update.exe".to_string(),
            "--expected-sha256".to_string(),
            "not-hex".to_string(),
        ];
        assert_eq!(parse_expected_sha256_arg(&bad_args), None);
        assert_eq!(parse_expected_sha256_arg(&[]), None);

        assert!(wait_for_parent_exit(0).is_err());

        let msg = format_rollback_failure_message(
            Path::new(r"C:\Apps\lenovo-control.exe.old"),
            &std::io::Error::other("swap err"),
            &std::io::Error::other("rb err"),
        );
        assert!(msg.contains("lenovo-control.exe.old"), "msg={msg}");
    }

    #[test]
    fn swap_and_cleanup_handle_stale_backup_missing_target_and_unrelated_files() {
        let dir = std::env::temp_dir().join(format!("lenovocontrol_upd_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let staged = dir.join(UPDATE_STAGED_NAME);
        let target = dir.join("MyApp.exe");
        let apply_tmp = dir.join(UPDATE_APPLY_TMP_NAME);
        let backup = dir.join("MyApp.exe.old");
        let unrelated = dir.join("keep-me.txt");

        fs::write(&staged, b"MZ-new").unwrap();
        fs::write(&target, b"MZ-old").unwrap();
        fs::write(&backup, b"MZ-stale").unwrap();
        fs::write(&unrelated, b"hello").unwrap();

        swap_executable_files_with_retry(&staged, &target, &apply_tmp, &backup, 1, Duration::ZERO)
            .expect("swap over existing target and stale backup");
        assert_eq!(fs::read(&target).unwrap(), b"MZ-new");
        assert_eq!(fs::read(&backup).unwrap(), b"MZ-old");
        assert!(!apply_tmp.exists());

        // Swap when target is absent
        fs::remove_file(&target).unwrap();
        fs::write(&staged, b"MZ-v2").unwrap();
        swap_executable_files_with_retry(&staged, &target, &apply_tmp, &backup, 1, Duration::ZERO)
            .expect("swap when target absent");
        assert_eq!(fs::read(&target).unwrap(), b"MZ-v2");

        // Rollback check: missing staged leaves target untouched
        let missing_staged = dir.join("does-not-exist.exe");
        assert!(swap_executable_files_with_retry(
            &missing_staged,
            &target,
            &apply_tmp,
            &backup,
            1,
            Duration::ZERO,
        )
        .is_err());
        assert_eq!(fs::read(&target).unwrap(), b"MZ-v2");

        // Cleanup removes only staging & backup files, keeping unrelated & active exe
        fs::write(dir.join(UPDATE_TMP_NAME), b"tmp").unwrap();
        fs::write(&apply_tmp, b"apply").unwrap();
        cleanup_stale_update_files_in(&dir, Some("MyApp.exe"));
        assert!(!staged.exists());
        assert!(!backup.exists());
        assert!(!apply_tmp.exists());
        assert!(!dir.join(UPDATE_TMP_NAME).exists());
        assert!(target.exists());
        assert_eq!(fs::read(&unrelated).unwrap(), b"hello");

        let _ = fs::remove_dir_all(&dir);
    }
}
