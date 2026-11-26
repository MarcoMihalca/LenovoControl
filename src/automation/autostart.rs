use std::os::windows::process::CommandExt;
use std::process::Command;

use thiserror::Error;

const TASK_NAME: &str = r"\LOQControl_AutoStart";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutostartMode {
    Disabled,
    Normal,
    Minimized,
}

impl AutostartMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Disabled => "Dezactivat",
            Self::Normal => "Fereastră Normală",
            Self::Minimized => "Minimizat în Tray",
        }
    }
}

#[derive(Debug, Error)]
pub enum AutostartError {
    #[error("Nu s-a putut determina calea executabilului: {0}")]
    ExePath(#[from] std::io::Error),
    #[error("schtasks a eșuat: {0}")]
    Schtasks(String),
}

pub fn is_autostart_enabled() -> bool {
    current_autostart_mode() != AutostartMode::Disabled
}

fn query_task_xml() -> Option<String> {
    let output = Command::new("schtasks")
        .args(["/Query", "/TN", TASK_NAME, "/XML"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).into_owned())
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
/// and with no execution timeout (`PT0S`).
pub fn build_task_xml(exe_path: &str, minimized: bool) -> String {
    let escaped_exe = xml_escape(exe_path);
    let args_tag = if minimized {
        "\r\n      <Arguments>--minimized</Arguments>"
    } else {
        ""
    };
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-16\"?>\r\n\
<Task version=\"1.2\" xmlns=\"http://schemas.microsoft.com/windows/2004/02/mit/task\">\r\n\
  <Triggers>\r\n\
    <LogonTrigger>\r\n\
      <Enabled>true</Enabled>\r\n\
    </LogonTrigger>\r\n\
  </Triggers>\r\n\
  <Principals>\r\n\
    <Principal id=\"Author\">\r\n\
      <LogonType>InteractiveToken</LogonType>\r\n\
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

fn encode_utf16le_bom(s: &str) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(2 + s.len() * 2);
    bytes.extend_from_slice(&[0xFF, 0xFE]);
    for unit in s.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    bytes
}

/// Upgrades an older `\LOQControl_AutoStart` task created with default `schtasks /Create` flags
/// (`DisallowStartIfOnBatteries=true`) so autostart also works on battery and never stops on unplug.
pub fn upgrade_legacy_task_if_needed() {
    let Some(xml) = query_task_xml() else {
        return;
    };
    if xml.contains("<DisallowStartIfOnBatteries>true</DisallowStartIfOnBatteries>")
        || xml.contains("<StopIfGoingOnBatteries>true</StopIfGoingOnBatteries>")
    {
        let mode = parse_autostart_mode_from_xml(&xml);
        if let Err(err) = set_autostart_mode(mode) {
            tracing::warn!("Could not upgrade legacy autostart task: {err}");
        } else {
            tracing::info!("Upgraded \\LOQControl_AutoStart task XML (battery-safe, mode={mode:?})");
        }
    }
}

pub fn set_autostart_mode(mode: AutostartMode) -> Result<(), AutostartError> {
    match mode {
        AutostartMode::Disabled => {
            let output = Command::new("schtasks")
                .args(["/Delete", "/TN", TASK_NAME, "/F"])
                .creation_flags(CREATE_NO_WINDOW)
                .output()?;
            if !output.status.success() && is_autostart_enabled() {
                let stderr = String::from_utf8_lossy(&output.stderr);
                return Err(AutostartError::Schtasks(stderr.trim().to_string()));
            }
        }
        AutostartMode::Normal | AutostartMode::Minimized => {
            let exe = std::env::current_exe()?;
            let xml = build_task_xml(&exe.to_string_lossy(), mode == AutostartMode::Minimized);
            let temp_path = std::env::temp_dir().join("loq_control_autostart_task.xml");
            std::fs::write(&temp_path, encode_utf16le_bom(&xml))?;

            let output = Command::new("schtasks")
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
        let min_xml = build_task_xml(r"C:\Apps\loq-control.exe", true);
        assert!(min_xml.contains("<Arguments>--minimized</Arguments>"));
        assert!(min_xml.contains("<DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>"));
        assert!(min_xml.contains("<StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>"));
        assert_eq!(parse_autostart_mode_from_xml(&min_xml), AutostartMode::Minimized);

        let norm_xml = build_task_xml(r"C:\Apps\loq-control.exe", false);
        assert!(!norm_xml.contains("--minimized"));
        assert_eq!(parse_autostart_mode_from_xml(&norm_xml), AutostartMode::Normal);
    }
}
