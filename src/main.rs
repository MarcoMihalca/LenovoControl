#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;

use parking_lot::RwLock;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, HANDLE, LPARAM, WPARAM,
};
use windows::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
use windows::Win32::System::LibraryLoader::SetDllDirectoryW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, IsIconic, MessageBoxW, PostMessageW, RegisterWindowMessageW, SetForegroundWindow,
    ShowWindowAsync, MB_ICONERROR, MB_OK, SW_RESTORE, SW_SHOW,
};

use lenovo_control::config::{reject_reparse_point_abs, AppConfig};
use lenovo_control::hardware::telemetry::{spawn_telemetry_thread, TelemetryStore};
use lenovo_control::hardware::{build_probe_report, HardwareController};
use lenovo_control::tray::{
    generate_icon_rgba, uncloak_window_for_show, MAIN_WINDOW_TITLE, SHOW_EXISTING_MSG_NAME,
    TRAY_WND_CLASS,
};
use lenovo_control::ui::LenovoControlApp;
use lenovo_control::updater;

struct SingleInstanceGuard(HANDLE);

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

fn focus_existing_instance() {
    let tray_class: Vec<u16> = TRAY_WND_CLASS
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let msg_name: Vec<u16> = SHOW_EXISTING_MSG_NAME
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        // Prefer UIPI-permitted registered window message to the existing instance's tray window
        // so a non-elevated second launch can safely wake an elevated hidden instance.
        let show_msg = RegisterWindowMessageW(PCWSTR(msg_name.as_ptr()));
        if show_msg != 0 {
            if let Ok(tray_hwnd) = FindWindowW(PCWSTR(tray_class.as_ptr()), PCWSTR::null()) {
                if !tray_hwnd.0.is_null()
                    && PostMessageW(tray_hwnd, show_msg, WPARAM(0), LPARAM(0)).is_ok()
                {
                    return;
                }
            }
        }

        let title: Vec<u16> = MAIN_WINDOW_TITLE
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        if let Ok(hwnd) = FindWindowW(PCWSTR::null(), PCWSTR(title.as_ptr())) {
            if !hwnd.0.is_null() {
                uncloak_window_for_show(hwnd);
                if IsIconic(hwnd).as_bool() {
                    let _ = ShowWindowAsync(hwnd, SW_RESTORE);
                } else {
                    let _ = ShowWindowAsync(hwnd, SW_SHOW);
                }
                let _ = SetForegroundWindow(hwnd);
            }
        }
    }
}

fn acquire_single_instance() -> Option<SingleInstanceGuard> {
    let name: Vec<u16> = "Global\\LenovoControl_SingleInstance_Mutex\0"
        .encode_utf16()
        .collect();
    unsafe {
        match CreateMutexW(None, false, PCWSTR(name.as_ptr())) {
            Ok(handle) => {
                if GetLastError() == ERROR_ALREADY_EXISTS {
                    let _ = CloseHandle(handle);
                    focus_existing_instance();
                    return None;
                }
                Some(SingleInstanceGuard(handle))
            }
            Err(err) => {
                if err.code() == ERROR_ACCESS_DENIED.to_hresult() {
                    focus_existing_instance();
                }
                None
            }
        }
    }
}

