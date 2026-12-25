use serde::{Deserialize, Serialize};

use crate::hardware::wmi_client::{
    filter_wmi_fan_rpm, filter_wmi_flag, filter_wmi_temp_c, WmiClient, WmiError, WmiValue,
};
use crate::i18n::tr;

pub const CLASS_GAMEZONE: &str = "LENOVO_GAMEZONE_DATA";
pub const CLASS_INTELLIGENT_OP_LIST: &str = "LENOVO_INTELLIGENT_OP_LIST";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntelligentOpEntry {
    pub process_name: String,
    pub submode: u32,
}

/// Reads Lenovo's firmware game-optimization table (`LENOVO_INTELLIGENT_OP_LIST`),
/// mapping known game executable names (e.g. `csgo.exe`, `dota2.exe`) to BIOS AI SubMode IDs (`1..=4`).
pub fn read_intelligent_op_list(wmi: &WmiClient) -> Vec<IntelligentOpEntry> {
    let Ok(rows) = wmi.query_class(CLASS_INTELLIGENT_OP_LIST) else {
        return Vec::new();
    };
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for row in rows {
        let mut proc_name: Option<String> = None;
        let mut submode: Option<u32> = None;
        for (k, v) in &row.fields {
            if k.eq_ignore_ascii_case("processname") {
                if let Some(s) = v.as_str() {
                    let trimmed = s.trim();
                    if !trimmed.is_empty() {
                        proc_name = Some(trimmed.to_string());
                    }
                }
            } else if k.eq_ignore_ascii_case("mode") {
                submode = v.as_u32();
            }
        }
        if let (Some(name), Some(mode)) = (proc_name, submode) {
            if filter_wmi_flag(mode) {
                let key = name.to_ascii_lowercase();
                if seen.insert(key) {
                    out.push(IntelligentOpEntry {
                        process_name: name,
                        submode: mode,
                    });
                }
            }
        }
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PowerMode {
    Quiet,
    Balanced,
    Performance,
    Custom,
}

impl PowerMode {
    pub fn from_wmi(val: u32) -> Option<Self> {
        match val {
            1 => Some(Self::Quiet),
            2 => Some(Self::Balanced),
            3 => Some(Self::Performance),
            224 | 255 => Some(Self::Custom),
            _ => None,
        }
    }

    pub fn to_wmi(self, custom_code: u32) -> u32 {
        match self {
            Self::Quiet => 1,
            Self::Balanced => 2,
            Self::Performance => 3,
            Self::Custom => custom_code,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Quiet => "Quiet",
            Self::Balanced => "Balanced",
            Self::Performance => "Performance",
            Self::Custom => "Custom",
        }
    }

    pub fn led_hint(self) -> &'static str {
        match self {
            Self::Quiet => tr("Blue LED", "LED Albastru"),
            Self::Balanced => tr("White LED", "LED Alb"),
            Self::Performance => tr("Red LED", "LED Roșu"),
            Self::Custom => tr("Purple LED", "LED Violet"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum GpuWorkingMode {
    Hybrid,
    HybridIGpuOnly,
    HybridAuto,
    DGpuOnly,
}

impl GpuWorkingMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Hybrid => "Hybrid Mode",
            Self::HybridIGpuOnly => "Hybrid-iGPU Only",
            Self::HybridAuto => "Hybrid-Auto",
            Self::DGpuOnly => "dGPU Only (MUX)",
        }
    }

    pub fn requires_reboot_from(self, current: Self) -> bool {
        (self == Self::DGpuOnly) != (current == Self::DGpuOnly)
    }
}

#[derive(Debug, Clone, Default)]
pub struct GameZoneCapabilities {
    pub version: u32,
    pub smart_fan_supported: bool,
    pub smart_fan_support_list: u32,
    pub custom_mode_code: u32,
    pub fan_cooling_supported: bool,
    pub fan_count: u32,
    pub fan_max_speed: u32,
    pub gsync_supported: bool,
    pub igpu_mode_supported: bool,
    pub overdrive_supported: bool,
    pub win_key_supported: bool,
    pub touchpad_supported: bool,
    pub gpu_oc_supported: bool,
    pub cpu_oc_supported: bool,
    pub bios_oc_supported: bool,
    pub ai_mode_supported: bool,
    pub keyboard_feature_list: u32,
    pub dgpu_hw_id: String,
}

#[derive(Debug, Clone, Default)]
pub struct GameZoneState {
    pub power_mode: Option<PowerMode>,
    pub raw_smart_fan_mode: u32,
    pub fan_full_speed: bool,
    pub fan_cooling_boost: bool,
    pub fan1_rpm: u32,
    pub fan2_rpm: u32,
    pub cpu_temp_c: u32,
    pub gpu_temp_c: u32,
    pub gpu_mode: Option<GpuWorkingMode>,
    pub overdrive: bool,
    pub win_key_locked: bool,
    pub touchpad_locked: bool,
    pub intelligent_submode: u32,
}

pub struct GameZone<'a> {
    wmi: &'a WmiClient,
    path: String,
}

impl<'a> GameZone<'a> {
    pub fn open(wmi: &'a WmiClient) -> Result<Self, WmiError> {
        let path = wmi.first_instance_path(CLASS_GAMEZONE)?;
        Ok(Self { wmi, path })
    }

    fn call_get_u32(&self, method: &str) -> Result<u32, WmiError> {
        let out = self
            .wmi
            .exec_method(CLASS_GAMEZONE, &self.path, method, &[])?;
        out.get_u32("Data")
    }

    fn call_set_u32(&self, method: &str, data: u32) -> Result<(), WmiError> {
        self.wmi.exec_method(
            CLASS_GAMEZONE,
            &self.path,
            method,
            &[("Data", WmiValue::U32(data))],
        )?;
        Ok(())
    }

    pub fn probe_capabilities(&self) -> GameZoneCapabilities {
        let mut caps = GameZoneCapabilities {
            custom_mode_code: 255,
            ..Default::default()
        };

        caps.version = self
            .call_get_u32("GetVersion")
            .ok()
            .filter(|&v| v != u32::MAX)
            .unwrap_or(0);
        caps.smart_fan_supported = self
            .call_get_u32("IsSupportSmartFan")
            .map(filter_wmi_flag)
            .unwrap_or(false);
        caps.smart_fan_support_list = self
            .call_get_u32("GetSmartFanSupportList")
            .ok()
            .filter(|&v| v != u32::MAX)
            .unwrap_or(0);
        caps.fan_cooling_supported = self
            .call_get_u32("IsSupportFanCooling")
            .map(filter_wmi_flag)
            .unwrap_or(false);
        caps.fan_count = self
            .call_get_u32("GetFanCount")
            .ok()
            .filter(|&v| v != u32::MAX && v <= 16)
            .unwrap_or(2);
        caps.fan_max_speed = self
            .call_get_u32("GetFanMaxSpeed")
            .ok()
            .filter(|&v| v > 0 && v <= 15_000)
            .unwrap_or(5200);
        caps.gsync_supported = self
            .call_get_u32("IsSupportGSync")
            .map(filter_wmi_flag)
            .unwrap_or(false);
        caps.igpu_mode_supported = self
            .call_get_u32("IsSupportIGPUMode")
            .map(filter_wmi_flag)
            .unwrap_or(false);
        caps.overdrive_supported = self
            .call_get_u32("IsSupportOD")
            .map(filter_wmi_flag)
            .unwrap_or(false);
        caps.win_key_supported = self
            .call_get_u32("IsSupportDisableWinKey")
            .map(filter_wmi_flag)
            .unwrap_or(false);
        caps.touchpad_supported = self
            .call_get_u32("IsSupportDisableTP")
            .map(filter_wmi_flag)
            .unwrap_or(false);
        caps.gpu_oc_supported = self
            .call_get_u32("IsSupportGpuOC")
            .map(filter_wmi_flag)
            .unwrap_or(false);
        caps.cpu_oc_supported = self
            .call_get_u32("IsSupportCpuOC")
            .map(filter_wmi_flag)
            .unwrap_or(false);
        caps.bios_oc_supported = self
            .call_get_u32("IsBIOSSupportOC")
            .map(filter_wmi_flag)
            .unwrap_or(false);
        caps.ai_mode_supported = self.get_intelligent_submode().is_ok();
        caps.keyboard_feature_list = self
            .call_get_u32("GetKeyboardfeaturelist")
            .ok()
            .filter(|&v| v != u32::MAX)
            .unwrap_or(0);

        if let Ok(out) = self
            .wmi
            .exec_method(CLASS_GAMEZONE, &self.path, "GetDGPUHWId", &[])
        {
            if let Ok(s) = out.get_string("Data") {
                caps.dgpu_hw_id = s;
            }
        }

        caps
    }

    pub fn read_state(&self) -> GameZoneState {
        self.read_state_passive(false)
    }

    /// Reads GameZone state; skips `GetGPUTemp` when `include_gpu_temp == false` so refreshing
    /// hardware state never wakes a sleeping D3Cold RTX 4060 via EC/ACPI thermal polling.
    pub fn read_state_passive(&self, include_gpu_temp: bool) -> GameZoneState {
        let raw_mode = self
            .call_get_u32("GetSmartFanMode")
            .ok()
            .filter(|&v| v != u32::MAX)
            .unwrap_or(0);
        let gpu_mode = self.get_gpu_mode();

        let fan_cooling = self
            .call_get_u32("GetFanCoolingStatus")
            .map(filter_wmi_flag)
            .unwrap_or(false);
        GameZoneState {
            power_mode: PowerMode::from_wmi(raw_mode),
            raw_smart_fan_mode: raw_mode,
            fan_full_speed: fan_cooling,
            fan_cooling_boost: fan_cooling,
            fan1_rpm: self
                .call_get_u32("GetFan1Speed")
                .ok()
                .and_then(filter_wmi_fan_rpm)
                .unwrap_or(0),
            fan2_rpm: self
                .call_get_u32("GetFan2Speed")
                .ok()
                .and_then(filter_wmi_fan_rpm)
                .unwrap_or(0),
            cpu_temp_c: self
                .call_get_u32("GetCPUTemp")
                .ok()
                .and_then(filter_wmi_temp_c)
                .unwrap_or(0),
            gpu_temp_c: if include_gpu_temp {
                self.call_get_u32("GetGPUTemp")
                    .ok()
                    .and_then(filter_wmi_temp_c)
                    .unwrap_or(0)
            } else {
                0
            },
            gpu_mode,
            overdrive: self
                .call_get_u32("GetODStatus")
                .map(filter_wmi_flag)
                .unwrap_or(false),
            win_key_locked: self
                .call_get_u32("GetWinKeyStatus")
                .map(filter_wmi_flag)
                .unwrap_or(false),
            touchpad_locked: self
                .call_get_u32("GetTPStatus")
                .map(filter_wmi_flag)
                .unwrap_or(false),
            intelligent_submode: self.get_intelligent_submode().unwrap_or(0),
        }
    }

    pub fn get_gsync_status(&self) -> Result<u32, WmiError> {
        self.call_get_u32("GetGSyncStatus")
    }

    pub fn get_igpu_mode_status(&self) -> Result<u32, WmiError> {
        self.call_get_u32("GetIGPUModeStatus")
    }

    pub fn get_gpu_mode(&self) -> Option<GpuWorkingMode> {
        let gsync_supported = self
            .call_get_u32("IsSupportGSync")
            .map(filter_wmi_flag)
            .unwrap_or(false);
        let igpu_supported = self
            .call_get_u32("IsSupportIGPUMode")
            .map(filter_wmi_flag)
            .unwrap_or(false);
        if !gsync_supported && !igpu_supported {
            return None;
        }
        let gsync = if gsync_supported {
            self.get_gsync_status().ok().filter(|&v| v != u32::MAX)
        } else {
            None
        };
        let igpu = if igpu_supported {
            self.get_igpu_mode_status().ok().filter(|&v| v != u32::MAX)
        } else {
            None
        };
        decode_gpu_mode(gsync, igpu, gsync_supported, igpu_supported)
    }

    pub fn get_touchpad_status(&self) -> Result<bool, WmiError> {
        let raw = self.call_get_u32("GetTPStatus")?;
        if raw == u32::MAX {
            return Err(WmiError::TypeMismatch(
                "GetTPStatus returned ACPI error sentinel".into(),
            ));
        }
        Ok(filter_wmi_flag(raw))
    }

    /// Sends Lenovo's ACPI/BIOS dGPU presence handshake (`LENOVO_GAMEZONE_DATA::NotifyDGPUStatus`),
    /// matching `LenovoLegionToolkit`'s `DGPUGamezoneNotify.cs`. Required for `Hybrid-iGPU Only`
    /// and `Hybrid-Auto` PCIe hot-eject / reconnect completion!
    pub fn notify_dgpu_status(&self, available: bool) -> Result<(), WmiError> {
        self.wmi.exec_method(
            CLASS_GAMEZONE,
            &self.path,
            "NotifyDGPUStatus",
            &[("status", WmiValue::U32(u32::from(available)))],
        )?;
        Ok(())
    }

    /// Re-sends `SetIGPUModeStatus` for `Hybrid-iGPU Only` (`1`) or `Hybrid-Auto` (`2`) without
    /// touching `SetGSyncStatus` (MUX). Used when booting directly on battery with the dGPU still
    /// enumerated on PCIe so Lenovo BIOS re-fires the ACPI PCIe hot-eject notification.
    pub fn retrigger_igpu_mode(&self, mode: GpuWorkingMode) -> Result<(), WmiError> {
        let target_igpu = match mode {
            GpuWorkingMode::HybridIGpuOnly => 1u32,
            GpuWorkingMode::HybridAuto => 2u32,
            GpuWorkingMode::Hybrid | GpuWorkingMode::DGpuOnly => return Ok(()),
        };
        self.wmi.exec_method(
            CLASS_GAMEZONE,
            &self.path,
            "SetIGPUModeStatus",
            &[("mode", WmiValue::U32(target_igpu))],
        )?;
        Ok(())
    }

    pub fn get_power_mode(&self) -> Result<(u32, Option<PowerMode>), WmiError> {
        let raw = self.call_get_u32("GetSmartFanMode")?;
        Ok((raw, PowerMode::from_wmi(raw)))
    }

    pub fn set_power_mode(&self, mode: PowerMode, custom_code: u32) -> Result<(), WmiError> {
        self.call_set_u32("SetSmartFanMode", mode.to_wmi(custom_code))
    }

    pub fn set_fan_full_speed(&self, enabled: bool) -> Result<(), WmiError> {
        self.call_set_u32("SetFanCooling", u32::from(enabled))
    }

    pub fn get_fan_cooling_status(&self) -> Result<bool, WmiError> {
        let raw = self.call_get_u32("GetFanCoolingStatus")?;
        if raw == u32::MAX {
            return Err(WmiError::TypeMismatch(
                "GetFanCoolingStatus returned ACPI error sentinel".into(),
            ));
        }
        Ok(filter_wmi_flag(raw))
    }

    pub fn get_intelligent_submode(&self) -> Result<u32, WmiError> {
        let raw = self.call_get_u32("GetIntelligentSubMode")?;
        if raw == u32::MAX {
            return Err(WmiError::TypeMismatch(
                "GetIntelligentSubMode returned ACPI error sentinel".into(),
            ));
        }
        Ok(raw)
    }

    pub fn set_intelligent_submode(&self, submode: u32) -> Result<(), WmiError> {
        self.call_set_u32("SetIntelligentSubMode", submode)
    }

    pub fn try_get_telemetry_fast(&self, include_gpu_temp: bool) -> Result<(u32, u32, u32, u32), WmiError> {
        let mut attempted = 0u32;
        let mut failed = 0u32;
        let mut last_err: Option<WmiError> = None;
        let mut call_sensor = |method: &str| -> Result<Option<u32>, WmiError> {
            attempted += 1;
            match self.call_get_u32(method) {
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

        let cpu_temp = call_sensor("GetCPUTemp")?.and_then(filter_wmi_temp_c).unwrap_or(0);
        let gpu_temp = if include_gpu_temp {
            call_sensor("GetGPUTemp")?.and_then(filter_wmi_temp_c).unwrap_or(0)
        } else {
            0
        };
        let fan1 = call_sensor("GetFan1Speed")?.and_then(filter_wmi_fan_rpm).unwrap_or(0);
        let fan2 = call_sensor("GetFan2Speed")?.and_then(filter_wmi_fan_rpm).unwrap_or(0);
        if attempted > 0 && failed == attempted {
            if let Some(err) = last_err {
                return Err(err);
            }
        }
        Ok((cpu_temp, gpu_temp, fan1, fan2))
    }

    pub fn get_telemetry_fast(&self, include_gpu_temp: bool) -> (u32, u32, u32, u32) {
        self.try_get_telemetry_fast(include_gpu_temp)
            .unwrap_or((0, 0, 0, 0))
    }

    pub fn set_overdrive(&self, enabled: bool) -> Result<(), WmiError> {
        self.call_set_u32("SetODStatus", u32::from(enabled))
    }

    pub fn set_win_key_lock(&self, locked: bool) -> Result<(), WmiError> {
        self.call_set_u32("SetWinKeyStatus", u32::from(locked))
    }

    pub fn set_touchpad_lock(&self, locked: bool) -> Result<(), WmiError> {
        self.call_set_u32("SetTPStatus", u32::from(locked))
    }

    /// Exact Lenovo Legion Toolkit `HybridModeFeature.SetStateAsync` parity:
    /// - Only calls `SetGSyncStatus` when `GetGSyncStatus != target` (never resets MUX needlessly).
    /// - Only calls `SetIGPUModeStatus` when `GetIGPUModeStatus != target`.
    pub fn set_gpu_mode(&self, mode: GpuWorkingMode) -> Result<(), WmiError> {
        let (target_gsync, target_igpu) = match mode {
            GpuWorkingMode::Hybrid => (0u32, 0u32),
            GpuWorkingMode::HybridIGpuOnly => (0u32, 1u32),
            GpuWorkingMode::HybridAuto => (0u32, 2u32),
            GpuWorkingMode::DGpuOnly => (1u32, 0u32),
        };

        let cur_gsync = self.get_gsync_status().ok();
        let cur_igpu = self.get_igpu_mode_status().ok();

        let mut gsync_changed = false;
        // Only write SetGSyncStatus when the laptop actually exposes a MUX (cur_gsync is Some)
        // and the current state differs from target — prevents errors on MUX-less IdeaPad/LOQ models.
        if cur_gsync.is_some() && cur_gsync != Some(target_gsync) {
            self.call_set_u32("SetGSyncStatus", target_gsync)?;
            gsync_changed = true;
        }

        if cur_igpu != Some(target_igpu) {
            let res = self.wmi.exec_method(
                CLASS_GAMEZONE,
                &self.path,
                "SetIGPUModeStatus",
                &[("mode", WmiValue::U32(target_igpu))],
            );
            if !gsync_changed {
                res?;
            }
        }
        Ok(())
    }
}

/// Decodes Lenovo GameZone GPU working mode from live `GetGSyncStatus` / `GetIGPUModeStatus`
/// values gated by `IsSupportGSync` / `IsSupportIGPUMode` (returns `None` on iGPU-only models).
pub fn decode_gpu_mode(
    gsync: Option<u32>,
    igpu: Option<u32>,
    gsync_supported: bool,
    igpu_supported: bool,
) -> Option<GpuWorkingMode> {
    if !gsync_supported && !igpu_supported {
        return None;
    }
    let effective_gsync = if gsync_supported { gsync } else { None };
    let effective_igpu = if igpu_supported { igpu } else { None };
    match (effective_gsync, effective_igpu) {
        (Some(1), _) => Some(GpuWorkingMode::DGpuOnly),
        (_, Some(1)) => Some(GpuWorkingMode::HybridIGpuOnly),
        (_, Some(2)) => Some(GpuWorkingMode::HybridAuto),
        (Some(0), _) | (_, Some(0)) => Some(GpuWorkingMode::Hybrid),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn power_mode_mapping() {
        assert_eq!(PowerMode::from_wmi(1), Some(PowerMode::Quiet));
        assert_eq!(PowerMode::from_wmi(2), Some(PowerMode::Balanced));
        assert_eq!(PowerMode::from_wmi(3), Some(PowerMode::Performance));
        assert_eq!(PowerMode::from_wmi(255), Some(PowerMode::Custom));
        assert_eq!(PowerMode::from_wmi(224), Some(PowerMode::Custom));
        assert_eq!(PowerMode::from_wmi(99), None);
    }

    #[test]
    fn gpu_mode_reboot_detection() {
        assert!(GpuWorkingMode::DGpuOnly.requires_reboot_from(GpuWorkingMode::Hybrid));
        assert!(GpuWorkingMode::Hybrid.requires_reboot_from(GpuWorkingMode::DGpuOnly));
        assert!(!GpuWorkingMode::HybridIGpuOnly.requires_reboot_from(GpuWorkingMode::Hybrid));
    }

    #[test]
    fn gpu_mode_decoding_handles_muxless_and_igpu_only() {
        // iGPU-only laptop: neither GSync nor iGPU mode supported -> None (never falsely Hybrid)
        assert_eq!(decode_gpu_mode(Some(0), Some(0), false, false), None);
        // MUX-less laptop with iGPU mode support only
        assert_eq!(
            decode_gpu_mode(None, Some(2), false, true),
            Some(GpuWorkingMode::HybridAuto)
        );
        assert_eq!(
            decode_gpu_mode(Some(1), Some(1), false, true),
            Some(GpuWorkingMode::HybridIGpuOnly)
        );
        // Full MUX + iGPU mode laptop
        assert_eq!(
            decode_gpu_mode(Some(1), Some(0), true, true),
            Some(GpuWorkingMode::DGpuOnly)
        );
        assert_eq!(
            decode_gpu_mode(Some(0), Some(0), true, true),
            Some(GpuWorkingMode::Hybrid)
        );
    }
}
