use std::collections::BTreeMap;

use thiserror::Error;

use crate::hardware::gamezone::PowerMode;
use crate::hardware::wmi_client::{filter_wmi_flag, filter_wmi_temp_c, WmiClient, WmiError, WmiValue};

pub const CLASS_CAPABILITY_00: &str = "LENOVO_CAPABILITY_DATA_00";
pub const CLASS_CAPABILITY_01: &str = "LENOVO_CAPABILITY_DATA_01";
pub const CLASS_OTHER_METHOD: &str = "LENOVO_OTHER_METHOD";

// Lenovo Gen 8 (LOQ 15APH8 / SensorsControllerV3) WMI OtherMethod CapabilityIDs
pub const CAP_FAN_FULL_SPEED: u32 = 0x0402_0000;
pub const CAP_CPU_CURRENT_FAN_SPEED: u32 = 0x0403_0001;
pub const CAP_GPU_CURRENT_FAN_SPEED: u32 = 0x0403_0002;
pub const CAP_CPU_CURRENT_TEMP: u32 = 0x0504_0000;
pub const CAP_GPU_CURRENT_TEMP: u32 = 0x0505_0000;

#[derive(Debug, Error)]
pub enum PowerLimitError {
    #[error("WMI error: {0}")]
    Wmi(#[from] WmiError),
    #[error("Value {value} is outside BIOS bounds [{min}..={max}] for {name}")]
    OutOfRange {
        name: String,
        value: u32,
        min: u32,
        max: u32,
    },
}

#[derive(Debug, Clone)]
pub struct CapabilityFlag {
    pub id: u32,
    pub name: String,
    pub capability: u32,
    pub default_value: u32,
}

#[derive(Debug, Clone)]
pub struct PowerLimitSpec {
    pub id: u32,
    pub name: String,
    pub unit: &'static str,
    pub min: u32,
    pub max: u32,
    pub step: u32,
    pub default_value: u32,
    pub current_value: u32,
}

impl PowerLimitSpec {
    pub fn snap_value(&self, val: u32) -> u32 {
        let hi = self.max.max(self.min);
        let clamped = val.clamp(self.min, hi) as u64;
        let min = self.min as u64;
        let step = self.step.max(1) as u64;
        let offset = clamped.saturating_sub(min);
        let snapped = min.saturating_add(((offset.saturating_add(step / 2)) / step) * step);
        snapped.clamp(min, hi as u64) as u32
    }

    pub fn validate(&self, val: u32) -> Result<u32, PowerLimitError> {
        if val < self.min || val > self.max {
            return Err(PowerLimitError::OutOfRange {
                name: self.name.clone(),
                value: val,
                min: self.min,
                max: self.max,
            });
        }
        Ok(self.snap_value(val))
    }
}

/// Maps Lenovo WMI `LENOVO_CAPABILITY_DATA_01` / `LENOVO_OTHER_METHOD` feature IDs
/// to human-readable labels and units.
/// Format in Lenovo Gen 8+ firmware: `[DeviceID:8][FeatureID:8][ModeID:8][Reserved:8]`
/// where ModeID `0xFF` = Custom mode (or `0x00` = global).
pub fn describe_capability_id(id: u32) -> (String, &'static str) {
    let dev_feat = id >> 16;
    match dev_feat {
        0x0101 => ("CPU Short-Term Power Limit (sPPT / PL2)".into(), "W"),
        0x0102 => ("CPU Long-Term Power Limit (SPL / PL1)".into(), "W"),
        0x0103 => ("CPU Peak Power Limit (fPPT)".into(), "W"),
        0x0104 => ("CPU Temperature Limit".into(), "°C"),
        0x0105 => ("APU sPPT Power Limit".into(), "W"),
        0x0106 => ("CPU Cross-Loading Power Limit".into(), "W"),
        0x0107 => ("CPU PL1 Tau".into(), "s"),
        0x0201 => ("GPU Power Boost (Dynamic Boost)".into(), "W"),
        0x0202 => ("GPU Configurable TGP (cTGP)".into(), "W"),
        0x0203 => ("GPU Temperature Limit".into(), "°C"),
        0x0204 => ("GPU Total Processing Power Target (AC)".into(), "W"),
        0x020B => ("GPU to CPU Dynamic Boost".into(), "W"),
        0x0402 => ("Fan Full Speed".into(), ""),
        0x0403 => ("Fan Current Speed".into(), "RPM"),
        0x0504 => ("CPU Current Temperature".into(), "°C"),
        0x0505 => ("GPU Current Temperature".into(), "°C"),
        _ => (format!("BIOS Feature 0x{id:08X}"), ""),
    }
}

pub fn read_capabilities_00(wmi: &WmiClient) -> Result<Vec<CapabilityFlag>, WmiError> {
    let rows = wmi.query_class(CLASS_CAPABILITY_00)?;
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let id = r.get_u32("IDs").unwrap_or(0);
        let (name, _) = describe_capability_id(id);
        out.push(CapabilityFlag {
            id,
            name,
            capability: r.get_u32("Capability").unwrap_or(0),
            default_value: r.get_u32("DefaultValue").unwrap_or(0),
        });
    }
    Ok(out)
}

