use std::mem::size_of;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossbeam_channel::{unbounded, Sender};
use egui::ViewportCommand;
use muda::{ContextMenu, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use parking_lot::RwLock;
use windows::core::{GUID, PCWSTR};
use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{CreateBitmap, DeleteObject, HBITMAP};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Power::{
    RegisterPowerSettingNotification, UnregisterPowerSettingNotification, HPOWERNOTIFY,
    POWERBROADCAST_SETTING,
};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, CreateIconIndirect, CreateWindowExW, DefWindowProcW, DestroyIcon,
    DestroyWindow, DispatchMessageW, FindWindowW, GetCursorPos, GetWindowLongPtrW, IsIconic,
    IsWindowVisible, PeekMessageW, PostMessageW, RegisterClassW, RegisterDeviceNotificationW,
    RegisterWindowMessageW, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos,
    ShowWindowAsync, TrackPopupMenu, TranslateMessage, UnregisterDeviceNotification, CW_USEDEFAULT,
    DBT_DEVICEARRIVAL, DBT_DEVICEREMOVECOMPLETE, DBT_DEVTYP_DEVICEINTERFACE,
    DEVICE_NOTIFY_WINDOW_HANDLE, DEV_BROADCAST_DEVICEINTERFACE_W, DEV_BROADCAST_HDR, GWL_EXSTYLE,
    GWL_USERDATA, HDEVNOTIFY, HICON, HMENU, ICONINFO, MSG, PBT_APMRESUMEAUTOMATIC,
    PBT_APMRESUMESUSPEND, PBT_APMSUSPEND, PBT_POWERSETTINGCHANGE, PM_REMOVE, SWP_ASYNCWINDOWPOS,
    SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SW_HIDE, SW_RESTORE,
    SW_SHOW, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RIGHTBUTTON, WM_DEVICECHANGE, WM_DISPLAYCHANGE,
    WM_LBUTTONUP, WM_NULL, WM_POWERBROADCAST, WM_RBUTTONUP, WNDCLASSW, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_OVERLAPPED,
};

use crate::hardware::dgpu::GUID_DISPLAY_DEVICE_ARRIVAL;
use crate::hardware::energy_drv::BatteryChargeMode;
use crate::hardware::gamezone::PowerMode;
use crate::i18n::{current_language, is_ro, tr};
use crate::hardware::telemetry::{TelemetrySnapshot, TelemetryStore};
use crate::hardware::{trigger_windows_shutdown, HardwareController};
use crate::ui::dashboard::preferred_low_refresh_rate;

pub const MAIN_WINDOW_TITLE: &str = "LenovoControl";
pub const COOL_SHUTDOWN_PRESET_MINS: [u64; 6] = [1, 2, 3, 5, 10, 15];

/// Full Windows 2000–11 `NOTIFYICONDATAW.szTip` capacity (127 UTF-16 code units + trailing NUL).
/// Using native `Shell_NotifyIconW` with `cbSize = size_of::<NOTIFYICONDATAW>()` on `NIM_ADD` and
/// `NIM_MODIFY` unlocks the full 127 characters (avoiding `tray-icon 0.19`'s zeroed-cbSize 64-char cap).
const TRAY_TOOLTIP_MAX_CHARS: usize = 127;
const WM_LENOVO_TRAY: u32 = 0x8000 + 42;
const TRAY_ICON_UID: u32 = 1;

#[derive(Debug, Clone, Copy)]
pub struct CoolShutdownState {
    pub deadline: Instant,
    pub total: Duration,
}

/// Standard Windows `GUID_CONSOLE_DISPLAY_STATE` (`{6FE69556-704A-47A0-8F24-C28D936FDA47}`):
/// `0` = displays off, `1` = displays on, `2` = displays dimmed.
const GUID_CONSOLE_DISPLAY_STATE: GUID = GUID::from_u128(0x6fe6_9556_704a_47a0_8f24_c28d_936f_da47);

/// Maps Windows `GUID_CONSOLE_DISPLAY_STATE` values to whether displays are visible to the user.
pub fn decode_console_display_state(state: u32) -> Option<bool> {
    match state {
        0 => Some(false),
        1 | 2 => Some(true),
        _ => None,
    }
}

#[derive(Debug, Clone)]
pub enum TrayUiNotification {
    RefreshHardware,
    DisplaySettingsChanged,
    DisplayPowerChanged { on: bool },
    SystemSuspendedChanged(bool),
    Toast { message: String, is_err: bool },
    VisibilityChanged(bool),
}

pub struct TraySpawnConfig {
    pub ctx: egui::Context,
    pub hw: Arc<HardwareController>,
    pub telemetry: Arc<RwLock<TelemetryStore>>,
    pub current_mode: Arc<RwLock<Option<PowerMode>>>,
    pub cool_shutdown_state: Arc<RwLock<Option<CoolShutdownState>>>,
    pub cool_shutdown_default_mins: Arc<AtomicU64>,
    pub supported_rates: Vec<u32>,
    pub window_visible: Arc<AtomicBool>,
    pub display_on: Arc<AtomicBool>,
    pub system_suspended: Arc<AtomicBool>,
    pub dgpu_force_refresh: Arc<AtomicBool>,
    pub stop_flag: Arc<AtomicBool>,
    pub ui_tx: Sender<TrayUiNotification>,
    pub ai_wake: Sender<()>,
}

/// Starts (or reschedules) Cool Shutdown: enables Fan Full Speed and, only if Full Speed
/// succeeds, arms the Windows shutdown timer for `minutes` (clamped to `1..=60`).
pub fn start_cool_shutdown(
    hw: &HardwareController,
    current_mode: &RwLock<Option<PowerMode>>,
    state_lock: &RwLock<Option<CoolShutdownState>>,
    minutes: u64,
) -> (String, bool) {
    let mins = minutes.clamp(1, 60);
    let total = Duration::from_secs(mins * 60);
    match hw.set_fan_full_speed(true) {
        Ok(true) => {
            *current_mode.write() = Some(PowerMode::Custom);
            *state_lock.write() = Some(CoolShutdownState {
                deadline: Instant::now() + total,
                total,
            });
            (
                if is_ro() {
                    format!(
                        "Cool Shutdown pornit: Full Speed activ, oprire Windows în {mins:02}:00."
                    )
                } else {
                    format!(
                        "Cool Shutdown started: Full Speed active, Windows shutdown in {mins:02}:00."
                    )
                },
                false,
            )
        }
        Ok(false) => (
            tr(
                "Cool Shutdown cancelled: BIOS did not confirm Full Speed (requires AC power and hardware support).",
                "Cool Shutdown anulat: BIOS nu a confirmat activarea Full Speed (necesită AC și suport hardware).",
            )
            .to_string(),
            true,
        ),
        Err(e) => (
            if is_ro() {
                format!("Cool Shutdown anulat: Full Speed indisponibil ({e}).")
            } else {
                format!("Cool Shutdown cancelled: Full Speed unavailable ({e}).")
            },
            true,
        ),
    }
}

