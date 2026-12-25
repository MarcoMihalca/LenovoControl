use serde::{Deserialize, Serialize};
use windows::core::PCWSTR;
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::IO::DeviceIoControl;

use crate::hardware::wmi_client::{WmiClient, WmiError, WmiValue};
use crate::i18n::tr;

pub const CLASS_LIGHTING_DATA: &str = "LENOVO_LIGHTING_DATA";
pub const CLASS_LIGHTING_METHOD: &str = "LENOVO_LIGHTING_METHOD";

/// Lenovo `EnergyDrv` IOCTL for white keyboard backlight fallback (`Drivers.IOCTL_ENERGY_KEYBOARD`)
pub const IOCTL_ENERGY_KEYBOARD: u32 = 0x8310_2144;

/// White keyboard backlight states on Lenovo LOQ 15APH8:
/// - In `LENOVO_LIGHTING_METHOD` (Lighting_ID=0, State_Type=0): level `1 = Off`, `2 = Low`, `3 = High`
/// - In `EnergyDrv` (`0x83102144`): read `0x22` -> `0x1 = Off`, `0x3 = Low`, `0x5 = High`;
///   write `0x00023 = Off`, `0x10023 = Low`, `0x20023 = High`
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WhiteKeyboardBacklight {
    Off = 0,
    Low = 1,
    High = 2,
}

impl WhiteKeyboardBacklight {
    pub fn label(self) -> &'static str {
        match self {
            Self::Off => tr("Off", "Oprit"),
            Self::Low => tr("Low", "Redus"),
            Self::High => tr("High", "Ridicat"),
        }
    }

    pub fn next_cycle(self) -> Self {
        match self {
            Self::Off => Self::Low,
            Self::Low => Self::High,
            Self::High => Self::Off,
        }
    }

    pub fn from_level_index(idx: u8) -> Self {
        match idx {
            0 => Self::Off,
            1 => Self::Low,
            _ => Self::High,
        }
    }

    pub fn to_level_index(self) -> u8 {
        self as u8
    }

    /// Lenovo WMI `LENOVO_LIGHTING_METHOD` uses 1-based brightness levels (1=Off, 2=Low, 3=High).
    pub fn from_wmi_level(level: u8) -> Option<Self> {
        match level {
            1 => Some(Self::Off),
            2 => Some(Self::Low),
            3 => Some(Self::High),
            _ => None,
        }
    }

    pub fn to_wmi_level(self) -> u8 {
        (self as u8) + 1
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct KeyboardBacklightInfo {
    pub supported: bool,
    pub uses_wmi: bool,
    pub state: Option<WhiteKeyboardBacklight>,
}

/// Checks if `LENOVO_LIGHTING_DATA` has the white keyboard backlight entry (`Lighting_Id=0, Lighting_Type=0, Control_Interface=1`).
pub fn has_wmi_white_keyboard(wmi: &WmiClient) -> bool {
    wmi.query_class(CLASS_LIGHTING_DATA)
        .map(|rows| {
            rows.iter().any(|r| {
                r.get_u8("Lighting_Id").ok() == Some(0)
                    && r.get_u8("Lighting_Type").ok() == Some(0)
                    && r.get_u8("Control_Interface").ok() == Some(1)
            })
        })
        .unwrap_or(false)
}

/// Resolves the `LENOVO_LIGHTING_METHOD` WMI instance path once when WMI white keyboard
/// lighting is supported, avoiding repeated `LENOVO_LIGHTING_DATA` table scans during live sync.
pub fn resolve_lighting_method_path(wmi: &WmiClient) -> Option<String> {
    if !has_wmi_white_keyboard(wmi) {
        return None;
    }
    wmi.first_instance_path(CLASS_LIGHTING_METHOD).ok()
}

/// Fast, dGPU-safe keyboard backlight state read for live UI synchronization:
/// uses a cached `LENOVO_LIGHTING_METHOD` instance path (zero `LENOVO_GAMEZONE_DATA` touch)
/// or falls back to the `\\.\EnergyDrv` EC IOCTL (`0x83102144`).
pub fn read_keyboard_backlight_fast(
    wmi: Option<&WmiClient>,
    cached_method_path: Option<&str>,
) -> Option<WhiteKeyboardBacklight> {
    read_keyboard_backlight_fast_checked(wmi, cached_method_path).0
}

/// Same as [`read_keyboard_backlight_fast`], also returning `true` when the cached WMI client
/// hit a transport error so live-sync callers can drop and reconnect it.
pub(crate) fn read_keyboard_backlight_fast_checked(
    wmi: Option<&WmiClient>,
    cached_method_path: Option<&str>,
) -> (Option<WhiteKeyboardBacklight>, bool) {
    let mut transport_err = false;
    if let (Some(client), Some(path)) = (wmi, cached_method_path) {
        match client.exec_method(
            CLASS_LIGHTING_METHOD,
            path,
            "Get_Lighting_Current_Status",
            &[("Lighting_ID", WmiValue::U8(0))],
        ) {
            Ok(out) => {
                let state = out
                    .get_u8("Current_Brightness_Level")
                    .ok()
                    .and_then(WhiteKeyboardBacklight::from_wmi_level);
                return (state, false);
            }
            Err(err) => {
                transport_err = err.is_transport_error();
            }
        }
    }
    (read_keyboard_backlight_driver(), transport_err)
}

pub fn read_keyboard_backlight(wmi: &WmiClient) -> KeyboardBacklightInfo {
    if has_wmi_white_keyboard(wmi) {
        if let Ok(path) = wmi.first_instance_path(CLASS_LIGHTING_METHOD) {
            if let Ok(out) = wmi.exec_method(
                CLASS_LIGHTING_METHOD,
                &path,
                "Get_Lighting_Current_Status",
                &[("Lighting_ID", WmiValue::U8(0))],
            ) {
                let state = out
                    .get_u8("Current_Brightness_Level")
                    .ok()
                    .and_then(WhiteKeyboardBacklight::from_wmi_level);
                return KeyboardBacklightInfo {
                    supported: true,
                    uses_wmi: true,
                    state,
                };
            }
        }
    }

    // Fallback: EnergyDrv IOCTL_ENERGY_KEYBOARD (0x83102144)
    if let Some(state) = read_keyboard_backlight_driver() {
        return KeyboardBacklightInfo {
            supported: true,
            uses_wmi: false,
            state: Some(state),
        };
    }

    KeyboardBacklightInfo::default()
}

pub fn set_keyboard_backlight(
    wmi: &WmiClient,
    state: WhiteKeyboardBacklight,
) -> Result<(), WmiError> {
    if has_wmi_white_keyboard(wmi) {
        let path = wmi.first_instance_path(CLASS_LIGHTING_METHOD)?;
        // Verified from LLT WhiteKeyboardLenovoLightingBacklightFeature:
        // Lighting_ID = 0, Current_State_Type = 0, Current_Brightness_Level = state + 1 (1=Off, 2=Low, 3=High)
        wmi.exec_method(
            CLASS_LIGHTING_METHOD,
            &path,
            "Set_Lighting_Current_Status",
            &[
                ("Lighting_ID", WmiValue::U8(0)),
                ("Current_State_Type", WmiValue::U8(0)),
                ("Current_Brightness_Level", WmiValue::U8(state.to_wmi_level())),
            ],
        )?;
        return Ok(());
    }

    if set_keyboard_backlight_driver(state) {
        return Ok(());
    }

    Err(WmiError::NotFound(
        "White keyboard backlight interface not available".into(),
    ))
}

fn send_keyboard_ioctl(input: u32) -> Option<u32> {
    let wide: Vec<u16> = r"\\.\EnergyDrv"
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
        .ok()?;

        let in_buf = input.to_le_bytes();
        let mut out_buf = [0u8; 4];
        let mut returned = 0u32;
        let ok = DeviceIoControl(
            handle,
            IOCTL_ENERGY_KEYBOARD,
            Some(in_buf.as_ptr().cast()),
            in_buf.len() as u32,
            Some(out_buf.as_mut_ptr().cast()),
            out_buf.len() as u32,
            Some(&mut returned),
            None,
        )
        .is_ok();
        let _ = CloseHandle(handle);
        if ok && returned >= 4 {
            Some(u32::from_le_bytes(out_buf))
        } else {
            None
        }
    }
}

