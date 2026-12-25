use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossbeam_channel::Sender;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, WAIT_ABANDONED, WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Threading::{CreateEventW, ResetEvent, WaitForSingleObject};

use crate::hardware::display::{self, DisplayInfo};
use crate::hardware::energy_drv::{self, EnergyDrvState};
use crate::hardware::gamezone::PowerMode;
use crate::hardware::lighting::{self, WhiteKeyboardBacklight};
use crate::hardware::telemetry::{is_ui_actively_viewed, read_ac_online};
use crate::hardware::wmi_client::WmiClient;
use crate::tray::request_repaint_if_active;

/// Lenovo `\\.\EnergyDrv` (ACPIVPC) hotkey notification IOCTLs (LLT `DriverKeyListener.cs`).
const IOCTL_KEY_WAIT_HANDLE: u32 = 0x8310_20D8;
const IOCTL_KEY_VALUE: u32 = 0x8310_20CC;
const DRIVER_KEY_FNF10: u32 = 32;
const DRIVER_KEY_FNSPACE: u32 = 4096;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HardwareEvent {
    PowerModeChanged(PowerMode),
    PowerSourceChanged { on_ac: bool },
    KeyboardBacklightChanged(WhiteKeyboardBacklight),
    KeyboardBacklightRefreshNeeded,
    FnLockChanged(bool),
    TouchpadLockRefreshNeeded,
    DisplaySettingsChanged,
    LiveControlsSynced {
        energy: Option<EnergyDrvState>,
        display: Option<DisplayInfo>,
        keyboard: Option<WhiteKeyboardBacklight>,
    },
}

/// Decodes Lenovo BIOS `LENOVO_UTILITY_EVENT.PressTypeDataVal` values (LLT `SpecialKeyListener.cs`).
pub fn parse_utility_event(val: u32) -> Option<HardwareEvent> {
    match val {
        2 => Some(HardwareEvent::FnLockChanged(true)),
        3 => Some(HardwareEvent::FnLockChanged(false)),
        16 | 0x0041_002A => Some(HardwareEvent::DisplaySettingsChanged),
        64 => Some(HardwareEvent::KeyboardBacklightChanged(
            WhiteKeyboardBacklight::Off,
        )),
        65 => Some(HardwareEvent::KeyboardBacklightChanged(
            WhiteKeyboardBacklight::Low,
        )),
        66 => Some(HardwareEvent::KeyboardBacklightChanged(
            WhiteKeyboardBacklight::High,
        )),
        _ => None,
    }
}

/// Decodes `\\.\EnergyDrv` `IOCTL_KEY_VALUE` bitmask flags (LLT `DriverKey` enum).
pub fn parse_driver_key_events(mask: u32) -> Vec<HardwareEvent> {
    let mut out = Vec::new();
    if (mask & DRIVER_KEY_FNSPACE) != 0 {
        out.push(HardwareEvent::KeyboardBacklightRefreshNeeded);
    }
    if (mask & DRIVER_KEY_FNF10) != 0 {
        out.push(HardwareEvent::TouchpadLockRefreshNeeded);
    }
    out
}

fn sleep_interruptible(dur: Duration, stop: &AtomicBool) {
    let mut remaining = dur;
    while !remaining.is_zero() && !stop.load(Ordering::Relaxed) {
        let slice = remaining.min(Duration::from_millis(200));
        std::thread::sleep(slice);
        remaining = remaining.saturating_sub(slice);
    }
}

