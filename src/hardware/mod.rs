pub mod compatibility;
pub mod dgpu;
pub mod display;
pub mod energy_drv;
pub mod events;
pub mod fan;
pub mod gamezone;
pub mod igpu;
pub mod lighting;
pub mod power_limits;
pub mod services;
pub mod specs;
pub mod telemetry;
pub mod wmi_client;

use std::mem::size_of;
use std::sync::atomic::{AtomicU32, AtomicU8, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use crossbeam_channel::{bounded, unbounded, Sender};
use thiserror::Error;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

use crate::hardware::compatibility::{
    detect_capabilities, read_machine_identity_cim, HardwareCapabilities, MachineInfo,
    RawMachineIdentity,
};
use crate::hardware::display::{DisplayError, DisplayInfo};
use crate::hardware::energy_drv::{AlwaysOnUsbMode, BatteryChargeMode, EnergyDrvError, EnergyDrvState};
use crate::hardware::fan::{
    resolve_custom_fan_config, FanCurve, FanError, FanTableEncoding, FanTableRow,
};
use crate::i18n::tr;
use crate::hardware::gamezone::{GameZone, GameZoneCapabilities, GameZoneState, GpuWorkingMode, PowerMode};
use crate::hardware::lighting::{KeyboardBacklightInfo, WhiteKeyboardBacklight};
use crate::hardware::power_limits::{
    BiosModePresets, CapabilityFlag, PowerLimitError, PowerLimitSpec,
};
use crate::hardware::wmi_client::{WmiClient, WmiError};

#[derive(Debug, Error)]
pub enum HardwareError {
    #[error("WMI error: {0}")]
    Wmi(#[from] WmiError),
    #[error("Fan error: {0}")]
    Fan(#[from] FanError),
    #[error("Power limit error: {0}")]
    PowerLimit(#[from] PowerLimitError),
    #[error("EnergyDrv error: {0}")]
    EnergyDrv(#[from] EnergyDrvError),
    #[error("Display error: {0}")]
    Display(#[from] DisplayError),
    #[error("{0} requires AC power")]
    RequiresAc(&'static str),
}

#[derive(Debug, Clone, Default)]
pub struct CustomProfileApplyResult {
    pub applied_limits: Vec<(u32, u32)>,
    pub fan_full_speed: Option<bool>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct FullHardwareSnapshot {
    pub is_elevated: bool,
    pub on_ac: bool,
    pub machine: MachineInfo,
    pub capabilities: HardwareCapabilities,
    pub gamezone_caps: GameZoneCapabilities,
    pub gamezone_state: GameZoneState,
    pub fan_tables: Vec<FanTableRow>,
    pub fan_encoding: FanTableEncoding,
    pub active_fan_curve: FanCurve,
    pub bios_default_curve: FanCurve,
    pub capability_flags: Vec<CapabilityFlag>,
    pub power_limits: Vec<PowerLimitSpec>,
    pub bios_mode_presets: BiosModePresets,
    pub energy_state: EnergyDrvState,
    pub keyboard_backlight: KeyboardBacklightInfo,
    pub display: DisplayInfo,
}

/// Outcome of toggling Fan Full Speed (with optional Custom-mode limit/curve preservation/restoration).
#[derive(Debug, Clone)]
pub struct FanFullSpeedResult {
    pub full_speed: bool,
    pub power_mode: Option<PowerMode>,
    pub applied_limits: Vec<(u32, u32)>,
    /// Non-GPU power/thermal limits that failed to write (even after one settle retry).
    pub failed_limits: Vec<String>,
    /// Set if re-applying the Custom Mode fan curve after disabling Full Speed failed.
    pub curve_warning: Option<String>,
}

/// Outcome of a firmware Power Mode transition, including the live readback of Fan Full Speed
/// (`CAP_FAN_FULL_SPEED` / `SetFanCooling`) so UI state never diverges from BIOS.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PowerModeTransition {
    pub mode: PowerMode,
    pub fan_full_speed: bool,
    /// True when entering Custom mode from a non-Custom mode cleared a stale latched `0x04020000 = 1`.
    pub cleared_stale_full_speed: bool,
}

/// Policy for handling `CAP_FAN_FULL_SPEED` (`0x04020000`) during a `set_power_mode` transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FullSpeedTransitionAction {
    /// Leave `0x04020000` untouched.
    None,
    /// Clear `0x04020000 = 0` while still in Custom mode before switching away, so it does not
    /// stay latched in BIOS NVRAM and spin fans to 5200 RPM the next time Custom mode is entered.
    ClearBeforeLeavingCustom,
    /// Clear a stale latched `0x04020000 = 1` after entering Custom mode from a non-Custom mode.
    ClearStaleAfterEnteringCustom,
}

pub fn plan_full_speed_on_mode_switch(
    prev_mode: Option<PowerMode>,
    target_mode: PowerMode,
) -> FullSpeedTransitionAction {
    match (prev_mode, target_mode) {
        (Some(PowerMode::Custom), m) if m != PowerMode::Custom => {
            FullSpeedTransitionAction::ClearBeforeLeavingCustom
        }
        (prev, PowerMode::Custom) if prev != Some(PowerMode::Custom) => {
            FullSpeedTransitionAction::ClearStaleAfterEnteringCustom
        }
        _ => FullSpeedTransitionAction::None,
    }
}

fn record_failed_limit(
    spec: &PowerLimitSpec,
    err: &dyn std::fmt::Display,
    failed_limits: &mut Vec<String>,
) {
    if !power_limits::is_gpu_capability_id(spec.id) {
        failed_limits.push(spec.name.clone());
    }
    tracing::warn!(
        "Failed to write power limit {} (0x{:08X}) during Full Speed toggle: {err}",
        spec.name,
        spec.id
    );
}

fn apply_limits_with_retry(
    wmi: &WmiClient,
    limits: &[(PowerLimitSpec, u32)],
    applied_limits: &mut Vec<(u32, u32)>,
    failed_limits: &mut Vec<String>,
) {
    let mut retries: Vec<&(PowerLimitSpec, u32)> = Vec::new();
    for entry in limits {
        match power_limits::set_power_limit(wmi, &entry.0, entry.1) {
            Ok(actual) => applied_limits.push((entry.0.id, actual)),
            Err(_) => retries.push(entry),
        }
    }
    if !retries.is_empty() {
        std::thread::sleep(Duration::from_millis(150));
        for (spec, val) in retries {
            match power_limits::set_power_limit(wmi, spec, *val) {
                Ok(actual) => applied_limits.push((spec.id, actual)),
                Err(err) => record_failed_limit(spec, &err, failed_limits),
            }
        }
    }
}

/// Checks if the current Windows process token has Administrator elevation.
pub fn is_elevated() -> bool {
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut elevation = TOKEN_ELEVATION::default();
        let mut size = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut elevation as *mut _ as *mut _),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut size,
        )
        .is_ok();
        let _ = CloseHandle(token);
        ok && elevation.TokenIsElevated != 0
    }
}

/// Relaunches the current executable requesting UAC elevation ("runas").
pub fn relaunch_as_admin() -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let verb: Vec<u16> = "runas\0".encode_utf16().collect();
    let file: Vec<u16> = exe
        .as_os_str()
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let res = ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(file.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
        (res.0 as isize) > 32
    }
}

type WmiTask = Box<dyn FnOnce(Result<&WmiClient, &WmiError>) -> bool + Send>;

struct WmiWorker {
    tx: Sender<WmiTask>,
}

fn is_hardware_wmi_transport_err(err: &HardwareError) -> bool {
    match err {
        HardwareError::Wmi(e) => e.is_transport_error(),
        HardwareError::PowerLimit(PowerLimitError::Wmi(e)) => e.is_transport_error(),
        HardwareError::Fan(FanError::Wmi(e)) => e.is_transport_error(),
        _ => false,
    }
}

impl WmiWorker {
    fn spawn() -> Self {
        let (tx, rx) = unbounded::<WmiTask>();
        std::thread::Builder::new()
            .name("lenovo-wmi-worker".into())
            .spawn(move || {
                // COM MTA is initialized ONLY on this dedicated worker thread,
                // keeping the main GUI thread clean for winit/OLE STA!
                let mut client = WmiClient::connect_root_wmi();
                let mut backoff = Duration::from_secs(1);
                let mut next_retry: Option<Instant> = if client.is_err() {
                    Some(Instant::now() + backoff)
                } else {
                    None
                };
                while let Ok(task) = rx.recv() {
                    if client.is_err() && next_retry.is_none_or(|t| Instant::now() >= t) {
                        client = WmiClient::connect_root_wmi();
                        if client.is_ok() {
                            backoff = Duration::from_secs(1);
                            next_retry = None;
                        } else {
                            backoff = (backoff * 2).min(Duration::from_secs(15));
                            next_retry = Some(Instant::now() + backoff);
                        }
                    }
                    let transport_err = task(client.as_ref());
                    if transport_err {
                        tracing::warn!("WMI worker detected transport failure; reconnecting");
                        client = WmiClient::connect_root_wmi();
                        if client.is_ok() {
                            backoff = Duration::from_secs(1);
                            next_retry = None;
                        } else {
                            backoff = Duration::from_secs(1);
                            next_retry = Some(Instant::now() + backoff);
                        }
                    }
                }
            })
            .expect("spawn WMI worker thread");
        Self { tx }
    }

    fn execute<T: Send + 'static>(
        &self,
        f: impl FnOnce(&WmiClient) -> Result<T, HardwareError> + Send + 'static,
    ) -> Result<T, HardwareError> {
        let (reply_tx, reply_rx) = bounded(1);
        let task: WmiTask = Box::new(move |client_res| {
            let res = match client_res {
                Ok(client) => f(client),
                Err(err) => Err(HardwareError::Wmi(WmiError::NotFound(err.to_string()))),
            };
            let transport_err = res.as_ref().err().is_some_and(is_hardware_wmi_transport_err);
            let _ = reply_tx.send(res);
            transport_err
        });
        self.tx
            .send(task)
            .map_err(|_| WmiError::NotFound("WMI worker stopped".into()))?;
        reply_rx
            .recv_timeout(Duration::from_secs(30))
            .map_err(|err| {
                WmiError::NotFound(format!("WMI worker timed out or closed: {err}"))
            })?
    }
}

fn encode_fan_encoding(enc: FanTableEncoding) -> u8 {
    match enc {
        FanTableEncoding::Unsupported => 0,
        FanTableEncoding::LevelIndices => 1,
        FanTableEncoding::RpmDiv100 => 2,
    }
}

fn decode_fan_encoding(raw: u8) -> FanTableEncoding {
    match raw {
        1 => FanTableEncoding::LevelIndices,
        2 => FanTableEncoding::RpmDiv100,
        _ => FanTableEncoding::Unsupported,
    }
}

pub struct HardwareController {
    wmi: WmiWorker,
    custom_mode_code: AtomicU32,
    fan_encoding: AtomicU8,
    cached_identity: OnceLock<RawMachineIdentity>,
}

impl Default for HardwareController {
    fn default() -> Self {
        Self::new()
    }
}

impl HardwareController {
    pub fn new() -> Self {
        Self {
            wmi: WmiWorker::spawn(),
            custom_mode_code: AtomicU32::new(255),
            fan_encoding: AtomicU8::new(0),
            cached_identity: OnceLock::new(),
        }
    }

    fn machine_identity(&self) -> RawMachineIdentity {
        if let Some(id) = self.cached_identity.get() {
            return id.clone();
        }
        let fetched = self
            .with_wmi(|_| Ok(read_machine_identity_cim()))
            .unwrap_or_default();
        self.cached_identity.get_or_init(|| fetched).clone()
    }

    fn with_wmi<T: Send + 'static>(
        &self,
        f: impl FnOnce(&WmiClient) -> Result<T, HardwareError> + Send + 'static,
    ) -> Result<T, HardwareError> {
        self.wmi.execute(f)
    }

    pub fn refresh_all(&self) -> FullHardwareSnapshot {
        let pnp_info = dgpu::probe_nvidia_pnp();
        let dgpu_awake = matches!(
            pnp_info,
            Some(ref info) if info.power == dgpu::DgpuPnpPower::AwakeD0
        );
        let has_igpu = igpu::discover_igpu_present();
        let energy_state = energy_drv::read_energy_state().unwrap_or_default();
        let mut snap = FullHardwareSnapshot {
            is_elevated: is_elevated(),
            on_ac: telemetry::read_ac_online(),
            display: display::get_display_info().unwrap_or_default(),
            energy_state,
            ..Default::default()
        };

        let mut has_gamezone = false;
        let mut has_other_method = false;

        if let Ok((
            gz_present,
            other_present,
            gz_caps,
            gz_state,
            tables,
            fan_encoding,
            custom_code,
            default_curve,
            cap_flags,
            power_limits,
            bios_mode_presets,
            keyboard_backlight,
        )) = self.with_wmi(move |wmi| {
            let (gz_present, mut gz_caps, mut gz_state) = if let Ok(gz) = GameZone::open(wmi) {
                (true, gz.probe_capabilities(), gz.read_state_passive(dgpu_awake))
            } else {
                (false, GameZoneCapabilities::default(), GameZoneState::default())
            };

            let other_present = wmi
                .first_instance_path(power_limits::CLASS_OTHER_METHOD)
                .is_ok();

            // Gen 8+ live fan RPM, temps & Full Speed via LENOVO_OTHER_METHOD (SensorsControllerV3).
            // Skip GPU temp (0x0505_0000) when dGPU is sleeping/disconnected so refresh never wakes it!
            if other_present {
                if let Ok(sensors) = power_limits::read_gen8_sensors_passive(wmi, dgpu_awake) {
                    if let Some(t) = sensors.cpu_temp_c {
                        gz_state.cpu_temp_c = t;
                    }
                    if let Some(t) = sensors.gpu_temp_c {
                        gz_state.gpu_temp_c = t;
                    }
                    if let Some(f) = sensors.fan1_rpm {
                        gz_state.fan1_rpm = f;
                    }
                    if let Some(f) = sensors.fan2_rpm {
                        gz_state.fan2_rpm = f;
                    }
                }
                let other_fs = power_limits::get_fan_full_speed_other(wmi).ok();
                gz_state.fan_full_speed = effective_fan_full_speed(
                    gz_state.power_mode,
                    other_fs,
                    gz_state.fan_cooling_boost,
                );
            }

            let (tables, fan_encoding, custom_code, default_curve) =
                if let Ok(tables) = fan::read_fan_table_data(wmi) {
                    let (custom_code, encoding) = resolve_custom_fan_config(&tables);
                    gz_caps.custom_mode_code = custom_code;
                    let curve = FanCurve::from_bios_rows(&tables, custom_code as u16);
                    (tables, encoding, custom_code, curve)
                } else {
                    (
                        Vec::new(),
                        FanTableEncoding::Unsupported,
                        255,
                        FanCurve::default(),
                    )
                };

            let cap_flags = power_limits::read_capabilities_00(wmi).unwrap_or_default();
            let (power_limits, bios_mode_presets) =
                power_limits::read_power_limits_and_presets(wmi, dgpu_awake).unwrap_or_default();
            let keyboard_backlight = lighting::read_keyboard_backlight(wmi);
            Ok((
                gz_present,
                other_present,
                gz_caps,
                gz_state,
                tables,
                fan_encoding,
                custom_code,
                default_curve,
                cap_flags,
                power_limits,
                bios_mode_presets,
                keyboard_backlight,
            ))
        }) {
            has_gamezone = gz_present;
            has_other_method = other_present;
            self.custom_mode_code.store(custom_code, Ordering::Relaxed);
            self.fan_encoding
                .store(encode_fan_encoding(fan_encoding), Ordering::Relaxed);
            snap.gamezone_caps = gz_caps;
            snap.gamezone_state = gz_state;
            snap.fan_tables = tables;
            snap.fan_encoding = fan_encoding;
            snap.bios_default_curve = default_curve.clone();
            snap.active_fan_curve = default_curve;
            snap.capability_flags = cap_flags;
            snap.power_limits = power_limits;
            snap.bios_mode_presets = bios_mode_presets;
            snap.keyboard_backlight = keyboard_backlight;
        }

        let identity = self.machine_identity();
        snap.machine = identity.into_machine_info(has_gamezone, has_other_method);
        let has_nvidia_dgpu = pnp_info.is_some()
            || !snap.gamezone_caps.dgpu_hw_id.trim().is_empty()
            || snap.gamezone_caps.gsync_supported
            || snap.gamezone_caps.igpu_mode_supported;
        snap.capabilities = detect_capabilities(
            has_gamezone,
            has_other_method,
            !snap.power_limits.is_empty(),
            snap.fan_encoding,
            snap.energy_state.available,
            has_nvidia_dgpu,
            has_igpu,
        );

        snap
    }

    /// Switches firmware Power Mode while preventing stale `CAP_FAN_FULL_SPEED` (`0x04020000`)
    /// latches across Custom <-> non-Custom transitions and returning the live readback of both
    /// Power Mode and effective Fan Full Speed.
    pub fn set_power_mode_detailed(
        &self,
        mode: PowerMode,
    ) -> Result<PowerModeTransition, HardwareError> {
        if matches!(mode, PowerMode::Performance | PowerMode::Custom) && !telemetry::read_ac_online()
        {
            return Err(HardwareError::RequiresAc(mode.label()));
        }
        let custom_code = self.custom_mode_code.load(Ordering::Relaxed);
        self.with_wmi(move |wmi| {
            let gz = GameZone::open(wmi)?;
            let has_other = wmi
                .first_instance_path(power_limits::CLASS_OTHER_METHOD)
                .is_ok();
            let prev_mode = gz.get_power_mode().ok().and_then(|(_, m)| m);
            let plan = plan_full_speed_on_mode_switch(prev_mode, mode);

            if plan == FullSpeedTransitionAction::ClearBeforeLeavingCustom {
                if has_other && power_limits::get_fan_full_speed_other(wmi).unwrap_or(false) {
                    let _ = power_limits::set_fan_full_speed_other(wmi, false);
                    let _ = gz.set_fan_full_speed(false);
                    std::thread::sleep(Duration::from_millis(50));
                } else if gz.get_fan_cooling_status().unwrap_or(false) {
                    let _ = gz.set_fan_full_speed(false);
                }
            }

            gz.set_power_mode(mode, custom_code)?;
            // Re-read real firmware state so UI never diverges from BIOS
            let (_, actual_opt) = gz.get_power_mode()?;
            let actual = actual_opt.unwrap_or(mode);

            let mut cleared_stale_full_speed = false;
            if plan == FullSpeedTransitionAction::ClearStaleAfterEnteringCustom
                && actual == PowerMode::Custom
                && has_other
                && power_limits::get_fan_full_speed_other(wmi).unwrap_or(false)
            {
                std::thread::sleep(Duration::from_millis(150));
                if power_limits::set_fan_full_speed_other(wmi, false).is_ok() {
                    let _ = gz.set_fan_full_speed(false);
                    cleared_stale_full_speed = true;
                }
            }

            let other_fs = if has_other {
                power_limits::get_fan_full_speed_other(wmi).ok()
            } else {
                None
            };
            let gamezone_cooling = gz.get_fan_cooling_status().unwrap_or(false);
            let fan_full_speed =
                effective_fan_full_speed(Some(actual), other_fs, gamezone_cooling);
            if fan_full_speed {
                cleared_stale_full_speed = false;
            }

            Ok(PowerModeTransition {
                mode: actual,
                fan_full_speed,
                cleared_stale_full_speed,
            })
        })
    }

    pub fn set_power_mode(&self, mode: PowerMode) -> Result<PowerMode, HardwareError> {
        Ok(self.set_power_mode_detailed(mode)?.mode)
    }

    pub fn get_fan_full_speed(&self) -> Result<bool, HardwareError> {
        self.with_wmi(|wmi| {
            let gz = GameZone::open(wmi)?;
            let power_mode = gz.get_power_mode().ok().and_then(|(_, m)| m);
            let gamezone_cooling = gz.get_fan_cooling_status().unwrap_or(false);
            let other_fs = power_limits::get_fan_full_speed_other(wmi).ok();
            Ok(effective_fan_full_speed(
                power_mode,
                other_fs,
                gamezone_cooling,
            ))
        })
    }

    pub fn read_energy_state(&self) -> Result<EnergyDrvState, HardwareError> {
        Ok(energy_drv::read_energy_state()?)
    }

    pub fn set_fan_full_speed(&self, enabled: bool) -> Result<bool, HardwareError> {
        Ok(self
            .set_fan_full_speed_with_limits(enabled, &[], None, None)?
            .full_speed)
    }

    /// Toggles Fan Full Speed while optionally preserving an active non-Custom mode's BIOS power
    /// limits (on enable), restoring previously saved Custom limits and Power Mode (on disable),
    /// or re-applying the Custom Mode fan curve when staying in Custom Mode after disabling.
    pub fn set_fan_full_speed_with_limits(
        &self,
        enabled: bool,
        limits_to_apply: &[(PowerLimitSpec, u32)],
        restore_mode_on_disable: Option<PowerMode>,
        restore_curve_on_custom: Option<(&FanCurve, &[u16; 10])>,
    ) -> Result<FanFullSpeedResult, HardwareError> {
        if enabled && !telemetry::read_ac_online() {
            return Err(HardwareError::RequiresAc("Fan Full Speed"));
        }
        let custom_code = self.custom_mode_code.load(Ordering::Relaxed);
        let encoding = decode_fan_encoding(self.fan_encoding.load(Ordering::Relaxed));
        let limits = limits_to_apply.to_vec();
        let restore_curve = restore_curve_on_custom.map(|(c, l)| (c.clone(), *l));
        self.with_wmi(move |wmi| {
            let other_path = wmi
                .first_instance_path(power_limits::CLASS_OTHER_METHOD)
                .ok();
            let mut applied_limits = Vec::new();
            let mut failed_limits = Vec::new();
            // Gen 8+ laptops: FanFullSpeed (0x04020000) via LENOVO_OTHER_METHOD requires Custom mode;
            // only switch Power Mode when LENOVO_OTHER_METHOD actually exists so Gen 6/7 models are not disrupted.
            if let Some(other_path) = other_path {
                if enabled {
                    let prev_mode = GameZone::open(wmi)
                        .ok()
                        .and_then(|gz| gz.get_power_mode().ok())
                        .and_then(|(_, m)| m);
                    let mut switched_to_custom = false;
                    let mut saved_prev_limits: Vec<(PowerLimitSpec, u32)> = Vec::new();
                    for (spec, _) in &limits {
                        let masked_id = spec.id & 0xFFFF_00FF;
                        if let Ok(cur) = power_limits::get_feature_value(wmi, &other_path, masked_id)
                            .or_else(|_| power_limits::get_feature_value(wmi, &other_path, spec.id))
                        {
                            if cur >= spec.min && cur <= spec.max {
                                saved_prev_limits.push((spec.clone(), cur));
                            }
                        }
                    }

                    if prev_mode != Some(PowerMode::Custom) {
                        if let Ok(gz) = GameZone::open(wmi) {
                            gz.set_power_mode(PowerMode::Custom, custom_code)?;
                            switched_to_custom = true;
                            std::thread::sleep(Duration::from_millis(250));
                        }
                    }
                    apply_limits_with_retry(wmi, &limits, &mut applied_limits, &mut failed_limits);
                    if let Err(err) = power_limits::set_fan_full_speed_other(wmi, true) {
                        // Roll back limits & prior Power Mode instead of falling through to Gen 6/7 SetFanCooling.
                        for (spec, prev_val) in &saved_prev_limits {
                            let _ = power_limits::set_power_limit(wmi, spec, *prev_val);
                        }
                        if switched_to_custom {
                            if let Some(pm) = prev_mode {
                                if let Ok(gz) = GameZone::open(wmi) {
                                    let safe_mode =
                                        safe_restore_power_mode(pm, telemetry::read_ac_online());
                                    let _ = gz.set_power_mode(safe_mode, custom_code);
                                }
                            }
                        }
                        return Err(HardwareError::Wmi(err));
                    }
                    let final_mode = GameZone::open(wmi)
                        .ok()
                        .and_then(|gz| gz.get_power_mode().ok())
                        .and_then(|(_, m)| m);
                    let other_fs = Some(power_limits::get_fan_full_speed_other(wmi).unwrap_or(true));
                    let actual = effective_fan_full_speed(final_mode, other_fs, false);
                    return Ok(FanFullSpeedResult {
                        full_speed: actual,
                        power_mode: final_mode,
                        applied_limits,
                        failed_limits,
                        curve_warning: None,
                    });
                }

                // Disable path on Gen 8+: do NOT fall through to Gen 6/7 SetFanCooling on error,
                // and still attempt limit/mode restoration gated on live AC status.
                let disable_res = power_limits::set_fan_full_speed_other(wmi, false);
                let mut final_mode = GameZone::open(wmi)
                    .ok()
                    .and_then(|gz| gz.get_power_mode().ok())
                    .and_then(|(_, m)| m);
                // Restore saved Custom-mode limits before leaving Custom mode so user presets aren't clobbered.
                if !limits.is_empty() && final_mode == Some(PowerMode::Custom) {
                    apply_limits_with_retry(wmi, &limits, &mut applied_limits, &mut failed_limits);
                }
                // Also release GameZone FanCooling boost if it was active
                if let Ok(gz) = GameZone::open(wmi) {
                    let _ = gz.set_fan_full_speed(false);
                    if let Some(prev_mode) = restore_mode_on_disable {
                        let safe_mode =
                            safe_restore_power_mode(prev_mode, telemetry::read_ac_online());
                        if gz.set_power_mode(safe_mode, custom_code).is_ok() {
                            std::thread::sleep(Duration::from_millis(100));
                            final_mode = gz.get_power_mode().ok().and_then(|(_, m)| m);
                        }
                    }
                }
                // On Gen 8+ firmware, clearing CAP_FAN_FULL_SPEED (0x04020000) while staying in Custom
                // Mode leaves the EC FanTable reset/stale until it is written again. Wait briefly and re-apply it.
                let mut curve_warning = None;
                if disable_res.is_ok()
                    && restore_mode_on_disable.is_none()
                    && final_mode == Some(PowerMode::Custom)
                {
                    if let Some((ref curve, ref ladder)) = restore_curve {
                        let eff_encoding = if encoding == FanTableEncoding::Unsupported {
                            fan::read_fan_table_data(wmi)
                                .map(|rows| resolve_custom_fan_config(&rows).1)
                                .unwrap_or(FanTableEncoding::Unsupported)
                        } else {
                            encoding
                        };
                        if eff_encoding != FanTableEncoding::Unsupported {
                            std::thread::sleep(Duration::from_millis(150));
                            if let Err(err) = fan::apply_fan_curve_with_encoding(
                                wmi,
                                curve,
                                ladder,
                                eff_encoding,
                            ) {
                                tracing::warn!(
                                    "Failed to re-apply Custom fan curve after disabling Full Speed: {err}"
                                );
                                curve_warning = Some(err.to_string());
                            }
                        }
                    }
                }
                if let Err(err) = disable_res {
                    return Err(HardwareError::Wmi(err));
                }
                let other_fs = Some(power_limits::get_fan_full_speed_other(wmi).unwrap_or(false));
                let actual = effective_fan_full_speed(final_mode, other_fs, false);
                return Ok(FanFullSpeedResult {
                    full_speed: actual,
                    power_mode: final_mode,
                    applied_limits,
                    failed_limits,
                    curve_warning,
                });
            }

            // Fallback strictly for Gen 6/7 BIOSes without LENOVO_OTHER_METHOD
            let gz = GameZone::open(wmi)?;
            gz.set_fan_full_speed(enabled)?;
            let actual = gz.get_fan_cooling_status().unwrap_or(enabled);
            let final_mode = gz.get_power_mode().ok().and_then(|(_, m)| m);
            Ok(FanFullSpeedResult {
                full_speed: actual,
                power_mode: final_mode,
                applied_limits,
                failed_limits,
                curve_warning: None,
            })
        })
    }

    /// Toggles `LENOVO_GAMEZONE_DATA::SetFanCooling` (Extreme / Dust Cooling boost, independent of 0x04020000).
    pub fn set_fan_cooling_boost(&self, enabled: bool) -> Result<bool, HardwareError> {
        if enabled && !telemetry::read_ac_online() {
            return Err(HardwareError::RequiresAc("Fan Cooling Boost"));
        }
        self.with_wmi(move |wmi| {
            let gz = GameZone::open(wmi)?;
            gz.set_fan_full_speed(enabled)?;
            Ok(gz.get_fan_cooling_status().unwrap_or(enabled))
        })
    }

    /// Reads the live firmware Power Mode (`GetSmartFanMode`) directly from `LENOVO_GAMEZONE_DATA`.
    pub fn get_power_mode_live(&self) -> Result<Option<PowerMode>, HardwareError> {
        self.with_wmi(|wmi| {
            let gz = GameZone::open(wmi)?;
            let (_, mode) = gz.get_power_mode()?;
            Ok(mode)
        })
    }

    /// Reads the live Lenovo AI Engine runtime sub-mode (`GetIntelligentSubMode`: `0` = idle/off, `1..=4` = active).
    pub fn get_intelligent_submode(&self) -> Result<u32, HardwareError> {
        self.with_wmi(|wmi| {
            let gz = GameZone::open(wmi)?;
            Ok(gz.get_intelligent_submode()?)
        })
    }

    /// Writes the Lenovo AI Engine runtime sub-mode (`SetIntelligentSubMode`) directly,
    /// matching Lenovo Legion Toolkit's `AIController.cs` without forcing Power Mode transitions.
    pub fn set_intelligent_submode(&self, submode: u32) -> Result<u32, HardwareError> {
        self.with_wmi(move |wmi| {
            let gz = GameZone::open(wmi)?;
            gz.set_intelligent_submode(submode)?;
            Ok(gz.get_intelligent_submode().unwrap_or(submode))
        })
    }

    /// Reads the firmware game list (`LENOVO_INTELLIGENT_OP_LIST`) used by Lenovo AI Engine.
    pub fn read_intelligent_op_list(&self) -> Vec<gamezone::IntelligentOpEntry> {
        self.with_wmi(|wmi| Ok(gamezone::read_intelligent_op_list(wmi)))
            .unwrap_or_default()
    }

    pub fn apply_custom_fan_curve(
        &self,
        curve: &FanCurve,
        bios_ladder: &[u16; 10],
    ) -> Result<(), HardwareError> {
        if !telemetry::read_ac_online() {
            return Err(HardwareError::RequiresAc("Custom Fan Curve"));
        }
        let custom_code = self.custom_mode_code.load(Ordering::Relaxed);
        let encoding = decode_fan_encoding(self.fan_encoding.load(Ordering::Relaxed));
        let curve = curve.clone();
        let ladder = *bios_ladder;
        self.with_wmi(move |wmi| {
            let (effective_custom_code, effective_encoding) =
                if encoding == FanTableEncoding::Unsupported {
                    fan::read_fan_table_data(wmi)
                        .map(|rows| resolve_custom_fan_config(&rows))
                        .unwrap_or((custom_code, FanTableEncoding::Unsupported))
                } else {
                    (custom_code, encoding)
                };
            if effective_encoding == FanTableEncoding::Unsupported {
                return Err(FanError::Validation(
                    tr(
                        "BIOS does not expose supported custom fan tables (mode 255/224 missing or unsupported).",
                        "BIOS-ul nu expune tabele personalizate de ventilatoare suportate (modul 255/224 lipsă sau nesuportat).",
                    )
                    .to_string(),
                )
                .into());
            }
            let gz = GameZone::open(wmi)?;
            if gz.get_power_mode().map(|(_, m)| m).unwrap_or(None) != Some(PowerMode::Custom) {
                gz.set_power_mode(PowerMode::Custom, effective_custom_code)?;
                std::thread::sleep(Duration::from_millis(150));
            }
            // Match LenovoLegionToolkit GodModeControllerV2: make sure FanFullSpeed & cooling boost
            // are off before writing FanTable.
            if wmi
                .first_instance_path(power_limits::CLASS_OTHER_METHOD)
                .is_ok()
            {
                let was_fs = power_limits::get_fan_full_speed_other(wmi).unwrap_or(false);
                let _ = power_limits::set_fan_full_speed_other(wmi, false);
                if was_fs {
                    std::thread::sleep(Duration::from_millis(150));
                }
            }
            let _ = gz.set_fan_full_speed(false);
            fan::apply_fan_curve_with_encoding(wmi, &curve, &ladder, effective_encoding)?;
            Ok(())
        })
    }

    pub fn set_power_limit(&self, spec: &PowerLimitSpec, value: u32) -> Result<u32, HardwareError> {
        if !telemetry::read_ac_online() {
            return Err(HardwareError::RequiresAc(tr(
                "Custom Mode limits",
                "Limitele Custom Mode",
            )));
        }
        let custom_code = self.custom_mode_code.load(Ordering::Relaxed);
        let spec = spec.clone();
        self.with_wmi(move |wmi| {
            let gz = GameZone::open(wmi)?;
            let prev_mode = gz.get_power_mode().map(|(_, m)| m).unwrap_or(None);
            if prev_mode != Some(PowerMode::Custom) {
                gz.set_power_mode(PowerMode::Custom, custom_code)?;
                std::thread::sleep(Duration::from_millis(150));
                if wmi
                    .first_instance_path(power_limits::CLASS_OTHER_METHOD)
                    .is_ok()
                    && power_limits::get_fan_full_speed_other(wmi).unwrap_or(false)
                {
                    let _ = power_limits::set_fan_full_speed_other(wmi, false);
                    let _ = gz.set_fan_full_speed(false);
                }
            }
            let applied = power_limits::set_power_limit(wmi, &spec, value)?;
            Ok(applied)
        })
    }

    /// Atomically applies a complete Custom Mode profile (matching LLT `GodModeControllerV2`):
    /// switches to Custom Mode once, applies all power/temperature limits (gracefully tolerating
    /// GPU limit failures when dGPU is sleeping/disconnected), and optionally applies either
    /// Fan Full Speed or the 10-step custom fan curve.
    pub fn apply_custom_profile(
        &self,
        limits: &[(PowerLimitSpec, u32)],
        curve: Option<&FanCurve>,
        bios_ladder: &[u16; 10],
        fan_full_speed: Option<bool>,
    ) -> Result<CustomProfileApplyResult, HardwareError> {
        if !telemetry::read_ac_online() {
            return Err(HardwareError::RequiresAc(tr(
                "Custom Mode profile",
                "Profilul Custom Mode",
            )));
        }
        let custom_code = self.custom_mode_code.load(Ordering::Relaxed);
        let encoding = decode_fan_encoding(self.fan_encoding.load(Ordering::Relaxed));
        let limits = limits.to_vec();
        let curve = curve.cloned();
        let ladder = *bios_ladder;

        self.with_wmi(move |wmi| {
            let has_other = wmi
                .first_instance_path(power_limits::CLASS_OTHER_METHOD)
                .is_ok();
            let (effective_custom_code, effective_encoding) =
                if encoding == FanTableEncoding::Unsupported && curve.is_some() {
                    fan::read_fan_table_data(wmi)
                        .map(|rows| resolve_custom_fan_config(&rows))
                        .unwrap_or((custom_code, FanTableEncoding::Unsupported))
                } else {
                    (custom_code, encoding)
                };

            let gz = GameZone::open(wmi)?;
            let prev_mode = gz.get_power_mode().map(|(_, m)| m).unwrap_or(None);
            if prev_mode != Some(PowerMode::Custom) {
                gz.set_power_mode(PowerMode::Custom, effective_custom_code)?;
                std::thread::sleep(Duration::from_millis(150));
            }

            let mut applied_limits = Vec::with_capacity(limits.len());
            let mut warnings = Vec::new();
            for (spec, val) in limits {
                match power_limits::set_power_limit(wmi, &spec, val) {
                    Ok(actual) => applied_limits.push((spec.id, actual)),
                    Err(err) => {
                        if power_limits::is_gpu_capability_id(spec.id) {
                            let label = tr("dGPU inactive", "dGPU inactiv");
                            warnings.push(format!("{} ({label}): {}", spec.name, err));
                        } else {
                            warnings.push(format!("{}: {}", spec.name, err));
                        }
                    }
                }
            }

            let clear_full_speed = |warnings: &mut Vec<String>| -> Option<bool> {
                if has_other {
                    match power_limits::set_fan_full_speed_other(wmi, false) {
                        Ok(()) => {
                            let _ = gz.set_fan_full_speed(false);
                            Some(false)
                        }
                        Err(err) => {
                            let prefix = tr("Fan Full Speed (disable)", "Fan Full Speed (oprire)");
                            warnings.push(format!("{prefix}: {err}"));
                            None
                        }
                    }
                } else {
                    match gz.set_fan_full_speed(false) {
                        Ok(()) => Some(false),
                        Err(err) => {
                            let prefix = tr("Fan Full Speed (disable)", "Fan Full Speed (oprire)");
                            warnings.push(format!("{prefix}: {err}"));
                            None
                        }
                    }
                }
            };

            let curve_label = tr("Fan curve", "Curbă ventilatoare");
            let mut final_full_speed = None;
            if let Some(fs) = fan_full_speed {
                if fs {
                    let enable_res = if has_other {
                        power_limits::set_fan_full_speed_other(wmi, true)
                    } else {
                        gz.set_fan_full_speed(true)
                    };
                    if let Err(err) = enable_res {
                        warnings.push(format!("Fan Full Speed: {err}"));
                    } else {
                        final_full_speed = Some(true);
                    }
                } else {
                    let was_fs =
                        has_other && power_limits::get_fan_full_speed_other(wmi).unwrap_or(false);
                    final_full_speed = clear_full_speed(&mut warnings);
                    if let Some(ref c) = curve {
                        if was_fs {
                            std::thread::sleep(Duration::from_millis(150));
                        }
                        if let Err(err) =
                            fan::apply_fan_curve_with_encoding(wmi, c, &ladder, effective_encoding)
                        {
                            warnings.push(format!("{curve_label}: {err}"));
                        }
                    }
                }
            } else if let Some(ref c) = curve {
                let was_fs =
                    has_other && power_limits::get_fan_full_speed_other(wmi).unwrap_or(false);
                final_full_speed = clear_full_speed(&mut warnings);
                if was_fs {
                    std::thread::sleep(Duration::from_millis(150));
                }
                if let Err(err) =
                    fan::apply_fan_curve_with_encoding(wmi, c, &ladder, effective_encoding)
                {
                    warnings.push(format!("{curve_label}: {err}"));
                }
            } else if prev_mode != Some(PowerMode::Custom)
                && has_other
                && power_limits::get_fan_full_speed_other(wmi).unwrap_or(false)
            {
                // Entered Custom mode for a limits-only apply while BIOS NVRAM had stale Full
                // Speed latched: clear it so applying power limits never triggers 5200 RPM.
                final_full_speed = clear_full_speed(&mut warnings);
            }

            // Always read live firmware Full Speed state when not explicitly confirmed so UI
            // never shows Full Speed OFF while CAP_FAN_FULL_SPEED (0x04020000) is active.
            if final_full_speed.is_none() {
                let live_mode = gz
                    .get_power_mode()
                    .ok()
                    .and_then(|(_, m)| m)
                    .or(Some(PowerMode::Custom));
                let other_fs = if has_other {
                    power_limits::get_fan_full_speed_other(wmi).ok()
                } else {
                    None
                };
                let gz_cool = gz.get_fan_cooling_status().unwrap_or(false);
                final_full_speed = Some(effective_fan_full_speed(live_mode, other_fs, gz_cool));
            }

            Ok(CustomProfileApplyResult {
                applied_limits,
                fan_full_speed: final_full_speed,
                warnings,
            })
        })
    }

    pub fn set_overdrive(&self, enabled: bool) -> Result<(), HardwareError> {
        self.with_wmi(move |wmi| {
            let gz = GameZone::open(wmi)?;
            gz.set_overdrive(enabled)?;
            Ok(())
        })
    }

    pub fn set_win_key_lock(&self, locked: bool) -> Result<(), HardwareError> {
        self.with_wmi(move |wmi| {
            let gz = GameZone::open(wmi)?;
            gz.set_win_key_lock(locked)?;
            Ok(())
        })
    }

    pub fn set_touchpad_lock(&self, locked: bool) -> Result<(), HardwareError> {
        self.with_wmi(move |wmi| {
            let gz = GameZone::open(wmi)?;
            gz.set_touchpad_lock(locked)?;
            Ok(())
        })
    }

    pub fn get_gpu_mode_live(&self) -> Result<Option<GpuWorkingMode>, HardwareError> {
        self.with_wmi(|wmi| {
            let gz = GameZone::open(wmi)?;
            Ok(gz.get_gpu_mode())
        })
    }

    /// Sets the Lenovo GPU Working Mode with exact Lenovo Legion Toolkit parity
    /// (never calls `SetGSyncStatus` redundantly; re-reads live BIOS state afterwards).
    pub fn set_gpu_mode(&self, mode: GpuWorkingMode) -> Result<GpuWorkingMode, HardwareError> {
        self.with_wmi(move |wmi| {
            let gz = GameZone::open(wmi)?;
            gz.set_gpu_mode(mode)?;
            Ok(gz.get_gpu_mode().unwrap_or(mode))
        })
    }

    /// Sends Lenovo's ACPI/BIOS dGPU availability handshake (`LENOVO_GAMEZONE_DATA::NotifyDGPUStatus`
    /// with fallback to `LENOVO_OTHER_METHOD::Set_DGPU_Device_Status`), matching LLT `DGPUNotify`.
    /// Returns whether Windows currently reports the dGPU display interface as available.
    pub fn notify_dgpu_status(&self) -> Result<bool, HardwareError> {
        let available = dgpu::is_dgpu_display_interface_available();
        self.with_wmi(move |wmi| {
            let gz_res = GameZone::open(wmi).and_then(|gz| gz.notify_dgpu_status(available));
            if gz_res.is_err() {
                let _ = power_limits::set_dgpu_device_status_other(wmi, available);
            }
            Ok(available)
        })
    }

    /// Re-sends `SetIGPUModeStatus` for `Hybrid-iGPU Only` / `Hybrid-Auto` without touching MUX
    /// (`SetGSyncStatus`), nudging BIOS to re-fire ACPI PCIe hot-eject after booting on battery.
    pub fn retrigger_igpu_mode(&self, mode: GpuWorkingMode) -> Result<(), HardwareError> {
        self.with_wmi(move |wmi| {
            let gz = GameZone::open(wmi)?;
            gz.retrigger_igpu_mode(mode)?;
            Ok(())
        })
    }

    pub fn set_keyboard_backlight(
        &self,
        state: WhiteKeyboardBacklight,
    ) -> Result<WhiteKeyboardBacklight, HardwareError> {
        self.with_wmi(move |wmi| {
            lighting::set_keyboard_backlight(wmi, state)?;
            let read_back = lighting::read_keyboard_backlight(wmi).state.unwrap_or(state);
            Ok(read_back)
        })
    }

    pub fn get_keyboard_backlight_live(&self) -> KeyboardBacklightInfo {
        self.with_wmi(|wmi| Ok(lighting::read_keyboard_backlight(wmi)))
            .unwrap_or_default()
    }

    pub fn get_touchpad_status(&self) -> Result<bool, HardwareError> {
        self.with_wmi(|wmi| {
            let gz = GameZone::open(wmi)?;
            Ok(gz.get_touchpad_status()?)
        })
    }

    pub fn get_touchpad_lock_live(&self) -> Option<bool> {
        self.get_touchpad_status().ok()
    }

    pub fn set_battery_charge_mode(&self, mode: BatteryChargeMode) -> Result<(), HardwareError> {
        energy_drv::set_battery_charge_mode(mode)?;
        Ok(())
    }

    pub fn set_battery_night_charge(&self, enabled: bool) -> Result<(), HardwareError> {
        energy_drv::set_battery_night_charge(enabled)?;
        Ok(())
    }

    /// Reads full device hardware specifications on the MTA WMI worker thread.
    pub fn read_system_specs(&self) -> specs::SystemSpecs {
        self.with_wmi(|_| Ok(specs::read_system_specs()))
            .unwrap_or_default()
    }

    pub fn set_fn_lock(&self, enabled: bool) -> Result<(), HardwareError> {
        energy_drv::set_fn_lock(enabled)?;
        Ok(())
    }

    pub fn set_always_on_usb(&self, mode: AlwaysOnUsbMode) -> Result<(), HardwareError> {
        energy_drv::set_always_on_usb(mode)?;
        Ok(())
    }

    pub fn set_refresh_rate(&self, hz: u32) -> Result<(), HardwareError> {
        display::set_refresh_rate(hz)?;
        Ok(())
    }

    /// Generates a comprehensive, strictly read-only hardware diagnostic report via the WMI worker thread.
    pub fn build_probe_report(&self) -> String {
        let mut out = String::new();
        out.push_str("=== LenovoControl Hardware Probe (Read-Only) ===\n");
        out.push_str(&format!("Elevated (Admin): {}\n", is_elevated()));

        let diag_lines = self.with_wmi(|wmi| {
            let mut lines = String::from("WMI root\\WMI: Connected OK\n");
            if let Err(e) = GameZone::open(wmi) {
                lines.push_str(&format!("  [diag] GameZone::open error: {e}\n"));
            }
            if let Err(e) = fan::read_fan_table_data(wmi) {
                lines.push_str(&format!("  [diag] FanTableData error: {e}\n"));
            }
            if let Err(e) = power_limits::read_power_limits(wmi) {
                lines.push_str(&format!("  [diag] CapabilityData01 error: {e}\n"));
            }
            let dgpu_awake = matches!(
                dgpu::probe_nvidia_pnp(),
                Some(info) if info.power == dgpu::DgpuPnpPower::AwakeD0
            );
            match power_limits::read_gen8_sensors_passive(wmi, dgpu_awake) {
                Ok(s) => {
                    lines.push_str(&format!(
                        "  [diag] Gen8 Sensors (OTHER_METHOD): cpu={:?}C gpu={:?}C fan1={:?}RPM fan2={:?}RPM\n",
                        s.cpu_temp_c, s.gpu_temp_c, s.fan1_rpm, s.fan2_rpm
                    ));
                }
                Err(e) => lines.push_str(&format!("  [diag] Gen8 Sensors error: {e}\n")),
            }
            match power_limits::get_fan_full_speed_other(wmi) {
                Ok(fs) => lines.push_str(&format!("  [diag] FullSpeed (0x04020000): {fs}\n")),
                Err(e) => lines.push_str(&format!("  [diag] FullSpeed (0x04020000) error: {e}\n")),
            }
            let op_list = gamezone::read_intelligent_op_list(wmi);
            lines.push_str(&format!(
                "  [diag] LENOVO_INTELLIGENT_OP_LIST: {} entries\n",
                op_list.len()
            ));
            let live_fan = match fan::get_current_fan_table(wmi, 1, 4)
                .or_else(|_| fan::get_current_fan_table(wmi, 1, 0))
            {
                Ok((f, s)) => format!("  FanTable={f:?}\n  SensorTable={s:?}\n"),
                Err(e) => format!("  Error: {e}\n"),
            };
            Ok((lines, live_fan))
        });

        let live_fan_section = match diag_lines {
            Ok((lines, live_fan)) => {
                out.push_str(&lines);
                live_fan
            }
            Err(e) => {
                out.push_str(&format!("WMI root\\WMI connection FAILED: {e}\n"));
                format!("  Error: {e}\n")
            }
        };

        let snap = self.refresh_all();

        out.push_str("\n--- Machine & Compatibility (Serial Redacted) ---\n");
        out.push_str(&format!(
            "Vendor: {} | Model: {} | Product: {}\n",
            snap.machine.vendor, snap.machine.model_name, snap.machine.product_code
        ));
        out.push_str(&format!(
            "BIOS: {} (prefix={}, rev={:?}) | Generation: {} | Tier: {:?}\n",
            snap.machine.bios_version,
            snap.machine.bios_prefix,
            snap.machine.bios_number,
            snap.machine.generation.label(),
            snap.machine.support_tier
        ));
        if !snap.machine.cpu_brand.is_empty() {
            out.push_str(&format!("CPU: {}\n", snap.machine.cpu_brand));
        }
        out.push_str(&format!(
            "Backends: Sensors={:?} | CustomMode={:?} | FanEncoding={:?} | GameZone={} | OtherMethod={} | EnergyDrv={} | dGPU={} | iGPU={}\n",
            snap.capabilities.sensors_backend,
            snap.capabilities.custom_mode_backend,
            snap.capabilities.fan_encoding,
            snap.capabilities.has_gamezone,
            snap.capabilities.has_other_method,
            snap.capabilities.has_energy_drv,
            snap.capabilities.has_nvidia_dgpu,
            snap.capabilities.has_igpu
        ));

        out.push_str("\n--- GameZone Capabilities ---\n");
        out.push_str(&format!("Version: 0x{:X}\n", snap.gamezone_caps.version));
        out.push_str(&format!(
            "SmartFan: {} (list=0x{:X}, custom_code={})\n",
            snap.gamezone_caps.smart_fan_supported,
            snap.gamezone_caps.smart_fan_support_list,
            snap.gamezone_caps.custom_mode_code
        ));
        out.push_str(&format!(
            "FanCooling (FullSpeed): {} | FanCount: {} | MaxSpeed: {} RPM\n",
            snap.gamezone_caps.fan_cooling_supported,
            snap.gamezone_caps.fan_count,
            snap.gamezone_caps.fan_max_speed
        ));
        out.push_str(&format!(
            "GSync: {} | iGPU Mode: {} | OverDrive: {} | WinKey: {} | Touchpad: {}\n",
            snap.gamezone_caps.gsync_supported,
            snap.gamezone_caps.igpu_mode_supported,
            snap.gamezone_caps.overdrive_supported,
            snap.gamezone_caps.win_key_supported,
            snap.gamezone_caps.touchpad_supported
        ));
        out.push_str(&format!(
            "KeyboardFeatureList: 0x{:X} | dGPU HWId: '{}'\n",
            snap.gamezone_caps.keyboard_feature_list, snap.gamezone_caps.dgpu_hw_id
        ));

        out.push_str("\n--- GameZone Current State ---\n");
        out.push_str(&format!(
            "PowerMode: {:?} (raw={}) | FullSpeed(0x0402): {} | FanCoolingBoost: {} | AI SubMode: {}\n",
            snap.gamezone_state.power_mode,
            snap.gamezone_state.raw_smart_fan_mode,
            snap.gamezone_state.fan_full_speed,
            snap.gamezone_state.fan_cooling_boost,
            snap.gamezone_state.intelligent_submode
        ));
        out.push_str(&format!(
            "CPU Temp: {} C | GPU Temp: {} C | Fan1: {} RPM | Fan2: {} RPM\n",
            snap.gamezone_state.cpu_temp_c,
            snap.gamezone_state.gpu_temp_c,
            snap.gamezone_state.fan1_rpm,
            snap.gamezone_state.fan2_rpm
        ));
        out.push_str(&format!(
            "GPU Mode: {:?} | Overdrive: {} | WinKeyLock: {} | TouchpadLock: {}\n",
            snap.gamezone_state.gpu_mode,
            snap.gamezone_state.overdrive,
            snap.gamezone_state.win_key_locked,
            snap.gamezone_state.touchpad_locked
        ));

        out.push_str(&format!(
            "\n--- Fan Table Data ({} rows) ---\n",
            snap.fan_tables.len()
        ));
        for r in &snap.fan_tables {
            out.push_str(&format!(
                "  Mode={:3} Fan={} Sensor={} Range={}..{} (step={}, up={}..{}) RPM={:?} Temp={:?}\n",
                r.mode,
                r.fan_id,
                r.sensor_id,
                r.min_rpm,
                r.max_rpm,
                r.rpm_step,
                r.start_only_upward,
                r.end_only_upward,
                r.fan_speeds,
                r.sensor_temps
            ));
        }

        out.push_str("\n--- Live Fan_Get_Table(Fan=1, Sensor=4) ---\n");
        out.push_str(&live_fan_section);

        out.push_str(&format!(
            "\n--- Power Limits (CAPABILITY_DATA_01: {} tunable items) ---\n",
            snap.power_limits.len()
        ));
        for p in &snap.power_limits {
            let q = snap
                .bios_mode_presets
                .quiet
                .get(&p.id)
                .map(|v| format!("{v}{}", p.unit))
                .unwrap_or_else(|| "-".into());
            let b = snap
                .bios_mode_presets
                .balanced
                .get(&p.id)
                .map(|v| format!("{v}{}", p.unit))
                .unwrap_or_else(|| "-".into());
            let pf = snap
                .bios_mode_presets
                .performance
                .get(&p.id)
                .map(|v| format!("{v}{}", p.unit))
                .unwrap_or_else(|| "-".into());
            out.push_str(&format!(
                "  [0x{:08X}] {}: current={}{} (min={}, max={}, step={}, def={} | BIOS Q={}, B={}, P={})\n",
                p.id, p.name, p.current_value, p.unit, p.min, p.max, p.step, p.default_value, q, b, pf
            ));
        }

        out.push_str(&format!(
            "\n--- Capability Flags (CAPABILITY_DATA_00: {} items) ---\n",
            snap.capability_flags.len()
        ));
        for f in &snap.capability_flags {
            out.push_str(&format!(
                "  [0x{:08X}] {} cap={} default={}\n",
                f.id, f.name, f.capability, f.default_value
            ));
        }

        out.push_str("\n--- EnergyDrv (\\\\.\\EnergyDrv / ACPIVPC) ---\n");
        out.push_str(&format!(
            "Available: {} | RawBattery=0x{:08X} ({:?}) | RawSettings=0x{:08X} (FnLock={:?}, USB={:?})\n",
            snap.energy_state.available,
            snap.energy_state.raw_battery_bits,
            snap.energy_state.battery_mode,
            snap.energy_state.raw_settings_bits,
            snap.energy_state.fn_lock,
            snap.energy_state.always_on_usb
        ));

        out.push_str("\n--- White Keyboard Backlight ---\n");
        out.push_str(&format!(
            "Supported: {} | Backend: {} | State: {:?}\n",
            snap.keyboard_backlight.supported,
            if snap.keyboard_backlight.uses_wmi {
                "LENOVO_LIGHTING_METHOD"
            } else {
                "EnergyDrv (0x83102144)"
            },
            snap.keyboard_backlight.state
        ));

        out.push_str("\n--- Display ---\n");
        out.push_str(&format!(
            "{}x{} @ {} Hz | Supported: {:?}\n",
            snap.display.width,
            snap.display.height,
            snap.display.current_hz,
            snap.display.supported_rates
        ));

        let bat = telemetry::read_battery_telemetry();
        out.push_str("\n--- Battery Telemetry ---\n");
        out.push_str(&format!(
            "AC: {} | Level: {}% | Charging: {} | Power: {:?} W | Voltage: {:?} V | Health: {:?}% ({:?}/{:?} mWh)\n",
            bat.on_ac,
            bat.percent,
            bat.charging,
            bat.power_watts,
            bat.voltage_v,
            bat.health_percent,
            bat.full_charge_capacity_mwh,
            bat.design_capacity_mwh
        ));

        let dgpu = telemetry::probe_nvml_once();
        out.push_str("\n--- NVIDIA dGPU (PnP + NVML) ---\n");
        out.push_str(&format!(
            "State: {:?} | PnP Present: {} | Active: {} | Processes: {} | Name: {:?} | Temp: {:?} C | Power: {:?} W (limit {:?} W) | Load: {:?}%\n",
            dgpu.state,
            dgpu.pnp_present,
            dgpu.active,
            dgpu.processes.len(),
            dgpu.name,
            dgpu.temp_c,
            dgpu.power_watts,
            dgpu.power_limit_watts,
            dgpu.utilization_pct
        ));

        out
    }
}