fn read_keyboard_backlight_driver() -> Option<WhiteKeyboardBacklight> {
    let sup = send_keyboard_ioctl(0x1)?;
    if (sup >> 1) != 0x2 {
        return None;
    }
    let raw = send_keyboard_ioctl(0x22)?;
    match raw {
        0x1 => Some(WhiteKeyboardBacklight::Off),
        0x3 => Some(WhiteKeyboardBacklight::Low),
        0x5 => Some(WhiteKeyboardBacklight::High),
        _ => None,
    }
}

fn set_keyboard_backlight_driver(state: WhiteKeyboardBacklight) -> bool {
    let cmd = match state {
        WhiteKeyboardBacklight::Off => 0x00023,
        WhiteKeyboardBacklight::Low => 0x10023,
        WhiteKeyboardBacklight::High => 0x20023,
    };
    send_keyboard_ioctl(cmd).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn white_keyboard_wmi_level_mapping() {
        assert_eq!(WhiteKeyboardBacklight::from_wmi_level(1), Some(WhiteKeyboardBacklight::Off));
        assert_eq!(WhiteKeyboardBacklight::from_wmi_level(2), Some(WhiteKeyboardBacklight::Low));
        assert_eq!(WhiteKeyboardBacklight::from_wmi_level(3), Some(WhiteKeyboardBacklight::High));
        assert_eq!(WhiteKeyboardBacklight::from_wmi_level(0), None);
        assert_eq!(WhiteKeyboardBacklight::from_wmi_level(4), None);
        assert_eq!(WhiteKeyboardBacklight::from_wmi_level(255), None);
        assert_eq!(WhiteKeyboardBacklight::Off.to_wmi_level(), 1);
        assert_eq!(WhiteKeyboardBacklight::Low.to_wmi_level(), 2);
        assert_eq!(WhiteKeyboardBacklight::High.to_wmi_level(), 3);
        assert!(matches!(WhiteKeyboardBacklight::Off.label(), "Off" | "Oprit"));
        assert!(matches!(WhiteKeyboardBacklight::Low.label(), "Low" | "Redus"));
        assert!(matches!(WhiteKeyboardBacklight::High.label(), "High" | "Ridicat"));
    }
}
