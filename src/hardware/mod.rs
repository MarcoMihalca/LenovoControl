pub mod display;
pub mod energy_drv;
pub mod events;
pub mod fan;
pub mod gamezone;
pub mod lighting;
pub mod power_limits;
pub mod telemetry;
pub mod wmi_client;

use std::mem::size_of;
use std::sync::Mutex;

use thiserror::Error;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

use crate::hardware::display::{DisplayError, DisplayInfo};
use crate::hardware::energy_drv::{AlwaysOnUsbMode, BatteryChargeMode, EnergyDrvError, EnergyDrvState};
use crate::hardware::fan::{FanCurve, FanError, FanTableRow};
use crate::hardware::gamezone::{GameZone, GameZoneCapabilities, GameZoneState, GpuWorkingMode, PowerMode};
use crate::hardware::lighting::LightingZone;
use crate::hardware::power_limits::{CapabilityFlag, PowerLimitError, PowerLimitSpec};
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
}

#[derive(Debug, Clone, Default)]
pub struct FullHardwareSnapshot {
    pub is_elevated: bool,
    pub gamezone_caps: GameZoneCapabilities,
    pub gamezone_state: GameZoneState,
    pub fan_tables: Vec<FanTableRow>,
    pub active_fan_curve: FanCurve,
    pub bios_default_curve: FanCurve,
    pub capability_flags: Vec<CapabilityFlag>,
    pub power_limits: Vec<PowerLimitSpec>,
    pub energy_state: EnergyDrvState,
    pub lighting_zones: Vec<LightingZone>,
    pub display: DisplayInfo,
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

pub struct HardwareController {
    wmi: Mutex<Option<WmiClient>>,
    custom_mode_code: Mutex<u32>,
}

// WmiClient is protected by Mutex and COM initialized with COINIT_MULTITHREADED
unsafe impl Send for HardwareController {}
unsafe impl Sync for HardwareController {}

impl Default for HardwareController {
    fn default() -> Self {
        Self::new()
    }
}

impl HardwareController {
    pub fn new() -> Self {
        let wmi = WmiClient::connect_root_wmi().ok();
        Self {
            wmi: Mutex::new(wmi),
            custom_mode_code: Mutex::new(255),
        }
    }

    fn with_wmi<T>(&self, f: impl FnOnce(&WmiClient) -> Result<T, HardwareError>) -> Result<T, HardwareError> {
        let mut guard = self.wmi.lock().unwrap();
        if guard.is_none() {
            *guard = Some(WmiClient::connect_root_wmi()?);
        }
        let client = guard.as_ref().unwrap();
        f(client)
    }

    pub fn refresh_all(&self) -> FullHardwareSnapshot {
        let mut snap = FullHardwareSnapshot {
            is_elevated: is_elevated(),
            display: display::get_display_info().unwrap_or_default(),
            energy_state: energy_drv::read_energy_state().unwrap_or_default(),
            ..Default::default()
        };

        let _ = self.with_wmi(|wmi| {
            if let Ok(gz) = GameZone::open(wmi) {
                snap.gamezone_caps = gz.probe_capabilities();
                snap.gamezone_state = gz.read_state();
            }
            if let Ok(tables) = fan::read_fan_table_data(wmi) {
                let has_255 = tables.iter().any(|t| t.mode == 255);
                let custom_code = if has_255 { 255 } else { 224 };
                snap.gamezone_caps.custom_mode_code = custom_code;
                *self.custom_mode_code.lock().unwrap() = custom_code;

                let default_curve = FanCurve::from_bios_rows(&tables, custom_code as u16);
                snap.bios_default_curve = default_curve.clone();
                snap.active_fan_curve = default_curve;
                snap.fan_tables = tables;
            }
            snap.capability_flags = power_limits::read_capabilities_00(wmi).unwrap_or_default();
            snap.power_limits = power_limits::read_power_limits(wmi).unwrap_or_default();
            snap.lighting_zones = lighting::read_lighting_zones(wmi).unwrap_or_default();
            Ok(())
        });

        snap
    }

    pub fn set_power_mode(&self, mode: PowerMode) -> Result<(), HardwareError> {
        let custom_code = *self.custom_mode_code.lock().unwrap();
        self.with_wmi(|wmi| {
            let gz = GameZone::open(wmi)?;
            gz.set_power_mode(mode, custom_code)?;
            Ok(())
        })
    }

    pub fn set_fan_full_speed(&self, enabled: bool) -> Result<(), HardwareError> {
        self.with_wmi(|wmi| {
            let gz = GameZone::open(wmi)?;
            gz.set_fan_full_speed(enabled)?;
            Ok(())
        })
    }

    pub fn apply_custom_fan_curve(&self, curve: &FanCurve) -> Result<(), HardwareError> {
        let custom_code = *self.custom_mode_code.lock().unwrap();
        self.with_wmi(|wmi| {
            let gz = GameZone::open(wmi)?;
            // Firmware rule: must be in Custom thermal profile before Fan_Set_Table takes effect
            if gz.get_power_mode().map(|(_, m)| m).unwrap_or(None) != Some(PowerMode::Custom) {
                gz.set_power_mode(PowerMode::Custom, custom_code)?;
            }
            fan::apply_fan_curve(wmi, curve)?;
            Ok(())
        })
    }

