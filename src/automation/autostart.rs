use std::io::Write;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;

use thiserror::Error;

use crate::config::reject_reparse_point;
use crate::i18n::tr;

const TASK_NAME: &str = r"\LenovoControl_AutoStart";
const TASK_NAME_LEGACY: &str = r"\LOQControl_AutoStart";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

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

fn current_user_id() -> Option<String> {
    let user = std::env::var("USERNAME").ok()?;
    let user = user.trim();
    if user.is_empty() {
        return None;
    }
    if let Ok(domain) = std::env::var("USERDOMAIN") {
        let domain = domain.trim();
        if !domain.is_empty() {
            return Some(format!("{domain}\\{user}"));
        }
    }
    Some(user.to_string())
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

#[derive(Debug, Error)]
pub enum AutostartError {
    #[error("Could not determine executable path: {0}")]
    ExePath(#[from] std::io::Error),
    #[error("schtasks failed: {0}")]
    Schtasks(String),
}

pub fn is_autostart_enabled() -> bool {
    current_autostart_mode() != AutostartMode::Disabled
}

fn query_task_xml_by_name(task_name: &str) -> Option<String> {
    let output = Command::new(system32_exe("schtasks.exe"))
        .args(["/Query", "/TN", task_name, "/XML"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(decode_schtasks_output(&output.stdout))
}

fn query_task_xml() -> Option<String> {
    query_task_xml_by_name(TASK_NAME)
}

pub fn parse_autostart_mode_from_xml(xml: &str) -> AutostartMode {
    if xml.contains("--minimized") {
        AutostartMode::Minimized
    } else {
        AutostartMode::Normal
    }
}

pub fn current_autostart_mode() -> AutostartMode {
    match query_task_xml() {
        Some(xml) => parse_autostart_mode_from_xml(&xml),
        None => AutostartMode::Disabled,
    }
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
        "\r\n      <Arguments>--minimized</Arguments>"
    } else {
        ""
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
    let current_xml = query_task_xml();
    let legacy_xml = if current_xml.is_none() {
        query_task_xml_by_name(TASK_NAME_LEGACY)
    } else {
        None
    };
    if let Some(mode) = resolve_legacy_task_migration(current_xml.as_deref(), legacy_xml.as_deref())
    {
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
    if xml.contains("<DisallowStartIfOnBatteries>true</DisallowStartIfOnBatteries>")
        || xml.contains("<StopIfGoingOnBatteries>true</StopIfGoingOnBatteries>")
    {
        let mode = parse_autostart_mode_from_xml(&xml);
        if let Err(err) = set_autostart_mode(mode) {
            tracing::warn!("Could not upgrade legacy autostart task: {err}");
        } else {
            tracing::info!("Upgraded \\LenovoControl_AutoStart task XML (battery-safe, mode={mode:?})");
        }
    }
}

pub fn set_autostart_mode(mode: AutostartMode) -> Result<(), AutostartError> {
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
            if !output.status.success() && is_autostart_enabled() {
                let stderr = String::from_utf8_lossy(&output.stderr);
                return Err(AutostartError::Schtasks(stderr.trim().to_string()));
            }
        }
        AutostartMode::Normal | AutostartMode::Minimized => {
            let exe = std::env::current_exe()?;
            let xml = build_task_xml(&exe.to_string_lossy(), mode == AutostartMode::Minimized);

            let stage_dir = secure_xml_staging_dir();
            // Validate all existing ancestors BEFORE creating the staging directory
            reject_reparse_point(&stage_dir)?;
            std::fs::create_dir_all(&stage_dir)?;
            reject_reparse_point(&stage_dir)?;
            let pid = std::process::id();
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let temp_path = stage_dir.join(format!("autostart_{pid}_{nanos}.xml"));
            reject_reparse_point(&temp_path)?;
            {
                let mut f = std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&temp_path)?;
                f.write_all(&encode_utf16le_bom(&xml))?;
                f.sync_all()?;
            }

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
            let _ = std::fs::remove_file(&temp_path);

            let output = output?;
            if !output.status.success() {
                let stderr = String::from_utf8_lossy(&output.stderr);
                return Err(AutostartError::Schtasks(stderr.trim().to_string()));
            }
        }
    }
    Ok(())
}

pub fn set_autostart(enabled: bool) -> Result<(), AutostartError> {
    set_autostart_mode(if enabled {
        AutostartMode::Minimized
    } else {
        AutostartMode::Disabled
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_and_parses_battery_safe_task_xml() {
        let min_xml = build_task_xml_for_user(r"C:\Apps\lenovo-control.exe", true, None);
        assert!(min_xml.contains("<Arguments>--minimized</Arguments>"));
        assert!(min_xml.contains("<DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>"));
        assert!(min_xml.contains("<StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>"));
        assert_eq!(parse_autostart_mode_from_xml(&min_xml), AutostartMode::Minimized);

        let norm_xml = build_task_xml_for_user(r"C:\Apps\lenovo-control.exe", false, None);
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
}