/// Cancels an active Cool Shutdown countdown and turns Fan Full Speed back off.
pub fn cancel_cool_shutdown(
    hw: &HardwareController,
    state_lock: &RwLock<Option<CoolShutdownState>>,
) -> String {
    *state_lock.write() = None;
    let _ = hw.set_fan_full_speed(false);
    tr(
        "Cool Shutdown cancelled — fans returned to normal.",
        "Cool Shutdown anulat — ventilatoarele au revenit la normal.",
    )
    .into()
}

fn format_battery_badge(bat: &crate::hardware::telemetry::BatteryTelemetry) -> String {
    if bat.on_ac {
        match bat.power_watts {
            Some(w) if w >= 0.5 => format!("Bat {}% (+{:.0}W)", bat.percent, w),
            Some(w) if w <= -0.5 => format!("Bat {}% ({:.0}W)", bat.percent, w),
            _ => format!("Bat {}% (AC)", bat.percent),
        }
    } else {
        match bat.power_watts {
            Some(w) if w.abs() >= 0.5 => format!("Bat {}% ({:+.0}W)", bat.percent, w),
            _ => format!("Bat {}% (DC)", bat.percent),
        }
    }
}

/// Formats an aesthetic, cleanly structured 4-line Windows 11 tray tooltip guaranteed to fit inside
/// the full 127-character `NOTIFYICONDATAW.szTip` buffer (including Mode, Battery, CPU, active iGPU/dGPU,
/// RAM usage, SSD temp, and live Fan speeds).
pub fn format_tray_tooltip(
    mode: Option<PowerMode>,
    tel: &TelemetrySnapshot,
    cool_remaining: Option<Duration>,
) -> String {
    let bat_str = format_battery_badge(&tel.battery);

    // Show dGPU metrics when NVIDIA is awake, otherwise show live AMD iGPU metrics cleanly
    let gpu_str = if tel.dgpu.active {
        let t = tel.dgpu.temp_c.unwrap_or(tel.gpu_temp_c);
        match (t > 0, tel.dgpu.utilization_pct) {
            (true, Some(u)) => format!("dGPU {t}°C ({u}%)"),
            (true, None) => format!("dGPU {t}°C"),
            (false, Some(u)) => format!("dGPU {u}%"),
            (false, None) => "dGPU Idle".to_string(),
        }
    } else {
        let t = tel.igpu.temp_c.unwrap_or(tel.gpu_temp_c);
        match (t > 0, tel.igpu.utilization_pct) {
            (true, Some(u)) => format!("iGPU {t}°C ({u:.0}%)"),
            (true, None) => format!("iGPU {t}°C"),
            (false, Some(u)) => format!("iGPU {u:.0}%"),
            (false, None) => tr("iGPU Active", "iGPU Activ").to_string(),
        }
    };

    let ram_str = if tel.ram_total_gb > 0.0 {
        let pct = ((tel.ram_used_gb / tel.ram_total_gb) * 100.0).clamp(0.0, 100.0);
        format!(
            "RAM {:.1}/{:.1} GB ({:.0}%)",
            tel.ram_used_gb, tel.ram_total_gb, pct
        )
    } else {
        "RAM —".to_string()
    };

    let disk_str = match tel.disk.temp_c {
        Some(t) => format!("SSD {t}°C"),
        None => format!("Disk {:.0}%", tel.disk.utilization_pct),
    };

    let fans_lbl = tr("Fans", "Vent.");
    let body = format!(
        "CPU {}°C ({:.0}%) · {gpu_str}\n{ram_str} · {disk_str}\n{fans_lbl} {}/{} RPM",
        tel.cpu_temp_c, tel.cpu_usage_pct, tel.fan1_rpm, tel.fan2_rpm
    );
    let header = if let Some(rem) = cool_remaining {
        let secs = rem.as_secs();
        format!("COOL SHUTDOWN {:02}:{:02} · {bat_str}", secs / 60, secs % 60)
    } else {
        let mode_lbl = match mode {
            Some(PowerMode::Quiet) => "Quiet",
            Some(PowerMode::Balanced) => "Balanced",
            Some(PowerMode::Performance) => "Performance",
            Some(PowerMode::Custom) => "Custom",
            None => "Auto",
        };
        let candidates = [
            format!("LenovoControl · {mode_lbl} · {bat_str}"),
            format!("Lenovo · {mode_lbl} · {bat_str}"),
            format!("Lenovo·{mode_lbl}·{bat_str}"),
        ];
        candidates
            .iter()
            .find(|h| h.encode_utf16().count() + 1 + body.encode_utf16().count() <= TRAY_TOOLTIP_MAX_CHARS)
            .cloned()
            .unwrap_or_else(|| candidates[2].clone())
    };

    clamp_tooltip(&format!("{header}\n{body}"))
}

fn clamp_tooltip(s: &str) -> String {
    if s.encode_utf16().count() <= TRAY_TOOLTIP_MAX_CHARS {
        s.to_string()
    } else {
        let mut out = String::new();
        let mut units = 0usize;
        for ch in s.chars() {
            let n = ch.len_utf16();
            if units + n > TRAY_TOOLTIP_MAX_CHARS {
                break;
            }
            out.push(ch);
            units += n;
        }
        out
    }
}

#[derive(Debug, Clone, Copy)]
enum NativeTrayEvent {
    LeftClick,
    RightClick,
    TaskbarRecreated,
    DisplayDeviceChanged,
    DisplaySettingsChanged,
    DisplayPowerChanged { on: bool },
    SystemSuspending,
    SystemResumed,
}

struct TrayWndState {
    tx: Sender<NativeTrayEvent>,
    taskbar_created_msg: u32,
}