/// Per-mode factory BIOS default power/thermal limits read directly from
/// `LENOVO_CAPABILITY_DATA_01` (exact Lenovo Legion Toolkit `GodModeControllerV2` parity).
/// Each map keys by the Custom-mode capability ID (e.g. `0x0102FF00`) -> BIOS default value
/// snapped to the tunable `[min..=max]` range of Custom mode.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BiosModePresets {
    pub quiet: BTreeMap<u32, u32>,
    pub balanced: BTreeMap<u32, u32>,
    pub performance: BTreeMap<u32, u32>,
}

impl BiosModePresets {
    pub fn for_mode(&self, mode: PowerMode) -> Option<&BTreeMap<u32, u32>> {
        match mode {
            PowerMode::Quiet => Some(&self.quiet),
            PowerMode::Balanced => Some(&self.balanced),
            PowerMode::Performance => Some(&self.performance),
            PowerMode::Custom => None,
        }
    }

    pub fn has_any_for_mode(&self, mode: PowerMode) -> bool {
        self.for_mode(mode).is_some_and(|m| !m.is_empty())
    }
}

/// Replaces the `ModeID` byte (`bits 8..15`) of a Lenovo Gen 8 `LENOVO_CAPABILITY_DATA_01` ID,
/// matching `GodModeControllerV2.AdjustCapabilityIdForPowerMode`:
/// - `Quiet`       -> `0x01`
/// - `Balanced`    -> `0x02`
/// - `Performance` -> `0x03`
/// - `Custom`      -> `0xFF`
pub fn adjust_capability_id_for_mode(capability_id: u32, mode: PowerMode) -> u32 {
    let mode_byte: u32 = match mode {
        PowerMode::Quiet => 0x01,
        PowerMode::Balanced => 0x02,
        PowerMode::Performance => 0x03,
        PowerMode::Custom => 0xFF,
    };
    (capability_id & 0xFFFF_00FF) | (mode_byte << 8)
}

/// Returns `true` for GPU capability IDs (`DeviceID == 0x02`) whose WMI writes are allowed to
/// fail gracefully when the discrete GPU is sleeping or disconnected (`Hybrid-iGPU Only`).
pub fn is_gpu_capability_id(id: u32) -> bool {
    ((id >> 24) & 0xFF) == 0x02
}

/// Pure helper extracting per-mode BIOS preset defaults (`Quiet`, `Balanced`, `Performance`)
/// from a raw `(IDs -> DefaultValue)` map read out of `LENOVO_CAPABILITY_DATA_01`.
pub fn extract_bios_mode_presets(
    specs: &[PowerLimitSpec],
    raw_defaults: &BTreeMap<u32, u32>,
) -> BiosModePresets {
    let mut presets = BiosModePresets::default();
    for spec in specs {
        for mode in [PowerMode::Quiet, PowerMode::Balanced, PowerMode::Performance] {
            let mode_id = adjust_capability_id_for_mode(spec.id, mode);
            if let Some(&raw_val) = raw_defaults.get(&mode_id) {
                let snapped = spec.snap_value(raw_val);
                match mode {
                    PowerMode::Quiet => {
                        presets.quiet.insert(spec.id, snapped);
                    }
                    PowerMode::Balanced => {
                        presets.balanced.insert(spec.id, snapped);
                    }
                    PowerMode::Performance => {
                        presets.performance.insert(spec.id, snapped);
                    }
                    PowerMode::Custom => {}
                }
            }
        }
    }
    presets
}

