#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;

use parking_lot::RwLock;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, HANDLE,
};
use windows::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
use windows::Win32::System::LibraryLoader::SetDllDirectoryW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, MessageBoxW, SetForegroundWindow, ShowWindowAsync, MB_ICONERROR, MB_OK,
    SW_RESTORE, SW_SHOW,
};

use lenovo_control::config::{reject_reparse_point, AppConfig};
use lenovo_control::hardware::telemetry::{spawn_telemetry_thread, TelemetryStore};
use lenovo_control::hardware::{build_probe_report, HardwareController};
use lenovo_control::tray::{generate_icon_rgba, uncloak_window_for_show, MAIN_WINDOW_TITLE};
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
    let title: Vec<u16> = MAIN_WINDOW_TITLE
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        if let Ok(hwnd) = FindWindowW(PCWSTR::null(), PCWSTR(title.as_ptr())) {
            uncloak_window_for_show(hwnd);
            let _ = ShowWindowAsync(hwnd, SW_SHOW);
            let _ = ShowWindowAsync(hwnd, SW_RESTORE);
            let _ = SetForegroundWindow(hwnd);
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

/// Replaces Windows user profile paths (`C:\Users\<name>\` or `C:/Users/<name>/`) with
/// `C:\Users\<USER>\` so `crash.log` and error dialogs never leak the local username.
fn scrub_user_paths(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let rest = &text[i..];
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
            let ch = rest.chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

fn show_error_dialog(title: &str, msg: &str) {
    let scrubbed = scrub_user_paths(msg);
    if let Ok(cfg_path) = AppConfig::config_path() {
        if let Some(dir) = cfg_path.parent() {
            let crash_path = dir.join("crash.log");
            if reject_reparse_point(&crash_path).is_ok()
                && std::fs::create_dir_all(dir).is_ok()
                && reject_reparse_point(&crash_path).is_ok()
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

    let is_probe = args.iter().any(|a| a == "--probe");
    let start_minimized = args.iter().any(|a| a == "--minimized");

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

    if is_probe {
        // Attach to parent PowerShell/cmd console in release builds so --probe prints output
        unsafe {
            let _ = AttachConsole(ATTACH_PARENT_PROCESS);
        }
        let report = build_probe_report();
        if let Some(pos) = args.iter().position(|a| a == "--out") {
            if let Some(path) = args.get(pos + 1) {
                let out_path = Path::new(path);
                if reject_reparse_point(out_path).is_ok() {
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

    let _tel_handle = spawn_telemetry_thread(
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

    stop_after.store(true, Ordering::Relaxed);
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