unsafe extern "system" fn native_tray_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWL_USERDATA) as *const TrayWndState;
    if !ptr.is_null() {
        let st = &*ptr;
        if msg == WM_LENOVO_TRAY {
            let mouse_msg = (lparam.0 as u32) & 0xFFFF;
            if mouse_msg == WM_LBUTTONUP {
                let _ = st.tx.send(NativeTrayEvent::LeftClick);
                return LRESULT(0);
            } else if mouse_msg == WM_RBUTTONUP {
                let _ = st.tx.send(NativeTrayEvent::RightClick);
                return LRESULT(0);
            }
        } else if msg == WM_DEVICECHANGE && lparam.0 != 0 {
            let ev = wparam.0 as u32;
            if ev == DBT_DEVICEARRIVAL || ev == DBT_DEVICEREMOVECOMPLETE {
                let hdr = &*(lparam.0 as *const DEV_BROADCAST_HDR);
                if hdr.dbch_devicetype == DBT_DEVTYP_DEVICEINTERFACE {
                    let iface = &*(lparam.0 as *const DEV_BROADCAST_DEVICEINTERFACE_W);
                    if iface.dbcc_classguid == GUID_DISPLAY_DEVICE_ARRIVAL {
                        let _ = st.tx.send(NativeTrayEvent::DisplayDeviceChanged);
                    }
                }
            }
        } else if msg == WM_DISPLAYCHANGE {
            let _ = st.tx.send(NativeTrayEvent::DisplaySettingsChanged);
        } else if msg == WM_POWERBROADCAST {
            let ev = wparam.0 as u32;
            if ev == PBT_APMSUSPEND {
                let _ = st.tx.send(NativeTrayEvent::SystemSuspending);
            } else if ev == PBT_APMRESUMEAUTOMATIC || ev == PBT_APMRESUMESUSPEND {
                let _ = st.tx.send(NativeTrayEvent::SystemResumed);
            } else if ev == PBT_POWERSETTINGCHANGE && lparam.0 != 0 {
                let setting = &*(lparam.0 as *const POWERBROADCAST_SETTING);
                if setting.PowerSetting == GUID_CONSOLE_DISPLAY_STATE && setting.DataLength >= 4 {
                    let data_ptr = setting.Data.as_ptr();
                    let raw = u32::from_le_bytes([
                        *data_ptr,
                        *data_ptr.add(1),
                        *data_ptr.add(2),
                        *data_ptr.add(3),
                    ]);
                    if let Some(on) = decode_console_display_state(raw) {
                        let _ = st.tx.send(NativeTrayEvent::DisplayPowerChanged { on });
                    }
                }
            }
        } else if st.taskbar_created_msg != 0 && msg == st.taskbar_created_msg {
            let _ = st.tx.send(NativeTrayEvent::TaskbarRecreated);
            return LRESULT(0);
        }
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

/// Pure-Win32 System Tray wrapper that always supplies full `NOTIFYICONDATAW.cbSize`, unlocking
/// the entire 127-character Windows 11 tooltip, strict left-click vs right-click separation,
/// and Win32 `GUID_DISPLAY_DEVICE_ARRIVAL` / `GUID_CONSOLE_DISPLAY_STATE` / suspend-resume listeners.
struct NativeTrayIcon {
    hwnd: HWND,
    hicon: HICON,
    dev_notify: HDEVNOTIFY,
    display_power_notify: Option<HPOWERNOTIFY>,
    state_ptr: *mut TrayWndState,
    registered: bool,
}

impl NativeTrayIcon {
    fn create(
        mode: Option<PowerMode>,
        initial_tooltip: &str,
        tx: Sender<NativeTrayEvent>,
    ) -> Option<Self> {
        unsafe {
            let hinstance = GetModuleHandleW(PCWSTR::null()).ok()?;
            let class_name: Vec<u16> = "LenovoControl_NativeTrayWnd\0".encode_utf16().collect();
            let tb_msg_name: Vec<u16> = "TaskbarCreated\0".encode_utf16().collect();
            let taskbar_created_msg = RegisterWindowMessageW(PCWSTR(tb_msg_name.as_ptr()));

            let wc = WNDCLASSW {
                lpfnWndProc: Some(native_tray_wnd_proc),
                hInstance: hinstance.into(),
                lpszClassName: PCWSTR(class_name.as_ptr()),
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);

            let hwnd = CreateWindowExW(
                WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                PCWSTR(class_name.as_ptr()),
                PCWSTR::null(),
                WS_OVERLAPPED,
                CW_USEDEFAULT,
                0,
                CW_USEDEFAULT,
                0,
                None,
                None,
                hinstance,
                None,
            )
            .ok()?;

            let state_ptr = Box::into_raw(Box::new(TrayWndState {
                tx,
                taskbar_created_msg,
            }));
            let _ = SetWindowLongPtrW(hwnd, GWL_USERDATA, state_ptr as isize);

            // Register for GUID_DISPLAY_DEVICE_ARRIVAL (matches LLT NativeWindowsMessageListener)
            let filter = DEV_BROADCAST_DEVICEINTERFACE_W {
                dbcc_size: size_of::<DEV_BROADCAST_DEVICEINTERFACE_W>() as u32,
                dbcc_devicetype: DBT_DEVTYP_DEVICEINTERFACE.0,
                dbcc_reserved: 0,
                dbcc_classguid: GUID_DISPLAY_DEVICE_ARRIVAL,
                dbcc_name: [0],
            };
            let dev_notify = RegisterDeviceNotificationW(
                windows::Win32::Foundation::HANDLE(hwnd.0),
                &filter as *const _ as *const _,
                DEVICE_NOTIFY_WINDOW_HANDLE,
            )
            .unwrap_or_default();

            let display_power_notify = RegisterPowerSettingNotification(
                HANDLE(hwnd.0),
                &GUID_CONSOLE_DISPLAY_STATE,
                DEVICE_NOTIFY_WINDOW_HANDLE,
            )
            .ok();

            let Some(hicon) = create_mode_hicon(mode) else {
                if let Some(pnotify) = display_power_notify {
                    let _ = UnregisterPowerSettingNotification(pnotify);
                }
                if !dev_notify.is_invalid() {
                    let _ = UnregisterDeviceNotification(dev_notify);
                }
                let _ = SetWindowLongPtrW(hwnd, GWL_USERDATA, 0);
                let _ = DestroyWindow(hwnd);
                drop(Box::from_raw(state_ptr));
                return None;
            };
            let mut tray = Self {
                hwnd,
                hicon,
                dev_notify,
                display_power_notify,
                state_ptr,
                registered: false,
            };
            // Keep the hidden message window alive even if Explorer's taskbar is not ready yet
            // during early Windows logon; retry via TaskbarCreated and the 2s loop timer.
            tray.registered = tray.register_icon(initial_tooltip);
            Some(tray)
        }
    }

    fn build_nid(&self, flags: windows::Win32::UI::Shell::NOTIFY_ICON_DATA_FLAGS) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: TRAY_ICON_UID,
            uFlags: flags,
            uCallbackMessage: WM_LENOVO_TRAY,
            hIcon: self.hicon,
            ..Default::default()
        }
    }

    fn fill_tip(nid: &mut NOTIFYICONDATAW, tooltip: &str) {
        nid.szTip.fill(0);
        for (dst, unit) in nid
            .szTip
            .iter_mut()
            .take(TRAY_TOOLTIP_MAX_CHARS)
            .zip(tooltip.encode_utf16())
        {
            *dst = unit;
        }
    }

    fn register_icon(&mut self, tooltip: &str) -> bool {
        let mut nid = self.build_nid(NIF_MESSAGE | NIF_ICON | NIF_TIP);
        Self::fill_tip(&mut nid, tooltip);
        let ok = unsafe { Shell_NotifyIconW(NIM_ADD, &nid).as_bool() };
        self.registered = ok;
        ok
    }

    fn set_tooltip(&self, tooltip: &str) {
        if !self.registered {
            return;
        }
        let mut nid = self.build_nid(NIF_TIP);
        Self::fill_tip(&mut nid, tooltip);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }

    fn set_mode_icon(&mut self, mode: Option<PowerMode>) {
        if let Some(new_icon) = create_mode_hicon(mode) {
            let old = self.hicon;
            self.hicon = new_icon;
            if self.registered {
                let nid = self.build_nid(NIF_ICON);
                unsafe {
                    let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
                }
            }
            unsafe {
                if !old.is_invalid() {
                    let _ = DestroyIcon(old);
                }
            }
        }
    }
}