/// Standalone helper for CLI `--probe`.
pub fn build_probe_report() -> String {
    HardwareController::new().build_probe_report()
}

/// Computes the safe power mode to restore when leaving Full Speed or rolling back on error.
/// Prevents restoring AC-only modes (`Performance` / `Custom`) while on battery (falls back to `Balanced`).
pub fn safe_restore_power_mode(prev_mode: PowerMode, on_ac: bool) -> PowerMode {
    if !on_ac && matches!(prev_mode, PowerMode::Performance | PowerMode::Custom) {
        PowerMode::Balanced
    } else {
        prev_mode
    }
}

/// Computes the effective live `fan_full_speed` state.
/// On Gen 8+ Lenovo BIOSes, `LENOVO_OTHER_METHOD` (`0x04020000`) persists its last Custom-mode
/// flag in NVRAM even after switching to Quiet / Balanced / Performance, where the EC ignores it.
/// Therefore `other_full_speed` is only active while `power_mode == Some(PowerMode::Custom)`.
pub fn effective_fan_full_speed(
    power_mode: Option<PowerMode>,
    other_full_speed: Option<bool>,
    gamezone_cooling: bool,
) -> bool {
    match other_full_speed {
        Some(fs) => (power_mode == Some(PowerMode::Custom) && fs) || gamezone_cooling,
        None => gamezone_cooling,
    }
}