pub fn read_power_limits(wmi: &WmiClient) -> Result<Vec<PowerLimitSpec>, WmiError> {
    Ok(read_power_limits_and_presets(wmi, false)?.0)
}

/// Reads both the Custom-mode tunable power/temperature limits AND the real BIOS default values
/// for Quiet (`0x01`), Balanced (`0x02`), and Performance (`0x03`) in a single WMI pass.
/// When `dgpu_awake == false`, skips `GetFeatureValue` for GPU capability IDs (`0x02xx`) so
/// refreshing hardware state never wakes a sleeping D3Cold NVIDIA dGPU.
pub fn read_power_limits_and_presets(
    wmi: &WmiClient,
    dgpu_awake: bool,
) -> Result<(Vec<PowerLimitSpec>, BiosModePresets), WmiError> {
    let rows = wmi.query_class(CLASS_CAPABILITY_01)?;
    let other_path = wmi.first_instance_path(CLASS_OTHER_METHOD).ok();
    let mut specs = Vec::new();
    let mut raw_defaults = BTreeMap::new();

    for r in &rows {
        let id = r.get_u32("IDs").unwrap_or(0);
        if id == 0 {
            continue;
        }
        if let Ok(def_val) = r.get_u32("DefaultValue") {
            raw_defaults.insert(id, def_val);
        }
    }

    for r in rows {
        let id = r.get_u32("IDs").unwrap_or(0);
        let cap = r.get_u32("Capability").unwrap_or(0);
        // Bit 0 or non-zero capability indicates feature is supported/writable (reject -1 sentinel)
        if id == 0 || !filter_wmi_flag(cap) {
            continue;
        }
        // Only expose Custom-mode (0xFF00) or mode-agnostic (0x0000) tunable ranges
        let mode_byte = (id >> 8) & 0xFF;
        if mode_byte != 0xFF && mode_byte != 0x00 {
            continue;
        }
        let min = r.get_u32("MinValue").unwrap_or(0);
        let max = r.get_u32("MaxValue").unwrap_or(0);
        if min == u32::MAX || max == u32::MAX || max <= min {
            continue;
        }
        let step = r.get_u32("Step").unwrap_or(1).max(1);
        let default_value = r.get_u32("DefaultValue").unwrap_or(min).clamp(min, max);
        let masked_id = id & 0xFFFF_00FF;
        let current_value = if !dgpu_awake && is_gpu_capability_id(id) {
            default_value
        } else {
            other_path
                .as_deref()
                .and_then(|p| {
                    get_feature_value(wmi, p, masked_id)
                        .or_else(|_| get_feature_value(wmi, p, id))
                        .ok()
                })
                .filter(|&v| v >= min && v <= max)
                .unwrap_or(default_value)
        };

        let (name, unit) = describe_capability_id(id);
        specs.push(PowerLimitSpec {
            id,
            name,
            unit,
            min,
            max,
            step,
            default_value,
            current_value,
        });
    }

    specs.sort_by_key(|s| s.id);
    let presets = extract_bios_mode_presets(&specs, &raw_defaults);
    Ok((specs, presets))
}

pub fn get_feature_value(wmi: &WmiClient, instance_path: &str, id: u32) -> Result<u32, WmiError> {
    let out = wmi.exec_method(
        CLASS_OTHER_METHOD,
        instance_path,
        "GetFeatureValue",
        &[("IDs", WmiValue::U32(id))],
    )?;
    out.get_u32("value")
}