impl Drop for NativeTrayIcon {
    fn drop(&mut self) {
        unsafe {
            if self.registered {
                let nid = self.build_nid(NIF_ICON);
                let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            }
            if let Some(pnotify) = self.display_power_notify.take() {
                let _ = UnregisterPowerSettingNotification(pnotify);
            }
            if !self.dev_notify.is_invalid() {
                let _ = UnregisterDeviceNotification(self.dev_notify);
            }
            let _ = SetWindowLongPtrW(self.hwnd, GWL_USERDATA, 0);
            let _ = DestroyWindow(self.hwnd);
            if !self.hicon.is_invalid() {
                let _ = DestroyIcon(self.hicon);
            }
            if !self.state_ptr.is_null() {
                drop(Box::from_raw(self.state_ptr));
                self.state_ptr = std::ptr::null_mut();
            }
        }
    }
}

/// Converts our 32x32 RGBA Power Mode ring directly into a native Win32 `HICON` with full alpha.
fn create_mode_hicon(mode: Option<PowerMode>) -> Option<HICON> {
    let (rgba, w, h) = generate_icon_rgba(mode);
    let mut bgra = Vec::with_capacity(rgba.len());
    for px in rgba.as_chunks::<4>().0 {
        bgra.push(px[2]); // B
        bgra.push(px[1]); // G
        bgra.push(px[0]); // R
        bgra.push(px[3]); // A
    }
    let mask_bytes = vec![0u8; ((w * h) / 8) as usize];

    unsafe {
        let color_bmp: HBITMAP =
            CreateBitmap(w as i32, h as i32, 1, 32, Some(bgra.as_ptr() as *const _));
        if color_bmp.is_invalid() {
            return None;
        }
        let mask_bmp: HBITMAP = CreateBitmap(
            w as i32,
            h as i32,
            1,
            1,
            Some(mask_bytes.as_ptr() as *const _),
        );
        if mask_bmp.is_invalid() {
            let _ = DeleteObject(color_bmp);
            return None;
        }
        let info = ICONINFO {
            fIcon: true.into(),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask_bmp,
            hbmColor: color_bmp,
        };
        let hicon = CreateIconIndirect(&info).ok();
        let _ = DeleteObject(color_bmp);
        let _ = DeleteObject(mask_bmp);
        hicon
    }
}

