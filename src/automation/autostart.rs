use std::os::windows::process::CommandExt;
use std::process::Command;

use thiserror::Error;

const TASK_NAME: &str = r"\LOQControl_AutoStart";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Error)]
pub enum AutostartError {
    #[error("Nu s-a putut determina calea executabilului: {0}")]
    ExePath(#[from] std::io::Error),
    #[error("schtasks a eșuat: {0}")]
    Schtasks(String),
}

pub fn is_autostart_enabled() -> bool {
    Command::new("schtasks")
        .args(["/Query", "/TN", TASK_NAME])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

pub fn set_autostart(enabled: bool) -> Result<(), AutostartError> {
    if enabled {
        let exe = std::env::current_exe()?;
        let tr = format!("\"{}\" --minimized", exe.display());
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
    } else {
        let output = Command::new("schtasks")
            .args(["/Delete", "/TN", TASK_NAME, "/F"])
            .creation_flags(CREATE_NO_WINDOW)
            .output()?;
        // Ignore "cannot find the file" if already deleted
        if !output.status.success() && is_autostart_enabled() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(AutostartError::Schtasks(stderr.trim().to_string()));
        }
    }
    Ok(())
}
