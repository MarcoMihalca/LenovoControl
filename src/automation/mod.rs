pub mod ai_engine;
pub mod autostart;
pub mod smart_fn_lock;

use crate::config::{AutomationConfig, PowerAutomationRule};
use crate::hardware::gamezone::PowerMode;
use crate::hardware::{FullHardwareSnapshot, HardwareController};
use crate::i18n::tr;

/// Returns a battery-safe fallback `PowerMode` when the laptop is running on battery (`!on_ac`)
/// but Lenovo BIOS WMI `GetSmartFanMode()` is still stuck reporting an AC-only mode
/// (`Custom` / `Performance`, e.g. after booting on battery following a Cool Shutdown on AC).
pub fn resolve_battery_fallback_power_mode(
    current_mode: Option<PowerMode>,
    on_ac: bool,
    preferred_battery_mode: Option<PowerMode>,
) -> Option<PowerMode> {
    if on_ac {
        return None;
    }
    if matches!(current_mode, Some(PowerMode::Custom | PowerMode::Performance)) {
        let fallback = preferred_battery_mode
            .filter(|m| !matches!(m, PowerMode::Custom | PowerMode::Performance))
            .unwrap_or(PowerMode::Balanced);
        Some(fallback)
    } else {
        None
    }
}

#[derive(Debug, Clone)]
pub struct AutomationSummary {
    pub trigger: &'static str,
    pub actions: Vec<String>,
    pub errors: Vec<String>,
}

pub fn select_rule(
    cfg: &AutomationConfig,
    on_ac: bool,
) -> Option<(&'static str, &PowerAutomationRule)> {
    if !cfg.enabled {
        return None;
    }
    if on_ac {
        if cfg.on_ac.enabled {
            Some((tr("On Charger (AC)", "Pe Încărcător (AC)"), &cfg.on_ac))
        } else {
            None
        }
    } else if cfg.on_battery.enabled {
        Some((tr("On Battery (DC)", "Pe Baterie (DC)"), &cfg.on_battery))
    } else {
        None
    }
}

#[derive(Debug, Clone, Default)]
pub struct AutomationCapabilities {
    pub full_speed_supported: bool,
    pub smart_fan_supported: bool,
    pub overdrive_supported: bool,
    pub keyboard_backlight_supported: bool,
    pub supported_refresh_rates: Vec<u32>,
    pub gpu_mode: Option<crate::hardware::gamezone::GpuWorkingMode>,
}

impl AutomationCapabilities {
    pub fn from_snapshot(snap: &FullHardwareSnapshot) -> Self {
        Self {
            full_speed_supported: snap.capabilities.has_other_method
                || snap.gamezone_caps.fan_cooling_supported,
            smart_fan_supported: snap.gamezone_caps.smart_fan_supported,
            overdrive_supported: snap.gamezone_caps.overdrive_supported,
            keyboard_backlight_supported: snap.keyboard_backlight.supported,
            supported_refresh_rates: snap.display.supported_rates.clone(),
            gpu_mode: snap.gamezone_state.gpu_mode,
        }
    }
}

pub fn apply_power_source_rule(
    cfg: &AutomationConfig,
    hw: &HardwareController,
    snap: &FullHardwareSnapshot,
    on_ac: bool,
) -> Option<AutomationSummary> {
    let caps = AutomationCapabilities::from_snapshot(snap);
    apply_power_source_rule_with_caps(cfg, hw, &caps, on_ac)
}