/// Spawns a dedicated Win32 message-pump thread that owns the native `Shell_NotifyIconW` icon
/// and `muda` context menu. Supports full 127-char tooltips, instant Quit even while hidden,
/// Cool Shutdown monitoring, and strict left-click (show/hide) vs right-click (menu) separation.
pub fn spawn_tray_thread(cfg: TraySpawnConfig) -> std::thread::JoinHandle<()> {
    std::thread::Builder::new()
        .name("lenovo-tray".into())
        .spawn(move || {
            let max_hz = cfg.supported_rates.last().copied().unwrap_or(144);
            let low_hz = preferred_low_refresh_rate(&cfg.supported_rates);

            let menu = Menu::new();
            let item_show = MenuItem::new(tr("Open LenovoControl", "Deschide LenovoControl"), true, None);
            let item_quiet = MenuItem::new(
                tr("Power Mode: Quiet (Blue)", "Power Mode: Quiet (Albastru)"),
                true,
                None,
            );
            let item_balanced = MenuItem::new(
                tr("Power Mode: Balanced (White)", "Power Mode: Balanced (Alb)"),
                true,
                None,
            );
            let item_perf = MenuItem::new(
                tr(
                    "Power Mode: Performance (Red, AC)",
                    "Power Mode: Performance (Roșu, AC)",
                ),
                true,
                None,
            );
            let item_custom = MenuItem::new(
                tr(
                    "Power Mode: Custom (Purple, AC)",
                    "Power Mode: Custom (Violet, AC)",
                ),
                true,
                None,
            );
            let item_full_speed = MenuItem::new(
                tr("Toggle Fan Full Speed (AC)", "Comută Fan Full Speed (AC)"),
                true,
                None,
            );
            let item_conservation = MenuItem::new(
                tr("Toggle Battery Conservation", "Comută Battery Conservation"),
                true,
                None,
            );
            let item_hz_low = MenuItem::new(format!("Refresh Rate: {low_hz} Hz"), true, None);
            let item_hz_max = MenuItem::new(format!("Refresh Rate: {max_hz} Hz"), true, None);
            let init_cool_mins = cfg
                .cool_shutdown_default_mins
                .load(Ordering::Relaxed)
                .clamp(1, 60);
            let item_cool_shutdown = MenuItem::new(
                if is_ro() {
                    format!("Cool Shutdown (Full Speed + Oprire {init_cool_mins} min)")
                } else {
                    format!("Cool Shutdown (Full Speed + Shutdown {init_cool_mins} min)")
                },
                true,
                None,
            );
            let item_quit = MenuItem::new(tr("Quit LenovoControl", "Ieșire LenovoControl"), true, None);

            let ids = TrayMenuIds {
                show: item_show.id().clone(),
                quiet: item_quiet.id().clone(),
                balanced: item_balanced.id().clone(),
                perf: item_perf.id().clone(),
                custom: item_custom.id().clone(),
                full_speed: item_full_speed.id().clone(),
                conservation: item_conservation.id().clone(),
                hz_low: item_hz_low.id().clone(),
                hz_max: item_hz_max.id().clone(),
                cool_shutdown: item_cool_shutdown.id().clone(),
                quit: item_quit.id().clone(),
            };

            let has_dual_refresh = cfg.supported_rates.len() >= 2 && low_hz != max_hz;
            let sep_1 = PredefinedMenuItem::separator();
            let sep_2 = PredefinedMenuItem::separator();
            let sep_hz = PredefinedMenuItem::separator();
            let sep_cool = PredefinedMenuItem::separator();
            let sep_quit = PredefinedMenuItem::separator();
            let mut menu_items: Vec<&dyn muda::IsMenuItem> = vec![
                &item_show,
                &sep_1,
                &item_quiet,
                &item_balanced,
                &item_perf,
                &item_custom,
                &sep_2,
                &item_full_speed,
                &item_conservation,
            ];
            if has_dual_refresh {
                menu_items.push(&sep_hz);
                menu_items.push(&item_hz_low);
                menu_items.push(&item_hz_max);
            }
            menu_items.push(&sep_cool);
            menu_items.push(&item_cool_shutdown);
            menu_items.push(&sep_quit);
            menu_items.push(&item_quit);

            if menu.append_items(&menu_items).is_err() {
                tracing::warn!("Failed to build tray context menu");
                return;
            }

            let initial_mode = *cfg.current_mode.read();
            let (tray_evt_tx, tray_evt_rx) = unbounded();
            let Some(mut tray) = NativeTrayIcon::create(initial_mode, "LenovoControl", tray_evt_tx)
            else {
                tracing::warn!("Native Win32 tray init failed");
                return;
            };

            unsafe {
                menu.attach_menu_subclass_for_hwnd(tray.hwnd.0 as isize);
            }

            let mut last_mode = initial_mode;
            let mut last_tooltip = String::from("LenovoControl");
            let mut last_tooltip_refresh = Instant::now() - Duration::from_secs(10);
            let mut last_register_retry = Instant::now();
            let mut last_toggle_click = Instant::now() - Duration::from_secs(5);
            let mut full_speed_cached = false;
            let mut conservation_cached = false;
            let mut cool_label_active = false;
            let mut last_cool_mins = init_cool_mins;
            let mut last_lang = current_language();

            while !cfg.stop_flag.load(Ordering::Relaxed) {
                unsafe {
                    let mut msg = MSG::default();
                    while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }

                // Retry registering the tray icon if Explorer started after LenovoControl at Windows logon
                if !tray.registered && last_register_retry.elapsed() >= Duration::from_secs(2) {
                    last_register_retry = Instant::now();
                    if tray.register_icon(&last_tooltip) {
                        tracing::info!("Registered native tray icon after delayed Explorer startup");
                    }
                }

                // Monitor Cool Shutdown countdown even while the main window is hidden
                let cool_remaining = {
                    let state = *cfg.cool_shutdown_state.read();
                    match state {
                        Some(st) => {
                            let now = Instant::now();
                            if now >= st.deadline {
                                *cfg.cool_shutdown_state.write() = None;
                                trigger_windows_shutdown();
                                None
                            } else {
                                Some(st.deadline.saturating_duration_since(now))
                            }
                        }
                        None => None,
                    }
                };

                let cur_lang = current_language();
                let lang_changed = cur_lang != last_lang;
                if lang_changed {
                    last_lang = cur_lang;
                    item_show.set_text(tr("Open LenovoControl", "Deschide LenovoControl"));
                    item_quiet.set_text(tr(
                        "Power Mode: Quiet (Blue)",
                        "Power Mode: Quiet (Albastru)",
                    ));
                    item_balanced.set_text(tr(
                        "Power Mode: Balanced (White)",
                        "Power Mode: Balanced (Alb)",
                    ));
                    item_perf.set_text(tr(
                        "Power Mode: Performance (Red, AC)",
                        "Power Mode: Performance (Roșu, AC)",
                    ));
                    item_custom.set_text(tr(
                        "Power Mode: Custom (Purple, AC)",
                        "Power Mode: Custom (Violet, AC)",
                    ));
                    item_full_speed.set_text(tr(
                        "Toggle Fan Full Speed (AC)",
                        "Comută Fan Full Speed (AC)",
                    ));
                    item_conservation.set_text(tr(
                        "Toggle Battery Conservation",
                        "Comută Battery Conservation",
                    ));
                    item_quit.set_text(tr("Quit LenovoControl", "Ieșire LenovoControl"));
                }

                let is_cool_active = cool_remaining.is_some();
                let current_cool_mins = cfg
                    .cool_shutdown_default_mins
                    .load(Ordering::Relaxed)
                    .clamp(1, 60);
                if lang_changed
                    || is_cool_active != cool_label_active
                    || current_cool_mins != last_cool_mins
                {
                    cool_label_active = is_cool_active;
                    last_cool_mins = current_cool_mins;
                    item_cool_shutdown.set_text(if is_cool_active {
                        tr("Cancel Cool Shutdown", "Anulează Cool Shutdown").to_string()
                    } else if is_ro() {
                        format!("Cool Shutdown (Full Speed + Oprire {current_cool_mins} min)")
                    } else {
                        format!("Cool Shutdown (Full Speed + Shutdown {current_cool_mins} min)")
                    });
                }

                // Handle tray mouse clicks, explorer restarts, and display/resume dGPU handshakes
                let mut left_clicked = false;
                let mut right_clicked = false;
                let mut display_changed = false;
                let mut display_settings_changed = false;
                let mut display_power_changed: Option<bool> = None;
                let mut system_suspending = false;
                let mut system_resumed = false;
                while let Ok(evt) = tray_evt_rx.try_recv() {
                    match evt {
                        NativeTrayEvent::LeftClick => left_clicked = true,
                        NativeTrayEvent::RightClick => right_clicked = true,
                        NativeTrayEvent::TaskbarRecreated => {
                            let _ = tray.register_icon(&last_tooltip);
                        }
                        NativeTrayEvent::DisplayDeviceChanged => display_changed = true,
                        NativeTrayEvent::DisplaySettingsChanged => display_settings_changed = true,
                        NativeTrayEvent::DisplayPowerChanged { on } => {
                            display_power_changed = Some(on);
                        }
                        NativeTrayEvent::SystemSuspending => system_suspending = true,
                        NativeTrayEvent::SystemResumed => system_resumed = true,
                    }
                }
                if let Some(on) = display_power_changed {
                    let prev_on = cfg.display_on.swap(on, Ordering::SeqCst);
                    if on {
                        cfg.system_suspended.store(false, Ordering::SeqCst);
                        let _ = cfg.ai_wake.try_send(());
                    }
                    if prev_on != on {
                        tracing::info!(
                            "Display power state -> {}",
                            if on { "ON" } else { "OFF" }
                        );
                    }
                    let _ = cfg
                        .ui_tx
                        .send(TrayUiNotification::DisplayPowerChanged { on });
                    if on {
                        cfg.ctx.request_repaint();
                    }
                }
                if system_suspending && !system_resumed {
                    cfg.system_suspended.store(true, Ordering::SeqCst);
                    tracing::info!("System suspending -> pausing UI & telemetry polling");
                    let _ = cfg
                        .ui_tx
                        .send(TrayUiNotification::SystemSuspendedChanged(true));
                }
                if display_settings_changed {
                    let _ = cfg.ui_tx.send(TrayUiNotification::DisplaySettingsChanged);
                    if cfg.display_on.load(Ordering::Relaxed)
                        && !cfg.system_suspended.load(Ordering::Relaxed)
                    {
                        cfg.ctx.request_repaint();
                    }
                }
                if display_changed {
                    let hw = Arc::clone(&cfg.hw);
                    let force_ref = Arc::clone(&cfg.dgpu_force_refresh);
                    let ui_tx = cfg.ui_tx.clone();
                    let ctx = cfg.ctx.clone();
                    let _ = std::thread::Builder::new()
                        .name("lenovo-dgpu-arrival".into())
                        .spawn(move || {
                            if let Ok(avail) = hw.notify_dgpu_status() {
                                tracing::info!("DisplayDeviceArrival -> NotifyDGPUStatus({avail})");
                            }
                            force_ref.store(true, Ordering::Release);
                            let _ = ui_tx.send(TrayUiNotification::RefreshHardware);
                            ctx.request_repaint();
                        });
                }
                if system_resumed {
                    cfg.system_suspended.store(false, Ordering::SeqCst);
                    let _ = cfg.ai_wake.try_send(());
                    let _ = cfg
                        .ui_tx
                        .send(TrayUiNotification::SystemSuspendedChanged(false));
                    let hw = Arc::clone(&cfg.hw);
                    let force_ref = Arc::clone(&cfg.dgpu_force_refresh);
                    let stop = Arc::clone(&cfg.stop_flag);
                    let ui_tx = cfg.ui_tx.clone();
                    let ctx = cfg.ctx.clone();
                    let _ = std::thread::Builder::new()
                        .name("lenovo-dgpu-resume".into())
                        .spawn(move || {
                            for _ in 0..25 {
                                if stop.load(Ordering::Relaxed) {
                                    return;
                                }
                                std::thread::sleep(Duration::from_millis(200));
                            }
                            if let Ok(avail) = hw.notify_dgpu_status() {
                                tracing::info!("SystemResume -> NotifyDGPUStatus({avail})");
                            }
                            force_ref.store(true, Ordering::Release);
                            let _ = ui_tx.send(TrayUiNotification::RefreshHardware);
                            ctx.request_repaint();
                        });
                }
                if left_clicked && last_toggle_click.elapsed() >= Duration::from_millis(250) {
                    last_toggle_click = Instant::now();
                    toggle_main_window(&cfg);
                }
                if right_clicked {
                    unsafe {
                        let mut pt = POINT::default();
                        let _ = GetCursorPos(&mut pt);
                        let _ = SetForegroundWindow(tray.hwnd);
                        let _ = TrackPopupMenu(
                            HMENU(menu.hpopupmenu() as *mut _),
                            TPM_BOTTOMALIGN | TPM_LEFTALIGN | TPM_RIGHTBUTTON,
                            pt.x,
                            pt.y,
                            0,
                            tray.hwnd,
                            None,
                        );
                        let _ = PostMessageW(tray.hwnd, WM_NULL, WPARAM(0), LPARAM(0));
                    }
                }

                // Handle tray menu selections immediately (works even while window is hidden!)
                while let Ok(evt) = MenuEvent::receiver().try_recv() {
                    let id = evt.id;
                    if id == ids.quit {
                        cfg.stop_flag.store(true, Ordering::Relaxed);
                        let _ = cfg.ai_wake.try_send(());
                        unsafe {
                            menu.detach_menu_subclass_from_hwnd(tray.hwnd.0 as isize);
                        }
                        drop(tray);
                        cfg.ctx.send_viewport_cmd(ViewportCommand::Close);
                        cfg.ctx.request_repaint();
                        std::thread::sleep(Duration::from_millis(150));
                        std::process::exit(0);
                    } else if id == ids.show {
                        last_toggle_click = Instant::now();
                        show_main_window(&cfg);
                    } else if id == ids.quiet {
                        apply_tray_power_mode(&cfg, PowerMode::Quiet);
                    } else if id == ids.balanced {
                        apply_tray_power_mode(&cfg, PowerMode::Balanced);
                    } else if id == ids.perf {
                        apply_tray_power_mode(&cfg, PowerMode::Performance);
                    } else if id == ids.custom {
                        apply_tray_power_mode(&cfg, PowerMode::Custom);
                    } else if id == ids.full_speed {
                        let live_full = cfg.hw.get_fan_full_speed().unwrap_or(full_speed_cached);
                        let next = !live_full;
                        match cfg.hw.set_fan_full_speed(next) {
                            Ok(actual) => {
                                full_speed_cached = actual;
                                if actual {
                                    *cfg.current_mode.write() = Some(PowerMode::Custom);
                                }
                                notify_ui(
                                    &cfg,
                                    if actual {
                                        tr("Full Speed enabled", "Full Speed pornit")
                                    } else {
                                        tr("Full Speed disabled", "Full Speed oprit")
                                    },
                                    false,
                                );
                            }
                            Err(e) => notify_ui(&cfg, &format!("Full Speed: {e}"), true),
                        }
                    } else if id == ids.conservation {
                        let live_cons = cfg
                            .hw
                            .read_energy_state()
                            .ok()
                            .and_then(|s| s.battery_mode)
                            .map(|m| m == BatteryChargeMode::Conservation)
                            .unwrap_or(conservation_cached);
                        let next_on = !live_cons;
                        let target = if next_on {
                            BatteryChargeMode::Conservation
                        } else {
                            BatteryChargeMode::Normal
                        };
                        match cfg.hw.set_battery_charge_mode(target) {
                            Ok(()) => {
                                conservation_cached = next_on;
                                notify_ui(
                                    &cfg,
                                    &format!(
                                        "{} → {}",
                                        tr("Battery", "Baterie"),
                                        target.label()
                                    ),
                                    false,
                                );
                            }
                            Err(e) => notify_ui(
                                &cfg,
                                &format!("{}: {e}", tr("Battery", "Baterie")),
                                true,
                            ),
                        }
                    } else if id == ids.hz_low {
                        match cfg.hw.set_refresh_rate(low_hz) {
                            Ok(()) => {
                                notify_ui(&cfg, &format!("Refresh Rate → {low_hz} Hz"), false)
                            }
                            Err(e) => notify_ui(&cfg, &format!("Refresh Rate: {e}"), true),
                        }
                    } else if id == ids.hz_max {
                        match cfg.hw.set_refresh_rate(max_hz) {
                            Ok(()) => {
                                notify_ui(&cfg, &format!("Refresh Rate → {max_hz} Hz"), false)
                            }
                            Err(e) => notify_ui(&cfg, &format!("Refresh Rate: {e}"), true),
                        }
                    } else if id == ids.cool_shutdown {
                        if cfg.cool_shutdown_state.read().is_some() {
                            let msg = cancel_cool_shutdown(&cfg.hw, &cfg.cool_shutdown_state);
                            full_speed_cached = false;
                            notify_ui(&cfg, &msg, false);
                        } else {
                            let mins = cfg
                                .cool_shutdown_default_mins
                                .load(Ordering::Relaxed)
                                .clamp(1, 60);
                            let (msg, is_err) = start_cool_shutdown(
                                &cfg.hw,
                                &cfg.current_mode,
                                &cfg.cool_shutdown_state,
                                mins,
                            );
                            full_speed_cached = !is_err;
                            notify_ui(&cfg, &msg, is_err);
                        }
                    }
                }

                // Refresh live 127-char hover tooltip & mode-colored icon only while displays are on
                // and system is awake (skip unnecessary Shell_NotifyIconW calls during display-off/sleep).
                let can_update_tray = cfg.display_on.load(Ordering::Relaxed)
                    && !cfg.system_suspended.load(Ordering::Relaxed);
                let refresh_period = if is_cool_active {
                    Duration::from_millis(900)
                } else {
                    Duration::from_millis(1500)
                };
                if can_update_tray && last_tooltip_refresh.elapsed() >= refresh_period {
                    last_tooltip_refresh = Instant::now();
                    let mode = *cfg.current_mode.read();
                    let tel = cfg.telemetry.read().latest.clone();
                    let tooltip = format_tray_tooltip(mode, &tel, cool_remaining);
                    if tooltip != last_tooltip {
                        tray.set_tooltip(&tooltip);
                        last_tooltip = tooltip;
                    }

                    if mode != last_mode {
                        tray.set_mode_icon(mode);
                        last_mode = mode;
                    }
                }

                std::thread::sleep(Duration::from_millis(if can_update_tray { 35 } else { 100 }));
            }

            unsafe {
                menu.detach_menu_subclass_from_hwnd(tray.hwnd.0 as isize);
            }
        })
        .expect("spawn tray thread")
}