/// Replaces a known path prefix case-insensitively on UTF-8 char boundaries.
fn replace_prefix_ci(text: &str, needle: &str, replacement: &str) -> String {
    if needle.is_empty() {
        return text.to_string();
    }
    let needle_lower = needle.to_lowercase();
    let needle_chars: Vec<char> = needle_lower.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    while i < text.len() {
        let rest = &text[i..];
        let mut iter = rest.char_indices();
        let mut matched = true;
        let mut end_offset = 0usize;
        for &nc in &needle_chars {
            match iter.next() {
                Some((_, ch)) => {
                    let mut lower_it = ch.to_lowercase();
                    if lower_it.next() != Some(nc) || lower_it.next().is_some() {
                        matched = false;
                        break;
                    }
                    end_offset += ch.len_utf8();
                }
                None => {
                    matched = false;
                    break;
                }
            }
        }
        if matched {
            let next_byte = text.as_bytes().get(i + end_offset).copied();
            let boundary_ok = matches!(
                next_byte,
                None | Some(b'\\' | b'/' | b' ' | b'\t' | b'\r' | b'\n' | b'"' | b'\'' | b':' | b')')
            );
            if boundary_ok {
                out.push_str(replacement);
                i += end_offset;
                continue;
            }
        }
        let Some(ch) = rest.chars().next() else {
            break;
        };
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn scrub_user_paths_with_profile(text: &str, user_profile: Option<&str>, user_name: Option<&str>) -> String {
    let mut stage = text.to_string();
    if let Some(profile) = user_profile.map(str::trim).filter(|p| !p.is_empty()) {
        let profile_bs = profile.replace('/', "\\");
        let profile_fs = profile.replace('\\', "/");
        let drive = profile_bs.chars().next().unwrap_or('C');
        let repl_bs = format!("{drive}:\\Users\\<USER>");
        let repl_fs = format!("{drive}:/Users/<USER>");
        stage = replace_prefix_ci(&stage, &profile_bs, &repl_bs);
        if profile_fs != profile_bs {
            stage = replace_prefix_ci(&stage, &profile_fs, &repl_fs);
        }
    }
    if let Some(name) = user_name.map(str::trim).filter(|n| n.len() >= 2) {
        let users_bs = format!("\\Users\\{name}");
        let users_fs = format!("/Users/{name}");
        stage = replace_prefix_ci(&stage, &users_bs, "\\Users\\<USER>");
        stage = replace_prefix_ci(&stage, &users_fs, "/Users/<USER>");
    }

    let mut out = String::with_capacity(stage.len());
    let bytes = stage.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let rest = &stage[i..];
        let rb = rest.as_bytes();
        if rb.len() >= 9
            && rb[0].is_ascii_alphabetic()
            && rb[1] == b':'
            && matches!(rb[2], b'\\' | b'/')
            && rb[3..8].eq_ignore_ascii_case(b"users")
            && matches!(rb[8], b'\\' | b'/')
        {
            let sep = rb[2] as char;
            out.push(rb[0] as char);
            out.push(':');
            out.push(sep);
            out.push_str("Users");
            out.push(sep);
            out.push_str("<USER>");
            i += 9;
            while i < bytes.len()
                && !matches!(
                    bytes[i],
                    b'\\' | b'/' | b' ' | b'\t' | b'\r' | b'\n' | b'"' | b'\'' | b':' | b')'
                )
            {
                i += 1;
            }
        } else {
            let Some(ch) = rest.chars().next() else {
                break;
            };
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

/// Replaces Windows user profile paths (`C:\Users\<name>\` or `C:/Users/<name>/`, including
/// usernames containing spaces via `%USERPROFILE%` / `%USERNAME%`) with `C:\Users\<USER>\`
/// so `crash.log` and error dialogs never leak the local username.
fn scrub_user_paths(text: &str) -> String {
    let profile = std::env::var("USERPROFILE").ok();
    let username = std::env::var("USERNAME").ok();
    scrub_user_paths_with_profile(text, profile.as_deref(), username.as_deref())
}

fn show_error_dialog(title: &str, msg: &str) {
    let scrubbed = scrub_user_paths(msg);
    if let Ok(cfg_path) = AppConfig::config_path() {
        if let Some(dir) = cfg_path.parent() {
            let crash_path = dir.join("crash.log");
            if reject_reparse_point_abs(&crash_path).is_ok()
                && std::fs::create_dir_all(dir).is_ok()
                && reject_reparse_point_abs(&crash_path).is_ok()
            {
                let _ = std::fs::write(&crash_path, &scrubbed);
            }
        }
    }
    let title_w: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    let msg_w: Vec<u16> = scrubbed.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(msg_w.as_ptr()),
            PCWSTR(title_w.as_ptr()),
            MB_OK | MB_ICONERROR,
        );
    }
}

fn main() -> eframe::Result<()> {
    // Remove the current working directory from the Win32 DLL search order (prevents CWD DLL hijacking when elevated).
    unsafe {
        let empty = [0u16];
        let _ = SetDllDirectoryW(PCWSTR(empty.as_ptr()));
    }

    let args: Vec<String> = std::env::args().collect();
    let is_probe = args.iter().any(|a| a == "--probe");
    let start_minimized = args.iter().any(|a| a == "--minimized");
    let from_autostart = args.iter().any(|a| a == "--from-autostart");

    // Respect Task Manager -> Startup apps "Disabled" toggle on scheduled logon launches
    // while keeping manual launches unrestricted.
    if from_autostart && lenovo_control::automation::autostart::is_startup_approved_disabled() {
        return Ok(());
    }

    if !is_probe {
        std::panic::set_hook(Box::new(|info| {
            show_error_dialog(
                lenovo_control::i18n::tr(
                    "LenovoControl — Unexpected Error",
                    "LenovoControl — Eroare neașteptată",
                ),
                &info.to_string(),
            );
        }));
    }

    // Handle staged `--apply-update <pid> --target-name <exe_name>` BEFORE taking the
    // single-instance mutex so the exiting parent instance does not block replacement.
    if let Some(pos) = args.iter().position(|a| a == "--apply-update") {
        let parent_pid = args.get(pos + 1).and_then(|s| s.parse::<u32>().ok());
        let target_name = args
            .iter()
            .position(|a| a == "--target-name")
            .and_then(|i| args.get(i + 1))
            .map(String::as_str);
        match (parent_pid, target_name) {
            (Some(pid), Some(name)) => {
                if let Err(err) = updater::run_apply_update(pid, name) {
                    show_error_dialog("LenovoControl — Update Error", &err);
                }
            }
            _ => {
                show_error_dialog(
                    "LenovoControl — Update Error",
                    "Missing or invalid --apply-update arguments.",
                );
            }
        }
        return Ok(());
    }

    if is_probe {
        // Attach to parent PowerShell/cmd console in release builds so --probe prints output
        unsafe {
            let _ = AttachConsole(ATTACH_PARENT_PROCESS);
        }
        let report = build_probe_report();
        if let Some(pos) = args.iter().position(|a| a == "--out") {
            if let Some(path) = args.get(pos + 1) {
                let out_path = Path::new(path);
                if reject_reparse_point_abs(out_path).is_ok() {
                    let _ = std::fs::write(out_path, &report);
                }
            }
        }
        println!("{report}");
        return Ok(());
    }

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let _instance_guard = match acquire_single_instance() {
        Some(g) => g,
        None => {
            tracing::info!("LenovoControl is already running; focusing existing instance.");
            return Ok(());
        }
    };

    updater::cleanup_stale_update_files();

    let cfg = AppConfig::load_or_default();
    lenovo_control::i18n::set_language(cfg.ui.language);
    // Only start minimized when launched with `--minimized` (e.g. from Task Scheduler Startup Mode)
    let start_min = start_minimized;

    let hw = Arc::new(HardwareController::new());
    let telemetry = Arc::new(RwLock::new(TelemetryStore::default()));
    let interval_ms = Arc::new(AtomicU64::new(if start_min {
        cfg.ui.tray_telemetry_interval_ms
    } else {
        cfg.ui.telemetry_interval_ms
    }));
    let stop_flag = Arc::new(AtomicBool::new(false));
    let window_visible = Arc::new(AtomicBool::new(!start_min));
    let display_on = Arc::new(AtomicBool::new(true));
    let system_suspended = Arc::new(AtomicBool::new(false));
    let dgpu_force_refresh = Arc::new(AtomicBool::new(false));
    let dgpu_nvml_paused = Arc::new(AtomicUsize::new(0));

    let tel_handle = spawn_telemetry_thread(
        Arc::clone(&telemetry),
        Arc::clone(&interval_ms),
        Arc::clone(&window_visible),
        Arc::clone(&display_on),
        Arc::clone(&system_suspended),
        Arc::clone(&dgpu_force_refresh),
        Arc::clone(&dgpu_nvml_paused),
        Arc::clone(&stop_flag),
    );

    let (rgba, w, h) = generate_icon_rgba(None);
    let icon = egui::IconData {
        rgba,
        width: w,
        height: h,
    };

    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(MAIN_WINDOW_TITLE)
            .with_inner_size([1040.0, 680.0])
            .with_min_inner_size([860.0, 560.0])
            .with_visible(!start_min)
            .with_icon(icon),
        ..Default::default()
    };

    let stop_after = Arc::clone(&stop_flag);
    let res = eframe::run_native(
        MAIN_WINDOW_TITLE,
        native_options,
        Box::new(move |cc| {
            Ok(Box::new(LenovoControlApp::new(
                cc,
                hw,
                telemetry,
                interval_ms,
                window_visible,
                display_on,
                system_suspended,
                dgpu_force_refresh,
                dgpu_nvml_paused,
                stop_flag,
                start_min,
            )))
        }),
    );

    stop_after.store(true, Ordering::SeqCst);
    let _ = tel_handle.join();
    if let Err(ref err) = res {
        show_error_dialog(
            lenovo_control::i18n::tr(
                "LenovoControl — UI Initialization Error",
                "LenovoControl — Eroare inițializare interfață",
            ),
            &format!(
                "{}:\n\n{err}",
                lenovo_control::i18n::tr(
                    "Could not start the eframe/OpenGL interface",
                    "Nu s-a putut porni interfața grafică eframe/OpenGL",
                )
            ),
        );
    }
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrub_user_paths_handles_spaces_separators_and_utf8() {
        let s = r"panic at c:\users\Jane Doe\AppData\Roaming\LenovoControl\config.toml";
        assert_eq!(
            scrub_user_paths_with_profile(s, Some(r"C:\Users\Jane Doe"), Some("Jane Doe")),
            r"panic at C:\Users\<USER>\AppData\Roaming\LenovoControl\config.toml"
        );
        let s2 = "err in C:/Users/Jane Doe/file.rs and D:\\Users\\Bob\\x.rs — ăîșțâ";
        assert_eq!(
            scrub_user_paths_with_profile(s2, Some(r"C:\Users\Jane Doe"), Some("Jane Doe")),
            "err in C:/Users/<USER>/file.rs and D:\\Users\\<USER>\\x.rs — ăîșțâ"
        );
    }
}
