#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use crossbeam_channel::unbounded;
use parking_lot::RwLock;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE};
use windows::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, MessageBoxW, SetForegroundWindow, ShowWindow, MB_ICONERROR, MB_OK, SW_RESTORE,
};

use loq_control::config::AppConfig;
use loq_control::hardware::events::spawn_event_watchers;
use loq_control::hardware::telemetry::{spawn_telemetry_thread, TelemetryStore};
use loq_control::hardware::{build_probe_report, HardwareController};
use loq_control::tray::{generate_icon_rgba, uncloak_window_for_show};
use loq_control::ui::LoqApp;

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

fn acquire_single_instance() -> Option<SingleInstanceGuard> {
    let name: Vec<u16> = "Global\\LOQControl_SingleInstance_Mutex\0"
        .encode_utf16()
        .collect();
    unsafe {
        let handle = CreateMutexW(None, false, PCWSTR(name.as_ptr())).ok()?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let _ = CloseHandle(handle);
            // Try bringing existing window to foreground
            let title: Vec<u16> = "LOQControl — Lenovo LOQ 15APH8\0"
                .encode_utf16()
                .collect();
            if let Ok(hwnd) = FindWindowW(PCWSTR::null(), PCWSTR(title.as_ptr())) {
                uncloak_window_for_show(hwnd);
                let _ = ShowWindow(hwnd, windows::Win32::UI::WindowsAndMessaging::SW_SHOW);
                let _ = ShowWindow(hwnd, SW_RESTORE);
                let _ = SetForegroundWindow(hwnd);
            }
            return None;
        }
        Some(SingleInstanceGuard(handle))
    }
}

fn show_error_dialog(title: &str, msg: &str) {
    if let Ok(cfg_path) = AppConfig::config_path() {
        if let Some(dir) = cfg_path.parent() {
            let _ = std::fs::create_dir_all(dir);
            let _ = std::fs::write(dir.join("crash.log"), msg);
        }
    }
    let title_w: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    let msg_w: Vec<u16> = msg.encode_utf16().chain(std::iter::once(0)).collect();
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
    let args: Vec<String> = std::env::args().collect();
    let is_probe = args.iter().any(|a| a == "--probe");
    let start_minimized = args.iter().any(|a| a == "--minimized");

    if !is_probe {
        std::panic::set_hook(Box::new(|info| {
            show_error_dialog("LOQControl — Eroare neașteptată", &info.to_string());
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
                let _ = std::fs::write(path, &report);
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
            tracing::info!("LOQControl is already running; focusing existing instance.");
            return Ok(());
        }
    };

    let cfg = AppConfig::load_or_default();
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
    let dgpu_force_refresh = Arc::new(AtomicBool::new(false));
    let dgpu_nvml_paused = Arc::new(AtomicBool::new(false));
    let (evt_tx, evt_rx) = unbounded();

    let _tel_handle = spawn_telemetry_thread(
        Arc::clone(&telemetry),
        Arc::clone(&interval_ms),
        Arc::clone(&window_visible),
        Arc::clone(&dgpu_force_refresh),
        Arc::clone(&dgpu_nvml_paused),
        Arc::clone(&stop_flag),
    );
    let _evt_handles = spawn_event_watchers(evt_tx, Arc::clone(&stop_flag));

    let (rgba, w, h) = generate_icon_rgba(None);
    let icon = egui::IconData {
        rgba,
        width: w,
        height: h,
    };

    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("LOQControl — Lenovo LOQ 15APH8")
            .with_inner_size([1040.0, 680.0])
            .with_min_inner_size([860.0, 560.0])
            .with_visible(!start_min)
            .with_icon(icon),
        ..Default::default()
    };

    let stop_after = Arc::clone(&stop_flag);
    let res = eframe::run_native(
        "LOQControl — Lenovo LOQ 15APH8",
        native_options,
        Box::new(move |cc| {
            Ok(Box::new(LoqApp::new(
                cc,
                hw,
                telemetry,
                interval_ms,
                window_visible,
                dgpu_force_refresh,
                dgpu_nvml_paused,
                evt_rx,
                stop_flag,
                start_min,
            )))
        }),
    );

    stop_after.store(true, Ordering::Relaxed);
    if let Err(ref err) = res {
        show_error_dialog(
            "LOQControl — Eroare inițializare interfață",
            &format!("Nu s-a putut porni interfața grafică eframe/OpenGL:\n\n{err}"),
        );
    }
    res
}