struct TrayMenuIds {
    show: MenuId,
    quiet: MenuId,
    balanced: MenuId,
    perf: MenuId,
    custom: MenuId,
    full_speed: MenuId,
    conservation: MenuId,
    hz_low: MenuId,
    hz_max: MenuId,
    cool_shutdown: MenuId,
    quit: MenuId,
}

pub fn find_main_window_hwnd() -> Option<HWND> {
    let title_w: Vec<u16> = MAIN_WINDOW_TITLE
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe { FindWindowW(PCWSTR::null(), PCWSTR(title_w.as_ptr())).ok() }
}

/// Returns `true` when the real Win32 window is currently visible and not minimized to the taskbar.
pub fn is_window_shown_on_os(hwnd: HWND) -> bool {
    unsafe { IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool() }
}

/// Returns `true` when the window is currently minimized to the taskbar.
pub fn is_window_iconic(hwnd: HWND) -> bool {
    unsafe { IsIconic(hwnd).as_bool() }
}

/// Temporarily marks the window as `WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE` during `--minimized`
/// startup so `eframe 0.31`'s unconditional Frame-1 `post_rendering()` `window.set_visible(true)`
/// never steals focus or blinks in the taskbar before `ViewportCommand::Visible(false)` hides it
/// in the exact same frame (avoiding `WS_EX_LAYERED` which can interfere with OpenGL/WGL).
pub fn cloak_window_for_hidden_startup(hwnd: HWND) {
    unsafe {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let cloak_bits = (WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0) as isize;
        let _ = SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex | cloak_bits);
    }
}

