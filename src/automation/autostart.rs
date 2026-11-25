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

pub fn current_autostart_mode() -> AutostartMode {
    let Ok(output) = Command::new("schtasks")
        .args(["/Query", "/TN", TASK_NAME, "/FO", "LIST", "/V"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
    else {
        return AutostartMode::Disabled;
    };
    if !output.status.success() {
        return AutostartMode::Disabled;
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    if stdout.contains("--minimized") {
        AutostartMode::Minimized
    } else {
        AutostartMode::Normal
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
            let tr = if mode == AutostartMode::Minimized {
                format!("\"{}\" --minimized", exe.display())
            } else {
                format!("\"{}\"", exe.display())
            };
            let output = Command::new("schtasks")
                .args([
                    "/Create",
                    "/TN",
                    TASK_NAME,
                    "/TR",
                    &tr,
                    "/SC",
                    "ONLOGON",
                    "/RL",
                    "HIGHEST",
                    "/F",
                ])
                .creation_flags(CREATE_NO_WINDOW)
                .output()?;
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
