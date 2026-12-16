use std::ffi::c_void;
use std::ptr;

use windows::core::PCWSTR;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

use crate::i18n::{is_ro, tr};

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
const GITHUB_API_HOST: &str = "api.github.com";
const GITHUB_RELEASES_PATH: &str = "/repos/MarcoMihalca/LenovoControl/releases/latest";
const ALLOWED_RELEASE_URL_PREFIX: &str = "https://github.com/MarcoMihalca/LenovoControl/releases/";
const MAX_RESPONSE_BYTES: usize = 256 * 1024;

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
    Error(String),
}

// Minimal WinHTTP FFI (winhttp.dll is built into Windows; avoids pulling in heavy HTTP crates)
type HInternet = *mut c_void;

const WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY: u32 = 4;
const WINHTTP_ACCESS_TYPE_DEFAULT_PROXY: u32 = 0;
const INTERNET_DEFAULT_HTTPS_PORT: u16 = 443;
const WINHTTP_FLAG_SECURE: u32 = 0x0080_0000;
const WINHTTP_QUERY_STATUS_CODE: u32 = 19;
const WINHTTP_QUERY_FLAG_NUMBER: u32 = 0x2000_0000;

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

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Parses a SemVer string like `"v0.1.7"` or `"0.2.0-beta.1"` into `(major, minor, patch)`.
pub fn parse_semver(raw: &str) -> Option<(u32, u32, u32)> {
    let trimmed = raw.trim().trim_start_matches(['v', 'V']);
    let core = trimmed.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u32>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u32>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u32>().ok()?;
    Some((major, minor, patch))
}

/// Returns `true` when `latest` is strictly newer than `current`.
pub fn is_newer_version(current: &str, latest: &str) -> bool {
    match (parse_semver(current), parse_semver(latest)) {
        (Some(cur), Some(lat)) => lat > cur,
        _ => false,
    }
}

/// Extracts a top-level JSON string property (sufficient for GitHub's `/releases/latest` JSON).
fn extract_json_string(json: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let start = json.find(&needle)? + needle.len();
    let rest = json[start..].trim_start();
    let rest = rest.strip_prefix(':')?.trim_start();
    let rest = rest.strip_prefix('"')?;
    let mut out = String::new();
    let mut chars = rest.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Some(out),
            '\\' => match chars.next()? {
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                '/' => out.push('/'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                other => out.push(other),
            },
            other => out.push(other),
        }
    }
    None
}

/// Parses GitHub `/releases/latest` JSON and validates the release URL against this repository.
pub fn parse_github_release_json(json: &str) -> Result<ReleaseInfo, String> {
    let tag_name = extract_json_string(json, "tag_name")
        .filter(|s| parse_semver(s).is_some())
        .ok_or_else(|| {
            tr(
                "Invalid release information from GitHub — please try again later.",
                "Informații de versiune invalide de la GitHub — încearcă din nou mai târziu.",
            )
            .to_string()
        })?;
    let html_url = extract_json_string(json, "html_url")
        .filter(|u| u.starts_with(ALLOWED_RELEASE_URL_PREFIX))
        .unwrap_or_else(|| format!("{ALLOWED_RELEASE_URL_PREFIX}tag/{tag_name}"));
    Ok(ReleaseInfo { tag_name, html_url })
}

/// Queries GitHub Releases over HTTPS via native WinHTTP (blocking — run on a background thread).
pub fn check_latest_release() -> Result<Option<ReleaseInfo>, String> {
    let body = winhttp_get_https(GITHUB_API_HOST, GITHUB_RELEASES_PATH)?;
    let info = parse_github_release_json(&body)?;
    if is_newer_version(CURRENT_VERSION, &info.tag_name) {
        Ok(Some(info))
    } else {
        Ok(None)
    }
}

