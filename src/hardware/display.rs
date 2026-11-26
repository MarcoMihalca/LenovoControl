use std::collections::BTreeSet;
use std::mem::size_of;

use thiserror::Error;
use windows::core::PCWSTR;
use windows::Win32::Graphics::Gdi::{
    ChangeDisplaySettingsExW, EnumDisplaySettingsW, CDS_TEST, CDS_UPDATEREGISTRY, DEVMODEW,
    DISP_CHANGE_SUCCESSFUL, DM_DISPLAYFREQUENCY, ENUM_CURRENT_SETTINGS,
};

#[derive(Debug, Error)]
pub enum DisplayError {
    #[error("Nu s-au putut citi setările curente de afișaj")]
    EnumFailed,
    #[error("Rata de refresh {0} Hz nu este suportată pentru rezoluția activă")]
    UnsupportedRate(u32),
    #[error("Schimbarea ratei de refresh la {hz} Hz a eșuat (cod Win32: {code})")]
    ApplyFailed { hz: u32, code: i32 },
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DisplayInfo {
    pub width: u32,
    pub height: u32,
    pub current_hz: u32,
    pub supported_rates: Vec<u32>,
}

pub fn get_display_info() -> Result<DisplayInfo, DisplayError> {
    unsafe {
        let mut current = DEVMODEW {
            dmSize: size_of::<DEVMODEW>() as u16,
            ..Default::default()
        };
        if !EnumDisplaySettingsW(PCWSTR::null(), ENUM_CURRENT_SETTINGS, &mut current).as_bool() {
            return Err(DisplayError::EnumFailed);
        }

        let width = current.dmPelsWidth;
        let height = current.dmPelsHeight;
        let current_hz = current.dmDisplayFrequency;

        let mut rates = BTreeSet::new();
        rates.insert(current_hz);

        let mut mode_idx = 0u32;
        loop {
            let mut mode = DEVMODEW {
                dmSize: size_of::<DEVMODEW>() as u16,
                ..Default::default()
            };
            if !EnumDisplaySettingsW(PCWSTR::null(), windows::Win32::Graphics::Gdi::ENUM_DISPLAY_SETTINGS_MODE(mode_idx), &mut mode).as_bool() {
                break;
            }
            if mode.dmPelsWidth == width
                && mode.dmPelsHeight == height
                && mode.dmBitsPerPel == current.dmBitsPerPel
                && mode.dmDisplayFrequency >= 40
            {
                rates.insert(mode.dmDisplayFrequency);
            }
            mode_idx += 1;
        }

        Ok(DisplayInfo {
            width,
            height,
            current_hz,
            supported_rates: rates.into_iter().collect(),
        })
    }
}

pub fn set_refresh_rate(target_hz: u32) -> Result<(), DisplayError> {
    unsafe {
        let mut current = DEVMODEW {
            dmSize: size_of::<DEVMODEW>() as u16,
            ..Default::default()
        };
        if !EnumDisplaySettingsW(PCWSTR::null(), ENUM_CURRENT_SETTINGS, &mut current).as_bool() {
            return Err(DisplayError::EnumFailed);
        }
        if current.dmDisplayFrequency == target_hz {
            return Ok(());
        }

        current.dmDisplayFrequency = target_hz;
        current.dmFields = DM_DISPLAYFREQUENCY;

        // Dry-run test first so we never apply an unsupported mode
        let test_res = ChangeDisplaySettingsExW(
            PCWSTR::null(),
            Some(&current),
            None,
            CDS_TEST,
            None,
        );
        if test_res != DISP_CHANGE_SUCCESSFUL {
            return Err(DisplayError::UnsupportedRate(target_hz));
        }

        let apply_res = ChangeDisplaySettingsExW(
            PCWSTR::null(),
            Some(&current),
            None,
            CDS_UPDATEREGISTRY,
            None,
        );
        if apply_res != DISP_CHANGE_SUCCESSFUL {
            return Err(DisplayError::ApplyFailed {
                hz: target_hz,
                code: apply_res.0,
            });
        }
        Ok(())
    }
}