/// Restores normal window style and taskbar button before showing a window that was
/// cloaked during `--minimized` startup.
pub fn uncloak_window_for_show(hwnd: HWND) {
    unsafe {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let cloak_bits = (WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0) as isize;
        if (ex & cloak_bits) != 0 {
            let _ = SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex & !cloak_bits);
            let _ = SetWindowPos(
                hwnd,
                None,
                0,
                0,
                0,
                0,
                SWP_NOMOVE
                    | SWP_NOSIZE
                    | SWP_NOZORDER
                    | SWP_NOACTIVATE
                    | SWP_FRAMECHANGED
                    | SWP_ASYNCWINDOWPOS,
            );
        }
    }
}

/// Explicitly shows, restores, and focuses the LenovoControl window.
/// Uses `ShowWindowAsync` (never cross-thread blocking `ShowWindow` and never queues stale
/// `ViewportCommand::Visible` into egui while hidden, which previously caused white flicker + re-hide).
fn show_main_window(cfg: &TraySpawnConfig) {
    cfg.window_visible.store(true, Ordering::SeqCst);
    let _ = cfg.ui_tx.send(TrayUiNotification::VisibilityChanged(true));

    if let Some(hwnd) = find_main_window_hwnd() {
        uncloak_window_for_show(hwnd);
        unsafe {
            let _ = ShowWindowAsync(hwnd, SW_SHOW);
            if IsIconic(hwnd).as_bool() {
                let _ = ShowWindowAsync(hwnd, SW_RESTORE);
            }
            // Give the owning GUI thread's message loop a brief beat to process SW_SHOW
            // before activating foreground focus, avoiding cross-thread ShowWindow deadlocks.
            std::thread::sleep(Duration::from_millis(15));
            let _ = BringWindowToTop(hwnd);
            let _ = SetForegroundWindow(hwnd);
        }
    }
    cfg.ctx.request_repaint();
}

fn hide_main_window(cfg: &TraySpawnConfig) {
    cfg.window_visible.store(false, Ordering::SeqCst);
    let _ = cfg.ui_tx.send(TrayUiNotification::VisibilityChanged(false));

    if let Some(hwnd) = find_main_window_hwnd() {
        unsafe {
            let _ = ShowWindowAsync(hwnd, SW_HIDE);
        }
    }
}

fn toggle_main_window(cfg: &TraySpawnConfig) {
    // Query authoritative OS window state instead of relying solely on a cached boolean
    let shown = find_main_window_hwnd()
        .map(is_window_shown_on_os)
        .unwrap_or_else(|| cfg.window_visible.load(Ordering::SeqCst));

    if shown {
        hide_main_window(cfg);
    } else {
        show_main_window(cfg);
    }
}