pub fn spawn_event_watchers(
    tx: Sender<HardwareEvent>,
    ctx: egui::Context,
    window_visible: Arc<AtomicBool>,
    display_on: Arc<AtomicBool>,
    system_suspended: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
) -> Vec<std::thread::JoinHandle<()>> {
    let mut handles = Vec::new();

    // 1. WMI Fn+Q Smart Fan Mode event listener (passive event sink, 0 polling, bounded-backoff reconnect)
    {
        let tx_wmi = tx.clone();
        let ctx_wmi = ctx.clone();
        let vis_wmi = Arc::clone(&window_visible);
        let disp_wmi = Arc::clone(&display_on);
        let susp_wmi = Arc::clone(&system_suspended);
        let stop_wmi = Arc::clone(&stop);
        if let Ok(h) = std::thread::Builder::new()
            .name("lenovo-wmi-events".into())
            .spawn(move || {
                let wql = "SELECT * FROM LENOVO_GAMEZONE_SMART_FAN_MODE_EVENT";
                let mut backoff = Duration::from_secs(2);
                while !stop_wmi.load(Ordering::Relaxed) {
                    let wmi = match WmiClient::connect_root_wmi() {
                        Ok(c) => c,
                        Err(err) => {
                            tracing::warn!(
                                "WMI event listener could not connect to root\\WMI (retry in {backoff:?}): {err}"
                            );
                            sleep_interruptible(backoff, &stop_wmi);
                            backoff = (backoff * 2).min(Duration::from_secs(30));
                            continue;
                        }
                    };
                    let started = Instant::now();
                    match wmi.subscribe_events(wql, &stop_wmi, |row| {
                        if let Ok(mode_raw) = row.get_u32("mode") {
                            if let Some(mode) = PowerMode::from_wmi(mode_raw) {
                                tracing::info!("Fn+Q / WMI event: PowerMode -> {:?}", mode);
                                let _ = tx_wmi.send(HardwareEvent::PowerModeChanged(mode));
                                request_repaint_if_active(&ctx_wmi, &vis_wmi, &disp_wmi, &susp_wmi);
                            }
                        }
                    }) {
                        Ok(()) => {
                            if stop_wmi.load(Ordering::Relaxed) {
                                break;
                            }
                            if started.elapsed() >= Duration::from_secs(5) {
                                backoff = Duration::from_secs(2);
                            }
                            tracing::debug!(
                                "WMI event watcher ended cleanly; reconnecting in {backoff:?}"
                            );
                        }
                        Err(err) => {
                            if started.elapsed() >= Duration::from_secs(5) {
                                backoff = Duration::from_secs(2);
                            }
                            tracing::warn!(
                                "WMI event watcher exited (reconnecting in {backoff:?}): {err}"
                            );
                        }
                    }
                    sleep_interruptible(backoff, &stop_wmi);
                    backoff = (backoff * 2).min(Duration::from_secs(30));
                }
            })
        {
            handles.push(h);
        }
    }

    // 2. WMI LENOVO_UTILITY_EVENT listener (instant Fn+Space backlight, Fn+Esc FnLock, Fn+R, bounded-backoff reconnect)
    {
        let tx_util = tx.clone();
        let ctx_util = ctx.clone();
        let vis_util = Arc::clone(&window_visible);
        let disp_util = Arc::clone(&display_on);
        let susp_util = Arc::clone(&system_suspended);
        let stop_util = Arc::clone(&stop);
        if let Ok(h) = std::thread::Builder::new()
            .name("lenovo-utility-events".into())
            .spawn(move || {
                let wql = "SELECT * FROM LENOVO_UTILITY_EVENT";
                let mut backoff = Duration::from_secs(2);
                while !stop_util.load(Ordering::Relaxed) {
                    let wmi = match WmiClient::connect_root_wmi() {
                        Ok(c) => c,
                        Err(err) => {
                            tracing::debug!(
                                "LENOVO_UTILITY_EVENT could not connect (retry in {backoff:?}): {err}"
                            );
                            sleep_interruptible(backoff, &stop_util);
                            backoff = (backoff * 2).min(Duration::from_secs(30));
                            continue;
                        }
                    };
                    let started = Instant::now();
                    match wmi.subscribe_events(wql, &stop_util, |row| {
                        if let Ok(val) = row.get_u32("PressTypeDataVal") {
                            if let Some(ev) = parse_utility_event(val) {
                                tracing::info!("LENOVO_UTILITY_EVENT ({val}) -> {:?}", ev);
                                let _ = tx_util.send(ev);
                                request_repaint_if_active(&ctx_util, &vis_util, &disp_util, &susp_util);
                            }
                        }
                    }) {
                        Ok(()) => {
                            if stop_util.load(Ordering::Relaxed) {
                                break;
                            }
                            if started.elapsed() >= Duration::from_secs(5) {
                                backoff = Duration::from_secs(2);
                            }
                        }
                        Err(err) => {
                            if started.elapsed() >= Duration::from_secs(5) {
                                backoff = Duration::from_secs(2);
                            }
                            tracing::debug!(
                                "LENOVO_UTILITY_EVENT watcher exited (reconnecting in {backoff:?}): {err}"
                            );
                        }
                    }
                    sleep_interruptible(backoff, &stop_util);
                    backoff = (backoff * 2).min(Duration::from_secs(30));
                }
            })
        {
            handles.push(h);
        }
    }

    // 3. Native ACPIVPC (\\.\EnergyDrv) kernel hotkey event listener (Fn+Space, Fn+F10)
    //    Blocks in WaitForSingleObject (0% CPU, 0 WMI, 0 dGPU wake).
    {
        let tx_drv = tx.clone();
        let ctx_drv = ctx.clone();
        let vis_drv = Arc::clone(&window_visible);
        let disp_drv = Arc::clone(&display_on);
        let susp_drv = Arc::clone(&system_suspended);
        let stop_drv = Arc::clone(&stop);
        if let Ok(h) = std::thread::Builder::new()
            .name("lenovo-driver-keys".into())
            .spawn(move || {
                run_driver_key_listener(tx_drv, ctx_drv, vis_drv, disp_drv, susp_drv, stop_drv);
            })
        {
            handles.push(h);
        }
    }

    // 4. AC / Battery power source transition watcher (with 1.5s debounce)
    {
        let tx_ac = tx.clone();
        let ctx_ac = ctx.clone();
        let vis_ac = Arc::clone(&window_visible);
        let disp_ac = Arc::clone(&display_on);
        let susp_ac = Arc::clone(&system_suspended);
        let stop_ac = Arc::clone(&stop);
        if let Ok(h) = std::thread::Builder::new()
            .name("lenovo-ac-watcher".into())
            .spawn(move || {
                let mut last_ac = read_ac_online();
                while !stop_ac.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(800));
                    let now_ac = read_ac_online();
                    if now_ac != last_ac {
                        std::thread::sleep(Duration::from_millis(1500));
                        let confirmed_ac = read_ac_online();
                        if confirmed_ac != last_ac {
                            last_ac = confirmed_ac;
                            tracing::info!(
                                "Power source changed: {}",
                                if confirmed_ac { "AC" } else { "Battery" }
                            );
                            let _ = tx_ac.send(HardwareEvent::PowerSourceChanged {
                                on_ac: confirmed_ac,
                            });
                            request_repaint_if_active(&ctx_ac, &vis_ac, &disp_ac, &susp_ac);
                        }
                    }
                }
            })
        {
            handles.push(h);
        }
    }

    // 5. Passive visible-window live control sync (1.5s, ONLY while UI window is visible!):
    //    Keeps Keyboard Backlight, Fn Lock, Battery Conservation/Rapid/Night Charge,
    //    Always-On USB, and Display Refresh Rate automatically in sync using ONLY dGPU-safe
    //    EC/ACPIVPC IOCTLs, cached LENOVO_LIGHTING_METHOD, and GDI EnumDisplaySettingsW
    //    (NEVER calls LENOVO_GAMEZONE_DATA or NVML!).
    {
        let tx_sync = tx;
        let ctx_sync = ctx;
        let vis_sync = window_visible;
        let stop_sync = stop;
        if let Ok(h) = std::thread::Builder::new()
            .name("lenovo-live-sync".into())
            .spawn(move || {
                let mut wmi = WmiClient::connect_root_wmi().ok();
                let mut wmi_backoff = Duration::from_secs(5);
                let mut next_wmi_retry: Option<Instant> = if wmi.is_none() {
                    Some(Instant::now() + wmi_backoff)
                } else {
                    None
                };
                let mut lighting_path = wmi
                    .as_ref()
                    .and_then(lighting::resolve_lighting_method_path);
                let mut last_lighting_probe = Instant::now();

                let mut last_energy: Option<EnergyDrvState> = None;
                let mut last_display: Option<DisplayInfo> = None;
                let mut last_keyboard: Option<WhiteKeyboardBacklight> = None;

                while !stop_sync.load(Ordering::Relaxed) {
                    // Sleep 1.5s in short slices so shutdown is instant
                    for _ in 0..6 {
                        if stop_sync.load(Ordering::Relaxed) {
                            return;
                        }
                        std::thread::sleep(Duration::from_millis(250));
                    }

                    // Do zero work while hidden in System Tray, displays are off, or system is suspended
                    if !is_ui_actively_viewed(
                        vis_sync.load(Ordering::Relaxed),
                        display_on.load(Ordering::Relaxed),
                        system_suspended.load(Ordering::Relaxed),
                    ) {
                        continue;
                    }

                    if wmi.is_none() && next_wmi_retry.is_none_or(|t| Instant::now() >= t) {
                        match WmiClient::connect_root_wmi() {
                            Ok(client) => {
                                lighting_path = lighting::resolve_lighting_method_path(&client);
                                last_lighting_probe = Instant::now();
                                wmi = Some(client);
                                wmi_backoff = Duration::from_secs(5);
                                next_wmi_retry = None;
                            }
                            Err(_) => {
                                wmi_backoff = (wmi_backoff * 2).min(Duration::from_secs(30));
                                next_wmi_retry = Some(Instant::now() + wmi_backoff);
                            }
                        }
                    } else if wmi.is_some()
                        && lighting_path.is_none()
                        && last_lighting_probe.elapsed() >= Duration::from_secs(30)
                    {
                        last_lighting_probe = Instant::now();
                        lighting_path = wmi
                            .as_ref()
                            .and_then(lighting::resolve_lighting_method_path);
                    }

                    let cur_energy = energy_drv::read_energy_state().ok();
                    let cur_display = display::get_display_info().ok();
                    let (cur_keyboard, transport_err) = lighting::read_keyboard_backlight_fast_checked(
                        wmi.as_ref(),
                        lighting_path.as_deref(),
                    );
                    if transport_err {
                        tracing::debug!("lenovo-live-sync detected WMI transport error; reconnecting");
                        wmi = None;
                        lighting_path = None;
                        next_wmi_retry = Some(Instant::now() + wmi_backoff);
                    }

                    let energy_changed = cur_energy.is_some() && cur_energy != last_energy;
                    let display_changed = cur_display.is_some() && cur_display != last_display;
                    let kb_changed = cur_keyboard.is_some() && cur_keyboard != last_keyboard;

                    if energy_changed || display_changed || kb_changed {
                        if cur_energy.is_some() {
                            last_energy = cur_energy;
                        }
                        if cur_display.is_some() {
                            last_display = cur_display.clone();
                        }
                        if cur_keyboard.is_some() {
                            last_keyboard = cur_keyboard;
                        }
                        let _ = tx_sync.send(HardwareEvent::LiveControlsSynced {
                            energy: if energy_changed { cur_energy } else { None },
                            display: if display_changed { cur_display } else { None },
                            keyboard: if kb_changed { cur_keyboard } else { None },
                        });
                        ctx_sync.request_repaint();
                    }
                }
            })
        {
            handles.push(h);
        }
    }

    handles
}