    pub fn set_power_limit(&self, spec: &PowerLimitSpec, value: u32) -> Result<u32, HardwareError> {
        let custom_code = *self.custom_mode_code.lock().unwrap();
        self.with_wmi(|wmi| {
            let gz = GameZone::open(wmi)?;
            if gz.get_power_mode().map(|(_, m)| m).unwrap_or(None) != Some(PowerMode::Custom) {
                gz.set_power_mode(PowerMode::Custom, custom_code)?;
            }
            let applied = power_limits::set_power_limit(wmi, spec, value)?;
            Ok(applied)
        })
    }

    pub fn set_overdrive(&self, enabled: bool) -> Result<(), HardwareError> {
        self.with_wmi(|wmi| {
            let gz = GameZone::open(wmi)?;
            gz.set_overdrive(enabled)?;
            Ok(())
        })
    }

    pub fn set_win_key_lock(&self, locked: bool) -> Result<(), HardwareError> {
        self.with_wmi(|wmi| {
            let gz = GameZone::open(wmi)?;
            gz.set_win_key_lock(locked)?;
            Ok(())
        })
    }

    pub fn set_touchpad_lock(&self, locked: bool) -> Result<(), HardwareError> {
        self.with_wmi(|wmi| {
            let gz = GameZone::open(wmi)?;
            gz.set_touchpad_lock(locked)?;
            Ok(())
        })
    }

    pub fn set_gpu_mode(&self, mode: GpuWorkingMode) -> Result<(), HardwareError> {
        self.with_wmi(|wmi| {
            let gz = GameZone::open(wmi)?;
            gz.set_gpu_mode(mode)?;
            Ok(())
        })
    }

    pub fn set_lighting(&self, lighting_id: u8, brightness: u8, state_type: u8) -> Result<(), HardwareError> {
        self.with_wmi(|wmi| {
            lighting::set_lighting_status(wmi, lighting_id, brightness, state_type)?;
            Ok(())
        })
    }

    pub fn set_battery_charge_mode(&self, mode: BatteryChargeMode) -> Result<(), HardwareError> {
        energy_drv::set_battery_charge_mode(mode)?;
        Ok(())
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
}

/// Generates a comprehensive, strictly read-only hardware diagnostic report for LOQ 15APH8.
pub fn build_probe_report() -> String {
    let mut out = String::new();
    out.push_str("=== LOQControl Hardware Probe (Read-Only) ===\n");
    out.push_str(&format!("Elevated (Admin): {}\n", is_elevated()));

    match WmiClient::connect_root_wmi() {
        Ok(wmi) => {
            out.push_str("WMI root\\WMI: Connected OK\n");
            if let Err(e) = GameZone::open(&wmi) {
                out.push_str(&format!("  [diag] GameZone::open error: {e}\n"));
            }
            if let Err(e) = fan::read_fan_table_data(&wmi) {
                out.push_str(&format!("  [diag] FanTableData error: {e}\n"));
            }
            if let Err(e) = power_limits::read_power_limits(&wmi) {
                out.push_str(&format!("  [diag] CapabilityData01 error: {e}\n"));
            }
            if let Err(e) = lighting::read_lighting_zones(&wmi) {
                out.push_str(&format!("  [diag] LightingData error: {e}\n"));
            }
        }
        Err(e) => {
            out.push_str(&format!("WMI root\\WMI connection FAILED: {e}\n"));
        }
    }

    let ctrl = HardwareController::new();
    let snap = ctrl.refresh_all();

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
        "PowerMode: {:?} (raw={}) | FullSpeed: {}\n",
        snap.gamezone_state.power_mode,
        snap.gamezone_state.raw_smart_fan_mode,
        snap.gamezone_state.fan_full_speed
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

    if let Ok(wmi) = WmiClient::connect_root_wmi() {
        out.push_str("\n--- Live Fan_Get_Table(Fan=1, Sensor=4) ---\n");
        match fan::get_current_fan_table(&wmi, 1, 4) {
            Ok((f, s)) => out.push_str(&format!("  FanTable={f:?}\n  SensorTable={s:?}\n")),
            Err(e) => out.push_str(&format!("  Error: {e}\n")),
        }
    }

    out.push_str(&format!(
        "\n--- Power Limits (CAPABILITY_DATA_01: {} tunable items) ---\n",
        snap.power_limits.len()
    ));
    for p in &snap.power_limits {
        out.push_str(&format!(
            "  [0x{:08X}] {}: current={}{} (min={}, max={}, step={}, default={})\n",
            p.id, p.name, p.current_value, p.unit, p.min, p.max, p.step, p.default_value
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

    out.push_str(&format!(
        "\n--- Lighting Zones ({}) ---\n",
        snap.lighting_zones.len()
    ));
    for z in &snap.lighting_zones {
        out.push_str(&format!(
            "  ID={} '{}' type={} iface={} brightness={}/{} state={} (states={})\n",
            z.id,
            z.name,
            z.lighting_type,
            z.control_interface,
            z.current_brightness,
            z.max_brightness,
            z.current_state,
            z.state_type_num
        ));
    }

    out.push_str("\n--- Display ---\n");
    out.push_str(&format!(
        "{}x{} @ {} Hz | Supported: {:?}\n",
        snap.display.width, snap.display.height, snap.display.current_hz, snap.display.supported_rates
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
    out.push_str("\n--- NVIDIA dGPU (NVML) ---\n");
    out.push_str(&format!(
        "Active: {} | Name: {:?} | Temp: {:?} C | Power: {:?} W (limit {:?} W) | Load: {:?}%\n",
        dgpu.active, dgpu.name, dgpu.temp_c, dgpu.power_watts, dgpu.power_limit_watts, dgpu.utilization_pct
    ));

    out
}
