pub mod ai_engine;
pub mod autostart;

use crate::config::{AutomationConfig, PowerAutomationRule};
use crate::hardware::HardwareController;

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
            Some(("Pe Încărcător (AC)", &cfg.on_ac))
        } else {
            None
        }
    } else if cfg.on_battery.enabled {
        Some(("Pe Baterie (DC)", &cfg.on_battery))
    } else {
        None
    }
}

pub fn apply_power_source_rule(
    cfg: &AutomationConfig,
    hw: &HardwareController,
    on_ac: bool,
) -> Option<AutomationSummary> {
    let (trigger, rule) = select_rule(cfg, on_ac)?;
    let mut actions = Vec::new();
    let mut errors = Vec::new();

    if rule.disable_full_speed {
        match hw.set_fan_full_speed(false) {
            Ok(_) => actions.push("Full Speed -> Oprit".into()),
            Err(e) => errors.push(format!("Full Speed: {e}")),
        }
    }

    if let Some(mode) = rule.power_mode {
        match hw.set_power_mode(mode) {
            Ok(actual) => actions.push(format!("Power Mode -> {}", actual.label())),
            Err(e) => errors.push(format!("Power Mode: {e}")),
        }
    }

    if let Some(hz) = rule.refresh_rate_hz {
        match hw.set_refresh_rate(hz) {
            Ok(()) => actions.push(format!("Refresh Rate -> {hz} Hz")),
            Err(e) => errors.push(format!("Refresh Rate: {e}")),
        }
    }

    if let Some(od) = rule.overdrive {
        match hw.set_overdrive(od) {
            Ok(()) => actions.push(format!("Overdrive -> {}", if od { "Pornit" } else { "Oprit" })),
            Err(e) => errors.push(format!("Overdrive: {e}")),
        }
    }

    if let Some(level) = rule.keyboard_brightness {
        let target = crate::hardware::lighting::WhiteKeyboardBacklight::from_level_index(level);
        match hw.set_keyboard_backlight(target) {
            Ok(actual) => actions.push(format!("Lumină tastatură -> {}", actual.label())),
            Err(e) => errors.push(format!("Tastatură: {e}")),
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
        assert_eq!(label_dc, "Pe Baterie (DC)");
        assert_eq!(rule_dc.power_mode, Some(PowerMode::Quiet));
        assert_eq!(rule_dc.refresh_rate_hz, Some(60));

        let (label_ac, rule_ac) = select_rule(&cfg, true).expect("ac rule");
        assert_eq!(label_ac, "Pe Încărcător (AC)");
        assert_eq!(rule_ac.power_mode, Some(PowerMode::Balanced));
        assert_eq!(rule_ac.refresh_rate_hz, Some(144));

        cfg.enabled = false;
        assert!(select_rule(&cfg, true).is_none());
        assert!(select_rule(&cfg, false).is_none());
    }
}