fn run_driver_key_listener(
    tx: Sender<HardwareEvent>,
    ctx: egui::Context,
    window_visible: Arc<AtomicBool>,
    display_on: Arc<AtomicBool>,
    system_suspended: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
) {
    let wide: Vec<u16> = r"\\.\EnergyDrv"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();

    unsafe {
        let Ok(drv) = CreateFileW(
            PCWSTR(wide.as_ptr()),
            (FILE_GENERIC_READ | FILE_GENERIC_WRITE).0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        ) else {
            return;
        };

        let Ok(event) = CreateEventW(None, true, false, PCWSTR::null()) else {
            let _ = CloseHandle(drv);
            return;
        };

        let mut bind_buf = [0u8; 16];
        let raw_handle = event.0 as usize as u32;
        bind_buf[0..4].copy_from_slice(&raw_handle.to_le_bytes());

        let mut returned = 0u32;
        let bound = DeviceIoControl(
            drv,
            IOCTL_KEY_WAIT_HANDLE,
            Some(bind_buf.as_ptr().cast()),
            bind_buf.len() as u32,
            None,
            0,
            Some(&mut returned),
            None,
        )
        .is_ok();

        if !bound {
            let _ = CloseHandle(event);
            let _ = CloseHandle(drv);
            return;
        }

        // Clear any stale key register before entering wait loop (matches LLT DriverKeyListener)
        let in_zero = 0u32.to_le_bytes();
        let mut out_val = [0u8; 4];
        let _ = DeviceIoControl(
            drv,
            IOCTL_KEY_VALUE,
            Some(in_zero.as_ptr().cast()),
            4,
            Some(out_val.as_mut_ptr().cast()),
            4,
            Some(&mut returned),
            None,
        );

        let mut consecutive_wait_errors = 0u32;
        while !stop.load(Ordering::Relaxed) {
            let wait = WaitForSingleObject(event, 400);
            if wait == WAIT_OBJECT_0 {
                consecutive_wait_errors = 0;
                // Reset before reading IOCTL_KEY_VALUE so rapid hotkey events arriving during the
                // IOCTL re-signal the event instead of being cleared and lost.
                let _ = ResetEvent(event);
                let mut val_buf = [0u8; 4];
                returned = 0;
                let ok = DeviceIoControl(
                    drv,
                    IOCTL_KEY_VALUE,
                    Some(in_zero.as_ptr().cast()),
                    4,
                    Some(val_buf.as_mut_ptr().cast()),
                    4,
                    Some(&mut returned),
                    None,
                )
                .is_ok();

                if ok && returned >= 4 {
                    let mask = u32::from_le_bytes(val_buf);
                    let events = parse_driver_key_events(mask);
                    if !events.is_empty() {
                        tracing::info!("EnergyDrv DriverKey event (0x{mask:X}) -> {:?}", events);
                        for ev in events {
                            let _ = tx.send(ev);
                        }
                        request_repaint_if_active(&ctx, &window_visible, &display_on, &system_suspended);
                    }
                }
            } else if wait == WAIT_TIMEOUT {
                consecutive_wait_errors = 0;
            } else if wait == WAIT_FAILED || wait == WAIT_ABANDONED {
                consecutive_wait_errors = consecutive_wait_errors.saturating_add(1);
                tracing::warn!(
                    "EnergyDrv WaitForSingleObject returned 0x{:X} (attempt {consecutive_wait_errors}); backing off",
                    wait.0
                );
                let backoff = Duration::from_millis(250 * u64::from(consecutive_wait_errors.min(8)));
                sleep_interruptible(backoff, &stop);
                if consecutive_wait_errors >= 5 {
                    tracing::warn!("EnergyDrv hotkey listener exiting cleanly after repeated wait failures");
                    break;
                }
            } else {
                // Unexpected wait return code: avoid tight spin loop.
                sleep_interruptible(Duration::from_millis(250), &stop);
            }
        }

        let _ = CloseHandle(event);
        let _ = CloseHandle(drv);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_lenovo_utility_special_keys() {
        assert_eq!(parse_utility_event(2), Some(HardwareEvent::FnLockChanged(true)));
        assert_eq!(parse_utility_event(3), Some(HardwareEvent::FnLockChanged(false)));
        assert_eq!(
            parse_utility_event(64),
            Some(HardwareEvent::KeyboardBacklightChanged(
                WhiteKeyboardBacklight::Off
            ))
        );
        assert_eq!(
            parse_utility_event(65),
            Some(HardwareEvent::KeyboardBacklightChanged(
                WhiteKeyboardBacklight::Low
            ))
        );
        assert_eq!(
            parse_utility_event(66),
            Some(HardwareEvent::KeyboardBacklightChanged(
                WhiteKeyboardBacklight::High
            ))
        );
        assert_eq!(
            parse_utility_event(16),
            Some(HardwareEvent::DisplaySettingsChanged)
        );
        assert_eq!(parse_utility_event(9999), None);
    }

    #[test]
    fn parses_energy_driver_key_bitmask() {
        assert_eq!(
            parse_driver_key_events(DRIVER_KEY_FNSPACE),
            vec![HardwareEvent::KeyboardBacklightRefreshNeeded]
        );
        assert_eq!(
            parse_driver_key_events(DRIVER_KEY_FNF10),
            vec![HardwareEvent::TouchpadLockRefreshNeeded]
        );
        assert_eq!(
            parse_driver_key_events(DRIVER_KEY_FNSPACE | DRIVER_KEY_FNF10),
            vec![
                HardwareEvent::KeyboardBacklightRefreshNeeded,
                HardwareEvent::TouchpadLockRefreshNeeded,
            ]
        );
        assert!(parse_driver_key_events(0).is_empty());
    }
}