pub fn apply_power_source_rule_with_caps(
    cfg: &AutomationConfig,
    hw: &HardwareController,
    caps: &AutomationCapabilities,
    on_ac: bool,
) -> Option<AutomationSummary> {
    let (trigger, rule) = select_rule(cfg, on_ac)?;
    let mut actions = Vec::new();
    let mut errors = Vec::new();

    if rule.disable_full_speed && caps.full_speed_supported {
        match hw.set_fan_full_speed(false) {
            Ok(_) => actions.push(tr("Full Speed -> Off", "Full Speed -> Oprit").into()),
            Err(e) => errors.push(format!("Full Speed: {e}")),
        }
    }

    if let Some(mode) = rule.power_mode {
        if caps.smart_fan_supported {
            match hw.set_power_mode(mode) {
                Ok(actual) => actions.push(format!("Power Mode -> {}", actual.label())),
                Err(e) => errors.push(format!("Power Mode: {e}")),
            }
        }
    }

    if let Some(hz) = rule.refresh_rate_hz {
        if caps.supported_refresh_rates.contains(&hz) {
            match hw.set_refresh_rate(hz) {
                Ok(()) => actions.push(format!("Refresh Rate -> {hz} Hz")),
                Err(e) => errors.push(format!("Refresh Rate: {e}")),
            }
        }
    }

    if let Some(od) = rule.overdrive {
        if caps.overdrive_supported {
            match hw.set_overdrive(od) {
                Ok(()) => actions.push(format!(
                    "Overdrive -> {}",
                    if od {
                        tr("On", "Pornit")
                    } else {
                        tr("Off", "Oprit")
                    }
                )),
                Err(e) => errors.push(format!("Overdrive: {e}")),
            }
        }
    }

    if let Some(level) = rule.keyboard_brightness {
        if caps.keyboard_backlight_supported {
            let target = crate::hardware::lighting::WhiteKeyboardBacklight::from_level_index(level);
            match hw.set_keyboard_backlight(target) {
                Ok(actual) => actions.push(format!(
                    "{} -> {}",
                    tr("Keyboard Backlight", "Lumină tastatură"),
                    actual.label()
                )),
                Err(e) => errors.push(format!("{}: {e}", tr("Keyboard", "Tastatură"))),
            }
        }
    }

    Some(AutomationSummary {
        trigger,
        actions,
        errors,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hardware::gamezone::PowerMode;

    #[test]
    fn selects_correct_rule_for_ac_and_battery() {
        let mut cfg = AutomationConfig::default();
        let (label_dc, rule_dc) = select_rule(&cfg, false).expect("dc rule");
        assert!(label_dc.contains("(DC)"));
        assert_eq!(rule_dc.power_mode, Some(PowerMode::Quiet));
        assert_eq!(rule_dc.refresh_rate_hz, None);

        let (label_ac, rule_ac) = select_rule(&cfg, true).expect("ac rule");
        assert!(label_ac.contains("(AC)"));
        assert_eq!(rule_ac.power_mode, Some(PowerMode::Balanced));
        assert_eq!(rule_ac.refresh_rate_hz, None);

        cfg.enabled = false;
        assert!(select_rule(&cfg, true).is_none());
        assert!(select_rule(&cfg, false).is_none());
    }

    #[test]
    fn resolves_battery_fallback_for_stuck_ac_only_bios_modes() {
        // On AC: never override
        assert_eq!(
            resolve_battery_fallback_power_mode(Some(PowerMode::Custom), true, Some(PowerMode::Quiet)),
            None
        );
        // On Battery with Quiet or Balanced already active: never override
        assert_eq!(
            resolve_battery_fallback_power_mode(Some(PowerMode::Quiet), false, Some(PowerMode::Quiet)),
            None
        );
        assert_eq!(
            resolve_battery_fallback_power_mode(Some(PowerMode::Balanced), false, Some(PowerMode::Quiet)),
            None
        );
        // On Battery with BIOS stuck on Custom/Performance: falls back to configured battery mode
        assert_eq!(
            resolve_battery_fallback_power_mode(Some(PowerMode::Custom), false, Some(PowerMode::Quiet)),
            Some(PowerMode::Quiet)
        );
        assert_eq!(
            resolve_battery_fallback_power_mode(Some(PowerMode::Performance), false, None),
            Some(PowerMode::Balanced)
        );
        // Ignores an invalid AC-only preferred mode on battery
        assert_eq!(
            resolve_battery_fallback_power_mode(Some(PowerMode::Custom), false, Some(PowerMode::Custom)),
            Some(PowerMode::Balanced)
        );
    }
}
