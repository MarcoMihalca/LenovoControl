use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::i18n::tr;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::IO::DeviceIoControl;

const ENERGY_DRV_PATH: &str = r"\\.\EnergyDrv";

/// Lenovo ACPIVPC / EnergyDrv IOCTL codes (reverse-engineered in LenovoLegionToolkit)
pub const IOCTL_ENERGY_SETTINGS: u32 = 0x8310_20E8;
pub const IOCTL_ENERGY_BATTERY_CHARGE_MODE: u32 = 0x8310_20F8;
pub const IOCTL_ENERGY_BATTERY_NIGHT_CHARGE: u32 = 0x8310_2150;

// Selectors for IOCTL_ENERGY_BATTERY_NIGHT_CHARGE (Overnight Battery Charging Mode)
const NIGHT_CHARGE_QUERY: u32 = 0x11;
const NIGHT_CHARGE_ON: u32 = 0x8000_0012;
const NIGHT_CHARGE_OFF: u32 = 0x0000_0012;

// Selectors for IOCTL_ENERGY_BATTERY_CHARGE_MODE (GBMD / SBMC)
const BAT_QUERY_STATUS: u32 = 0xFF;
const BAT_CONSERVATION_ON: u32 = 0x03;
const BAT_CONSERVATION_OFF: u32 = 0x05;
const BAT_RAPID_CHARGE_ON: u32 = 0x07;
const BAT_RAPID_CHARGE_OFF: u32 = 0x08;

// Selectors for IOCTL_ENERGY_SETTINGS (HALS / SALS)
const SETTINGS_QUERY: u32 = 0x02;
const FN_LOCK_ON: u32 = 0x0E;
const FN_LOCK_OFF: u32 = 0x0F;
const ALWAYS_ON_USB_OFF_A: u32 = 0x0B;
const ALWAYS_ON_USB_ON_SLEEP: u32 = 0x0A;
const ALWAYS_ON_USB_ON_HIBERNATE_ON: u32 = 0x12;
const ALWAYS_ON_USB_ON_HIBERNATE_OFF: u32 = 0x13;