pub fn set_feature_value(
    wmi: &WmiClient,
    instance_path: &str,
    id: u32,
    value: u32,
) -> Result<(), WmiError> {
    wmi.exec_method(
        CLASS_OTHER_METHOD,
        instance_path,
        "SetFeatureValue",
        &[
            ("IDs", WmiValue::U32(id)),
            ("value", WmiValue::U32(value)),
        ],
    )?;
    Ok(())
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Gen8Sensors {
    pub cpu_temp_c: Option<u32>,
    pub gpu_temp_c: Option<u32>,
    pub fan1_rpm: Option<u32>,
    pub fan2_rpm: Option<u32>,
}

/// Normalizes a Gen 8+ `LENOVO_OTHER_METHOD` fan RPM value, rejecting ACPI error sentinels
/// (`u32::MAX`, `0xFFFF`, or implausible values `> 15_000` RPM).
pub fn norm_gen8_fan_rpm(raw: u32) -> Option<u32> {
    if raw == u32::MAX || raw > 15_000 {
        None
    } else if raw > 0 && raw < 100 {
        // Some BIOS revisions return RPM directly (e.g. 2200), others return RPM/100 (e.g. 22)
        Some(raw * 100)
    } else {
        Some(raw)
    }
}

/// Reads Gen 8 live sensors (CPU temp, optional GPU temp, Fan 1 RPM, Fan 2 RPM) from `LENOVO_OTHER_METHOD`
/// using a cached instance path (avoiding repeated `SELECT * FROM LENOVO_OTHER_METHOD` scans).
/// When `include_gpu_temp == false` (dGPU sleeping in D3Cold or disconnected), skips `CAP_GPU_CURRENT_TEMP`
/// (`0x0505_0000`) so polling never wakes a sleeping NVIDIA dGPU.
///
/// Propagates COM/WMI transport errors immediately, and returns the last error if every attempted
/// sensor call fails, so callers can invalidate `cached_other_path` and reconnect cleanly.
pub fn read_gen8_sensors_cached(
    wmi: &WmiClient,
    other_path: &str,
    include_gpu_temp: bool,
) -> Result<Gen8Sensors, WmiError> {
    let mut attempted = 0u32;
    let mut failed = 0u32;
    let mut last_err: Option<WmiError> = None;

    let mut query_sensor = |cap_id: u32| -> Result<Option<u32>, WmiError> {
        attempted += 1;
        match get_feature_value(wmi, other_path, cap_id) {
            Ok(v) => Ok(Some(v)),
            Err(err) => {
                if err.is_transport_error() {
                    return Err(err);
                }
                failed += 1;
                last_err = Some(err);
                Ok(None)
            }
        }
    };

    let cpu_temp_c = query_sensor(CAP_CPU_CURRENT_TEMP)?.and_then(filter_wmi_temp_c);
    let gpu_temp_c = if include_gpu_temp {
        query_sensor(CAP_GPU_CURRENT_TEMP)?.and_then(filter_wmi_temp_c)
    } else {
        None
    };
    let fan1_rpm = query_sensor(CAP_CPU_CURRENT_FAN_SPEED)?.and_then(norm_gen8_fan_rpm);
    let fan2_rpm = query_sensor(CAP_GPU_CURRENT_FAN_SPEED)?.and_then(norm_gen8_fan_rpm);

    if attempted > 0 && failed == attempted {
        if let Some(err) = last_err {
            return Err(err);
        }
    }

    Ok(Gen8Sensors {
        cpu_temp_c,
        gpu_temp_c,
        fan1_rpm,
        fan2_rpm,
    })
}

/// Reads Gen 8 live sensors (CPU temp, optional GPU temp, Fan 1 RPM, Fan 2 RPM) from `LENOVO_OTHER_METHOD`.
pub fn read_gen8_sensors_passive(
    wmi: &WmiClient,
    include_gpu_temp: bool,
) -> Result<Gen8Sensors, WmiError> {
    let path = wmi.first_instance_path(CLASS_OTHER_METHOD)?;
    read_gen8_sensors_cached(wmi, &path, include_gpu_temp)
}

/// Reads Gen 8 live sensors (CPU temp, GPU temp, Fan 1 RPM, Fan 2 RPM) from `LENOVO_OTHER_METHOD`.
pub fn read_gen8_sensors(wmi: &WmiClient) -> Result<Gen8Sensors, WmiError> {
    read_gen8_sensors_passive(wmi, true)
}

/// Fallback Lenovo `LENOVO_OTHER_METHOD::Set_DGPU_Device_Status(Status)` notification used on
/// newer feature-flags BIOSes when `LENOVO_GAMEZONE_DATA::NotifyDGPUStatus` is unavailable.
pub fn set_dgpu_device_status_other(wmi: &WmiClient, available: bool) -> Result<(), WmiError> {
    let path = wmi.first_instance_path(CLASS_OTHER_METHOD)?;
    wmi.exec_method(
        CLASS_OTHER_METHOD,
        &path,
        "Set_DGPU_Device_Status",
        &[("Status", WmiValue::U32(u32::from(available)))],
    )?;
    Ok(())
}

pub fn get_fan_full_speed_other(wmi: &WmiClient) -> Result<bool, WmiError> {
    let path = wmi.first_instance_path(CLASS_OTHER_METHOD)?;
    let raw = get_feature_value(wmi, &path, CAP_FAN_FULL_SPEED)?;
    if raw == u32::MAX {
        return Err(WmiError::TypeMismatch(
            "CAP_FAN_FULL_SPEED returned ACPI error sentinel".into(),
        ));
    }
    Ok(filter_wmi_flag(raw))
}

pub fn set_fan_full_speed_other(wmi: &WmiClient, enabled: bool) -> Result<(), WmiError> {
    let path = wmi.first_instance_path(CLASS_OTHER_METHOD)?;
    set_feature_value(wmi, &path, CAP_FAN_FULL_SPEED, u32::from(enabled))
}

pub fn set_power_limit(
    wmi: &WmiClient,
    spec: &PowerLimitSpec,
    value: u32,
) -> Result<u32, PowerLimitError> {
    let validated = spec.validate(value)?;
    let path = wmi.first_instance_path(CLASS_OTHER_METHOD)?;
    let masked_id = spec.id & 0xFFFF_00FF;
    if set_feature_value(wmi, &path, masked_id, validated).is_err() {
        set_feature_value(wmi, &path, spec.id, validated)?;
    }
    Ok(validated)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn power_limit_snap_and_bounds() {
        let spec = PowerLimitSpec {
            id: 0x0102FF00,
            name: "CPU SPL".into(),
            unit: "W",
            min: 25,
            max: 65,
            step: 5,
            default_value: 45,
            current_value: 45,
        };
        assert_eq!(spec.validate(47).unwrap(), 45);
        assert_eq!(spec.validate(48).unwrap(), 50);
        assert!(spec.validate(20).is_err());
        assert!(spec.validate(70).is_err());
    }

    #[test]
    fn extracts_bios_quiet_balanced_performance_defaults() {
        let spl = PowerLimitSpec {
            id: 0x0102_FF00,
            name: "CPU SPL".into(),
            unit: "W",
            min: 25,
            max: 75,
            step: 5,
            default_value: 65,
            current_value: 65,
        };
        let gpu_tgp = PowerLimitSpec {
            id: 0x0202_FF00,
            name: "GPU cTGP".into(),
            unit: "W",
            min: 55,
            max: 115,
            step: 5,
            default_value: 95,
            current_value: 95,
        };
        assert_eq!(adjust_capability_id_for_mode(0x0102_FF00, PowerMode::Quiet), 0x0102_0100);
        assert_eq!(adjust_capability_id_for_mode(0x0102_FF00, PowerMode::Balanced), 0x0102_0200);
        assert_eq!(adjust_capability_id_for_mode(0x0102_FF00, PowerMode::Performance), 0x0102_0300);
        assert!(is_gpu_capability_id(0x0202_FF00));
        assert!(!is_gpu_capability_id(0x0102_FF00));

        let mut raw = BTreeMap::new();
        raw.insert(0x0102_0100, 30);
        raw.insert(0x0102_0200, 48); // snaps to 50
        raw.insert(0x0102_0300, 65);
        raw.insert(0x0202_0100, 60);
        raw.insert(0x0202_0200, 85);
        raw.insert(0x0202_0300, 115);

        let presets = extract_bios_mode_presets(&[spl, gpu_tgp], &raw);
        assert_eq!(presets.quiet.get(&0x0102_FF00), Some(&30));
        assert_eq!(presets.balanced.get(&0x0102_FF00), Some(&50));
        assert_eq!(presets.performance.get(&0x0102_FF00), Some(&65));
        assert_eq!(presets.quiet.get(&0x0202_FF00), Some(&60));
        assert_eq!(presets.balanced.get(&0x0202_FF00), Some(&85));
        assert_eq!(presets.performance.get(&0x0202_FF00), Some(&115));
    }

    #[test]
    fn norm_gen8_fan_rpm_scales_and_rejects_sentinels() {
        assert_eq!(norm_gen8_fan_rpm(0), Some(0));
        assert_eq!(norm_gen8_fan_rpm(22), Some(2200));
        assert_eq!(norm_gen8_fan_rpm(2200), Some(2200));
        assert_eq!(norm_gen8_fan_rpm(15_000), Some(15_000));
        assert_eq!(norm_gen8_fan_rpm(15_001), None);
        assert_eq!(norm_gen8_fan_rpm(0xFFFF), None);
        assert_eq!(norm_gen8_fan_rpm(u32::MAX), None);
    }
}