/// Initiates a clean Windows shutdown immediately (used when Cool Shutdown countdown expires).
pub fn trigger_windows_shutdown() {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let shutdown_exe = crate::automation::autostart::system32_exe("shutdown.exe");
    let _ = std::process::Command::new(shutdown_exe)
        .args(["/s", "/t", "0", "/c", "LenovoControl Cool Shutdown"])
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effective_full_speed_ignores_stale_nvram_flag_outside_custom_mode() {
        // Gen 8+ stale 0x04020000=1 while in Balanced/Quiet/Performance must report false
        assert!(!effective_fan_full_speed(
            Some(PowerMode::Balanced),
            Some(true),
            false
        ));
        assert!(!effective_fan_full_speed(
            Some(PowerMode::Performance),
            Some(true),
            false
        ));
        assert!(!effective_fan_full_speed(
            Some(PowerMode::Quiet),
            Some(true),
            false
        ));
        // Active in Custom mode
        assert!(effective_fan_full_speed(
            Some(PowerMode::Custom),
            Some(true),
            false
        ));
        assert!(!effective_fan_full_speed(
            Some(PowerMode::Custom),
            Some(false),
            false
        ));
        // Gen 6/7 (no LENOVO_OTHER_METHOD) uses GameZone cooling flag directly
        assert!(effective_fan_full_speed(
            Some(PowerMode::Balanced),
            None,
            true
        ));
        assert!(!effective_fan_full_speed(
            Some(PowerMode::Balanced),
            None,
            false
        ));
    }

    #[test]
    fn safe_restore_power_mode_gates_ac_only_modes_on_dc() {
        assert_eq!(
            safe_restore_power_mode(PowerMode::Performance, true),
            PowerMode::Performance
        );
        assert_eq!(
            safe_restore_power_mode(PowerMode::Performance, false),
            PowerMode::Balanced
        );
        assert_eq!(
            safe_restore_power_mode(PowerMode::Custom, false),
            PowerMode::Balanced
        );
        assert_eq!(
            safe_restore_power_mode(PowerMode::Quiet, false),
            PowerMode::Quiet
        );
        assert_eq!(
            safe_restore_power_mode(PowerMode::Balanced, false),
            PowerMode::Balanced
        );
    }

    #[test]
    fn record_failed_limit_tracks_non_gpu_only() {
        let cpu = PowerLimitSpec {
            id: 0x0102_FF00,
            name: "CPU SPL".into(),
            unit: "W",
            min: 25,
            max: 75,
            step: 5,
            default_value: 54,
            current_value: 54,
        };
        let gpu = PowerLimitSpec {
            id: 0x0202_FF00,
            name: "GPU cTGP".into(),
            unit: "W",
            min: 55,
            max: 115,
            step: 5,
            default_value: 85,
            current_value: 85,
        };
        let mut failed = Vec::new();
        record_failed_limit(&cpu, &"rejected", &mut failed);
        record_failed_limit(&gpu, &"dGPU sleeping", &mut failed);
        assert_eq!(failed, vec!["CPU SPL".to_string()]);
    }

    #[test]
    fn plan_full_speed_on_mode_switch_prevents_stale_nvram_latches() {
        // Leaving Custom -> non-Custom must clear 0x04020000 before switching modes
        for target in [PowerMode::Quiet, PowerMode::Balanced, PowerMode::Performance] {
            assert_eq!(
                plan_full_speed_on_mode_switch(Some(PowerMode::Custom), target),
                FullSpeedTransitionAction::ClearBeforeLeavingCustom
            );
        }
        // Entering Custom from non-Custom (or unknown) must clear any stale latched 0x04020000
        for prev in [
            None,
            Some(PowerMode::Quiet),
            Some(PowerMode::Balanced),
            Some(PowerMode::Performance),
        ] {
            assert_eq!(
                plan_full_speed_on_mode_switch(prev, PowerMode::Custom),
                FullSpeedTransitionAction::ClearStaleAfterEnteringCustom
            );
        }
        // Re-selecting Custom while already in Custom preserves intentional Full Speed
        assert_eq!(
            plan_full_speed_on_mode_switch(Some(PowerMode::Custom), PowerMode::Custom),
            FullSpeedTransitionAction::None
        );
        // Switching among non-Custom modes does not touch Custom-only 0x04020000
        assert_eq!(
            plan_full_speed_on_mode_switch(Some(PowerMode::Balanced), PowerMode::Quiet),
            FullSpeedTransitionAction::None
        );
        assert_eq!(
            plan_full_speed_on_mode_switch(Some(PowerMode::Quiet), PowerMode::Performance),
            FullSpeedTransitionAction::None
        );
    }
}