#[derive(Debug, Error)]
pub enum EnergyDrvError {
    #[error("Could not open \\\\.\\EnergyDrv (requires Lenovo ACPIVPC driver and Administrator privileges): {0}")]
    OpenFailed(windows::core::Error),
    #[error("DeviceIoControl (0x{ioctl:08X}) failed: {err}")]
    IoctlFailed {
        ioctl: u32,
        err: windows::core::Error,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BatteryChargeMode {
    Normal,
    Conservation,
    RapidCharge,
}

impl BatteryChargeMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Normal => tr("Normal (100%)", "Normal (100%)"),
            Self::Conservation => tr("Conservation (~75–80%)", "Conservare (~75–80%)"),
            Self::RapidCharge => tr("Rapid Charge", "Încărcare Rapidă"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AlwaysOnUsbMode {
    Off,
    WhenSleeping,
    WhenSleepingAndHibernating,
}

impl AlwaysOnUsbMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Off => tr("Off", "Oprit"),
            Self::WhenSleeping => tr("When Sleeping", "Activ în Sleep"),
            Self::WhenSleepingAndHibernating => {
                tr("When Sleeping & Shutdown", "Activ în Sleep & Shutdown")
            }
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EnergyDrvState {
    pub available: bool,
    pub raw_battery_bits: u32,
    pub raw_settings_bits: u32,
    pub raw_night_charge_bits: u32,
    pub battery_mode: Option<BatteryChargeMode>,
    pub night_charge_enabled: Option<bool>,
    pub fn_lock: Option<bool>,
    pub always_on_usb: Option<AlwaysOnUsbMode>,
}

struct DriverHandle(HANDLE);

impl Drop for DriverHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

impl DriverHandle {
    fn open() -> Result<Self, EnergyDrvError> {
        let wide: Vec<u16> = ENERGY_DRV_PATH
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        unsafe {
            let handle = CreateFileW(
                PCWSTR(wide.as_ptr()),
                (FILE_GENERIC_READ | FILE_GENERIC_WRITE).0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_FLAGS_AND_ATTRIBUTES(0),
                None,
            )
            .map_err(EnergyDrvError::OpenFailed)?;
            Ok(Self(handle))
        }
    }

    fn ioctl_u32(&self, code: u32, input: u32) -> Result<u32, EnergyDrvError> {
        let in_buf = input.to_le_bytes();
        let mut out_buf = [0u8; 4];
        let mut bytes_returned = 0u32;

        unsafe {
            DeviceIoControl(
                self.0,
                code,
                Some(in_buf.as_ptr().cast()),
                in_buf.len() as u32,
                Some(out_buf.as_mut_ptr().cast()),
                out_buf.len() as u32,
                Some(&mut bytes_returned),
                None,
            )
            .map_err(|err| EnergyDrvError::IoctlFailed { ioctl: code, err })?;
        }
        if bytes_returned < 4 {
            return Err(EnergyDrvError::IoctlFailed {
                ioctl: code,
                // ERROR_INVALID_DATA (13)
                err: windows::core::Error::from_hresult(windows::core::HRESULT::from_win32(13)),
            });
        }
        Ok(u32::from_le_bytes(out_buf))
    }

    fn ioctl_write_u32(&self, code: u32, input: u32) -> Result<(), EnergyDrvError> {
        let in_buf = input.to_le_bytes();
        let mut out_buf = [0u8; 4];
        let mut bytes_returned = 0u32;

        unsafe {
            DeviceIoControl(
                self.0,
                code,
                Some(in_buf.as_ptr().cast()),
                in_buf.len() as u32,
                Some(out_buf.as_mut_ptr().cast()),
                out_buf.len() as u32,
                Some(&mut bytes_returned),
                None,
            )
            .map_err(|err| EnergyDrvError::IoctlFailed { ioctl: code, err })?;
        }
        Ok(())
    }
}

/// Decode Lenovo GBMD raw 32-bit response from `IOCTL_ENERGY_BATTERY_CHARGE_MODE(0xFF)`:
/// - Bit 5 (0x20): Conservation Mode active
/// - Bit 2 (0x04): Rapid Charge active
pub fn decode_battery_charge_mode(raw: u32) -> BatteryChargeMode {
    let conservation = (raw & (1 << 5)) != 0;
    let rapid = (raw & (1 << 2)) != 0;
    if conservation {
        BatteryChargeMode::Conservation
    } else if rapid {
        BatteryChargeMode::RapidCharge
    } else {
        BatteryChargeMode::Normal
    }
}

/// Decode Lenovo HALS raw 32-bit response from `IOCTL_ENERGY_SETTINGS(0x02)`:
/// - Bit 10 (0x0400): Fn Lock enabled
/// - Bit 3  (0x0008): Always-On USB enabled in sleep
/// - Bit 12 (0x1000): Always-On USB enabled when off/hibernating (battery mode)
pub fn decode_fn_lock(raw: u32) -> bool {
    (raw & (1 << 10)) != 0
}

pub fn decode_always_on_usb(raw: u32) -> AlwaysOnUsbMode {
    let sleep_on = (raw & (1 << 3)) != 0;
    let off_on = (raw & (1 << 12)) != 0;
    if !sleep_on {
        AlwaysOnUsbMode::Off
    } else if off_on {
        AlwaysOnUsbMode::WhenSleepingAndHibernating
    } else {
        AlwaysOnUsbMode::WhenSleeping
    }
}

/// Decode `IOCTL_ENERGY_BATTERY_NIGHT_CHARGE(0x11)` response (matches LenovoLegionToolkit):
/// - Bit 0: supported
/// - Bit 4: enabled (Overnight Battery Charging Mode ON)
pub fn decode_night_charge(raw: u32) -> Option<bool> {
    if (raw & 1) != 0 {
        Some((raw & (1 << 4)) != 0)
    } else {
        None
    }
}

pub fn read_energy_state() -> Result<EnergyDrvState, EnergyDrvError> {
    let drv = DriverHandle::open()?;
    let raw_bat_res = drv.ioctl_u32(IOCTL_ENERGY_BATTERY_CHARGE_MODE, BAT_QUERY_STATUS);
    let raw_set_res = drv.ioctl_u32(IOCTL_ENERGY_SETTINGS, SETTINGS_QUERY);
    let raw_night_res = drv.ioctl_u32(IOCTL_ENERGY_BATTERY_NIGHT_CHARGE, NIGHT_CHARGE_QUERY);

    // Fail only if all three independent IOCTLs failed; keep battery/settings/night-charge decoupled.
    if raw_bat_res.is_err() && raw_set_res.is_err() && raw_night_res.is_err() {
        if let Err(err) = raw_bat_res {
            return Err(err);
        }
    }

    Ok(EnergyDrvState {
        available: true,
        raw_battery_bits: raw_bat_res.as_ref().copied().unwrap_or(0),
        raw_settings_bits: raw_set_res.as_ref().copied().unwrap_or(0),
        raw_night_charge_bits: raw_night_res.as_ref().copied().unwrap_or(0),
        battery_mode: raw_bat_res
            .as_ref()
            .ok()
            .map(|&raw| decode_battery_charge_mode(raw)),
        night_charge_enabled: raw_night_res.ok().and_then(decode_night_charge),
        fn_lock: raw_set_res.as_ref().ok().map(|&raw| decode_fn_lock(raw)),
        always_on_usb: raw_set_res
            .as_ref()
            .ok()
            .map(|&raw| decode_always_on_usb(raw)),
    })
}

pub fn set_battery_night_charge(enabled: bool) -> Result<(), EnergyDrvError> {
    let drv = DriverHandle::open()?;
    let cmd = if enabled {
        NIGHT_CHARGE_ON
    } else {
        NIGHT_CHARGE_OFF
    };
    drv.ioctl_write_u32(IOCTL_ENERGY_BATTERY_NIGHT_CHARGE, cmd)
}

pub fn set_battery_charge_mode(target: BatteryChargeMode) -> Result<(), EnergyDrvError> {
    let drv = DriverHandle::open()?;
    // Safely disable mutually exclusive modes before enabling target (matches LLT)
    match target {
        BatteryChargeMode::Normal => {
            let current = drv
                .ioctl_u32(IOCTL_ENERGY_BATTERY_CHARGE_MODE, BAT_QUERY_STATUS)
                .ok()
                .map(decode_battery_charge_mode);
            let res_cons = drv.ioctl_write_u32(IOCTL_ENERGY_BATTERY_CHARGE_MODE, BAT_CONSERVATION_OFF);
            let res_rapid = drv.ioctl_write_u32(IOCTL_ENERGY_BATTERY_CHARGE_MODE, BAT_RAPID_CHARGE_OFF);
            match current {
                Some(BatteryChargeMode::Conservation) => res_cons?,
                Some(BatteryChargeMode::RapidCharge) => res_rapid?,
                _ => {
                    if res_cons.is_err() && res_rapid.is_err() {
                        res_cons?;
                    }
                }
            }
        }
        BatteryChargeMode::Conservation => {
            let _ = drv.ioctl_write_u32(IOCTL_ENERGY_BATTERY_CHARGE_MODE, BAT_RAPID_CHARGE_OFF);
            drv.ioctl_write_u32(IOCTL_ENERGY_BATTERY_CHARGE_MODE, BAT_CONSERVATION_ON)?;
        }
        BatteryChargeMode::RapidCharge => {
            let _ = drv.ioctl_write_u32(IOCTL_ENERGY_BATTERY_CHARGE_MODE, BAT_CONSERVATION_OFF);
            drv.ioctl_write_u32(IOCTL_ENERGY_BATTERY_CHARGE_MODE, BAT_RAPID_CHARGE_ON)?;
        }
    }
    Ok(())
}

pub fn set_fn_lock(enabled: bool) -> Result<(), EnergyDrvError> {
    let drv = DriverHandle::open()?;
    let cmd = if enabled { FN_LOCK_ON } else { FN_LOCK_OFF };
    drv.ioctl_write_u32(IOCTL_ENERGY_SETTINGS, cmd)
}

pub fn set_always_on_usb(mode: AlwaysOnUsbMode) -> Result<(), EnergyDrvError> {
    let drv = DriverHandle::open()?;
    match mode {
        AlwaysOnUsbMode::Off => {
            let _ = drv.ioctl_write_u32(IOCTL_ENERGY_SETTINGS, ALWAYS_ON_USB_ON_HIBERNATE_OFF);
            drv.ioctl_write_u32(IOCTL_ENERGY_SETTINGS, ALWAYS_ON_USB_OFF_A)?;
        }
        AlwaysOnUsbMode::WhenSleeping => {
            drv.ioctl_write_u32(IOCTL_ENERGY_SETTINGS, ALWAYS_ON_USB_ON_SLEEP)?;
            drv.ioctl_write_u32(IOCTL_ENERGY_SETTINGS, ALWAYS_ON_USB_ON_HIBERNATE_OFF)?;
        }
        AlwaysOnUsbMode::WhenSleepingAndHibernating => {
            drv.ioctl_write_u32(IOCTL_ENERGY_SETTINGS, ALWAYS_ON_USB_ON_SLEEP)?;
            drv.ioctl_write_u32(IOCTL_ENERGY_SETTINGS, ALWAYS_ON_USB_ON_HIBERNATE_ON)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn battery_bitmask_decoding() {
        assert_eq!(decode_battery_charge_mode(0x0000_0000), BatteryChargeMode::Normal);
        assert_eq!(decode_battery_charge_mode(0x0082_0200), BatteryChargeMode::Normal);
        assert_eq!(decode_battery_charge_mode(1 << 5), BatteryChargeMode::Conservation);
        assert_eq!(decode_battery_charge_mode(1 << 2), BatteryChargeMode::RapidCharge);
    }

    #[test]
    fn settings_bitmask_decoding() {
        assert!(!decode_fn_lock(0));
        assert!(decode_fn_lock(1 << 10));
        assert_eq!(decode_always_on_usb(0), AlwaysOnUsbMode::Off);
        assert_eq!(decode_always_on_usb(1 << 3), AlwaysOnUsbMode::WhenSleeping);
        assert_eq!(
            decode_always_on_usb((1 << 3) | (1 << 12)),
            AlwaysOnUsbMode::WhenSleepingAndHibernating
        );
        assert_eq!(decode_night_charge(0), None);
        assert_eq!(decode_night_charge(0x01), Some(false));
        assert_eq!(decode_night_charge(0x11), Some(true));
    }
}