/// Opens a validated GitHub release URL in the user's default browser.
pub fn open_release_url(url: &str) -> bool {
    if !url.starts_with(ALLOWED_RELEASE_URL_PREFIX) {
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

fn winhttp_get_https(host: &str, path: &str) -> Result<String, String> {
    let ua = to_wide_null(&format!("LOQControl/{CURRENT_VERSION}"));
    let host_w = to_wide_null(host);
    let verb_w = to_wide_null("GET");
    let path_w = to_wide_null(path);
    let headers_w = to_wide_null("Accept: application/vnd.github+json\r\n");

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
            return Err(tr(
                "Could not initialize network session — check your Windows network settings.",
                "Nu s-a putut inițializa conexiunea de rețea — verifică setările de rețea Windows.",
            )
            .into());
        }
        let _session = WinHttpGuard(session);
        let _ = WinHttpSetTimeouts(session, 5000, 5000, 5000, 8000);

        let connect = WinHttpConnect(session, host_w.as_ptr(), INTERNET_DEFAULT_HTTPS_PORT, 0);
        if connect.is_null() {
            return Err(tr(
                "Could not connect to GitHub — check your internet connection.",
                "Nu s-a putut stabili conexiunea cu GitHub — verifică conexiunea la internet.",
            )
            .into());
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
            return Err(tr(
                "Could not prepare update request — please try again.",
                "Nu s-a putut pregăti cererea de actualizare — încearcă din nou.",
            )
            .into());
        }
        let _request = WinHttpGuard(request);

        let _ = WinHttpAddRequestHeaders(request, headers_w.as_ptr(), u32::MAX, 0x2000_0000);

        if WinHttpSendRequest(request, ptr::null(), 0, ptr::null(), 0, 0, 0) == 0 {
            return Err(tr(
                "Network unreachable or offline — check your internet connection.",
                "Rețea indisponibilă sau offline — verifică conexiunea la internet.",
            )
            .into());
        }
        if WinHttpReceiveResponse(request, ptr::null_mut()) == 0 {
            return Err(tr(
                "No response from GitHub — please try again later.",
                "Niciun răspuns de la GitHub — încearcă din nou mai târziu.",
            )
            .into());
        }

        let mut status_code: u32 = 0;
        let mut status_len = std::mem::size_of::<u32>() as u32;
        let mut idx: u32 = 0;
        if WinHttpQueryHeaders(
            request,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            ptr::null(),
            &mut status_code as *mut u32 as *mut c_void,
            &mut status_len,
            &mut idx,
        ) != 0
            && status_code != 200
        {
            return Err(if is_ro() {
                format!("GitHub a răspuns cu eroarea HTTP {status_code} — încearcă din nou mai târziu.")
            } else {
                format!("GitHub returned HTTP {status_code} — please try again later.")
            });
        }

        let mut buf = Vec::with_capacity(8192);
        let mut chunk = [0u8; 4096];
        loop {
            let mut read = 0u32;
            if WinHttpReadData(
                request,
                chunk.as_mut_ptr() as *mut c_void,
                chunk.len() as u32,
                &mut read,
            ) == 0
            {
                return Err(tr(
                    "Connection interrupted while reading update info — please try again.",
                    "Conexiunea a fost întreruptă la citirea actualizărilor — încearcă din nou.",
                )
                .into());
            }
            if read == 0 {
                break;
            }
            let remaining = MAX_RESPONSE_BYTES.saturating_sub(buf.len());
            if remaining == 0 {
                break;
            }
            let take = (read as usize).min(remaining);
            buf.extend_from_slice(&chunk[..take]);
        }

        String::from_utf8(buf).map_err(|_| {
            tr(
                "Unexpected response format from GitHub — please try again later.",
                "Format de răspuns neașteptat de la GitHub — încearcă din nou mai târziu.",
            )
            .into()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_parsing_and_comparison() {
        assert_eq!(parse_semver("v0.1.7"), Some((0, 1, 7)));
        assert_eq!(parse_semver("0.2.0-beta.1"), Some((0, 2, 0)));
        assert!(is_newer_version("0.1.7", "v0.1.8"));
        assert!(is_newer_version("0.1.9", "v0.2.0"));
        assert!(!is_newer_version("0.1.8", "v0.1.8"));
        assert!(!is_newer_version("0.1.8", "v0.1.7"));
        assert!(!is_newer_version("0.1.8", "invalid"));
    }

    #[test]
    fn parses_github_release_json_and_validates_url() {
        let sample = r#"{"tag_name":"v0.1.9","html_url":"https://github.com/MarcoMihalca/LenovoControl/releases/tag/v0.1.9"}"#;
        let info = parse_github_release_json(sample).unwrap();
        assert_eq!(info.tag_name, "v0.1.9");
        assert_eq!(
            info.html_url,
            "https://github.com/MarcoMihalca/LenovoControl/releases/tag/v0.1.9"
        );

        // Untrusted URL is replaced with the canonical repo release URL
        let spoofed = r#"{"tag_name":"v0.2.0","html_url":"https://evil.example/payload"}"#;
        let safe = parse_github_release_json(spoofed).unwrap();
        assert_eq!(
            safe.html_url,
            "https://github.com/MarcoMihalca/LenovoControl/releases/tag/v0.2.0"
        );
    }
}