fn apply_tray_power_mode(cfg: &TraySpawnConfig, mode: PowerMode) {
    match cfg.hw.set_power_mode(mode) {
        Ok(actual) => {
            *cfg.current_mode.write() = Some(actual);
            let _ = cfg.ai_wake.try_send(());
            notify_ui(cfg, &format!("Power Mode → {}", actual.label()), false);
        }
        Err(e) => notify_ui(cfg, &format!("Power Mode: {e}"), true),
    }
}

fn notify_ui(cfg: &TraySpawnConfig, msg: &str, is_err: bool) {
    let _ = cfg.ui_tx.send(TrayUiNotification::RefreshHardware);
    let _ = cfg.ui_tx.send(TrayUiNotification::Toast {
        message: msg.to_string(),
        is_err,
    });
    cfg.ctx.request_repaint();
}

/// Generates a crisp 32x32 RGBA ring icon matching the Lenovo LOQ power button LED color.
pub fn generate_icon_rgba(mode: Option<PowerMode>) -> (Vec<u8>, u32, u32) {
    let size = 32u32;
    let (r, g, b) = match mode {
        Some(PowerMode::Quiet) => (56u8, 189u8, 248u8),       // Sky blue
        Some(PowerMode::Balanced) => (226u8, 232u8, 240u8),   // Crisp white
        Some(PowerMode::Performance) => (244u8, 63u8, 94u8),  // Rose red
        Some(PowerMode::Custom) => (168u8, 85u8, 247u8),      // Vivid violet
        None => (148u8, 163u8, 184u8),
    };

    let mut rgba = vec![0u8; (size * size * 4) as usize];
    let center = (size as f32 - 1.0) * 0.5;

    for y in 0..size {
        for x in 0..size {
            let dx = x as f32 - center;
            let dy = y as f32 - center;
            let dist = (dx * dx + dy * dy).sqrt();
            let idx = ((y * size + x) * 4) as usize;

            if dist <= 14.5 {
                rgba[idx] = 15;
                rgba[idx + 1] = 23;
                rgba[idx + 2] = 42;
                rgba[idx + 3] = 255;

                if (7.5..=12.0).contains(&dist) {
                    rgba[idx] = r;
                    rgba[idx + 1] = g;
                    rgba[idx + 2] = b;
                    rgba[idx + 3] = 255;
                }
                if dist <= 3.2 {
                    rgba[idx] = r;
                    rgba[idx + 1] = g;
                    rgba[idx + 2] = b;
                    rgba[idx + 3] = 255;
                }
            }
        }
    }

    (rgba, size, size)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hardware::igpu::IgpuTelemetry;
    use crate::hardware::telemetry::{BatteryTelemetry, DiskTelemetry, GpuTelemetry};

    #[test]
    fn tray_tooltip_contains_metrics_and_fits_win32_limit() {
        let snap = TelemetrySnapshot {
            cpu_temp_c: 98,
            gpu_temp_c: 87,
            fan1_rpm: 5200,
            fan2_rpm: 5200,
            cpu_usage_pct: 100.0,
            ram_used_gb: 15.2,
            ram_total_gb: 15.2,
            disk: DiskTelemetry {
                temp_c: Some(68),
                utilization_pct: 100.0,
                ..Default::default()
            },
            battery: BatteryTelemetry {
                on_ac: true,
                percent: 100,
                power_watts: Some(112.4),
                ..Default::default()
            },
            igpu: IgpuTelemetry {
                available: true,
                temp_c: Some(40),
                utilization_pct: Some(24.0),
                ..Default::default()
            },
            dgpu: GpuTelemetry {
                active: true,
                temp_c: Some(87),
                utilization_pct: Some(99),
                ..Default::default()
            },
            ..Default::default()
        };
        for mode in [
            Some(PowerMode::Quiet),
            Some(PowerMode::Balanced),
            Some(PowerMode::Performance),
            Some(PowerMode::Custom),
        ] {
            let tip = format_tray_tooltip(mode, &snap, None);
            assert!(
                tip.encode_utf16().count() <= TRAY_TOOLTIP_MAX_CHARS,
                "tooltip exceeds 127 UTF-16 units ({}): {tip:?}",
                tip.encode_utf16().count()
            );
            assert!(tip.contains("Bat 100% (+112W)"));
            assert!(tip.contains("CPU 98°C (100%)"));
            assert!(tip.contains("dGPU 87°C (99%)"));
            assert!(tip.contains("RAM 15.2/15.2 GB (100%)"));
            assert!(tip.contains("SSD 68°C"));
            assert!(tip.contains("Fans 5200/5200 RPM") || tip.contains("Vent. 5200/5200 RPM"));
        }

        // When on iGPU (dGPU off) and plugged in at 100% (0W): shows iGPU + clean "(AC)"
        let mut igpu_snap = snap.clone();
        igpu_snap.dgpu = GpuTelemetry::default();
        igpu_snap.battery.power_watts = Some(0.0);
        let igpu_tip = format_tray_tooltip(Some(PowerMode::Quiet), &igpu_snap, None);
        assert!(igpu_tip.contains("Bat 100% (AC)"));
        assert!(!igpu_tip.contains("+0W"));
        assert!(igpu_tip.contains("iGPU 40°C (24%)"));
        assert!(igpu_tip.contains("Fans 5200/5200 RPM") || igpu_tip.contains("Vent. 5200/5200 RPM"));

        let cool_tip = format_tray_tooltip(
            Some(PowerMode::Custom),
            &snap,
            Some(Duration::from_secs(165)),
        );
        assert!(cool_tip.encode_utf16().count() <= TRAY_TOOLTIP_MAX_CHARS);
        assert!(cool_tip.contains("COOL SHUTDOWN 02:45"));
    }

    #[test]
    fn decodes_console_display_state_values() {
        assert_eq!(decode_console_display_state(0), Some(false));
        assert_eq!(decode_console_display_state(1), Some(true));
        assert_eq!(decode_console_display_state(2), Some(true));
        assert_eq!(decode_console_display_state(99), None);
    }

    #[test]
    fn clamp_tooltip_respects_127_utf16_code_units_with_multibyte_chars() {
        // Surrogate-pair characters (2 UTF-16 code units each, U+1D11E) plus Romanian diacritics (1 UTF-16 unit each)
        let long = format!("{}ăîșțâ{}", "A".repeat(120), "\u{1D11E}".repeat(10));
        let clamped = clamp_tooltip(&long);
        assert!(
            clamped.encode_utf16().count() <= TRAY_TOOLTIP_MAX_CHARS,
            "clamped UTF-16 count = {}",
            clamped.encode_utf16().count()
        );
        // Must never split a surrogate pair or produce invalid UTF-8
        assert!(clamped.ends_with('\u{1D11E}') || clamped.ends_with('â'));
    }
}
