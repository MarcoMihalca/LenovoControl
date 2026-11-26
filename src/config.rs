use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::hardware::gamezone::PowerMode;

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("Failed to determine config directory")]
    NoConfigDir,
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
    #[error("TOML parse error: {0}")]
    Deserialize(#[from] toml::de::Error),
    #[error("TOML serialize error: {0}")]
    Serialize(#[from] toml::ser::Error),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AppConfig {
    #[serde(default)]
    pub ui: UiSettings,
    #[serde(default)]
    pub automation: AutomationConfig,
    #[serde(default)]
    pub custom_presets: Vec<CustomPreset>,
    #[serde(default)]
    pub active_preset: Option<String>,
    #[serde(default)]
    pub ai_engine_balanced: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DashboardCardId {
    Cpu,
    IGpu,
    Gpu,
    Fans,
    Battery,
    Ram,
    Disk,
}

impl DashboardCardId {
    pub const ALL: [Self; 7] = [
        Self::Cpu,
        Self::IGpu,
        Self::Gpu,
        Self::Fans,
        Self::Battery,
        Self::Ram,
        Self::Disk,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Cpu => "Procesor (CPU)",
            Self::IGpu => "Placă Video Integrată (iGPU)",
            Self::Gpu => "Placă Video Dedicată (dGPU)",
            Self::Fans => "Ventilatoare",
            Self::Battery => "Baterie & Alimentare",
            Self::Ram => "Memorie RAM",
            Self::Disk => "Disk & Stocare",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DashboardCardSlot {
    pub id: DashboardCardId,
    #[serde(default = "default_true")]
    pub visible: bool,
}

pub fn default_dashboard_cards() -> Vec<DashboardCardSlot> {
    DashboardCardId::ALL
        .into_iter()
        .map(|id| DashboardCardSlot { id, visible: true })
        .collect()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct UiSettings {
    #[serde(default = "default_true")]
    pub close_to_tray: bool,
    #[serde(default)]
    pub start_minimized: bool,
    #[serde(default)]
    pub startup_power_mode: Option<PowerMode>,
    #[serde(default = "default_cool_shutdown_mins")]
    pub cool_shutdown_minutes: u64,
    #[serde(default = "default_dashboard_cards")]
    pub dashboard_cards: Vec<DashboardCardSlot>,
    #[serde(default = "default_active_interval_ms")]
    pub telemetry_interval_ms: u64,
    #[serde(default = "default_tray_interval_ms")]
    pub tray_telemetry_interval_ms: u64,
}

impl UiSettings {
    /// Returns the configured Cool Shutdown duration clamped to a safe range (1..=60 minutes).
    pub fn cool_shutdown_minutes_clamped(&self) -> u64 {
        self.cool_shutdown_minutes.clamp(1, 60)
    }

    /// Ensures every known `DashboardCardId` is present in `dashboard_cards` (backwards-compat with older config.toml).
    pub fn ensure_all_cards(&mut self) {
        if !self
            .dashboard_cards
            .iter()
            .any(|c| c.id == DashboardCardId::IGpu)
        {
            let pos = self
                .dashboard_cards
                .iter()
                .position(|c| c.id == DashboardCardId::Gpu)
                .unwrap_or(self.dashboard_cards.len());
            self.dashboard_cards.insert(
                pos,
                DashboardCardSlot {
                    id: DashboardCardId::IGpu,
                    visible: true,
                },
            );
        }
        for id in DashboardCardId::ALL {
            if !self.dashboard_cards.iter().any(|c| c.id == id) {
                self.dashboard_cards
                    .push(DashboardCardSlot { id, visible: true });
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AutomationConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_on_battery")]
    pub on_battery: PowerAutomationRule,
    #[serde(default = "default_on_ac")]
    pub on_ac: PowerAutomationRule,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PowerAutomationRule {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub power_mode: Option<PowerMode>,
    #[serde(default)]
    pub refresh_rate_hz: Option<u32>,
    #[serde(default)]
    pub overdrive: Option<bool>,
    #[serde(default)]
    pub keyboard_brightness: Option<u8>,
    #[serde(default)]
    pub disable_full_speed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CustomPreset {
    pub name: String,
    pub fan_rpm: [u16; 10],
    #[serde(default)]
    pub power_limits: BTreeMap<String, u32>,
}

fn default_true() -> bool {
    true
}

fn default_cool_shutdown_mins() -> u64 {
    3
}

fn default_active_interval_ms() -> u64 {
    1000
}

fn default_tray_interval_ms() -> u64 {
    5000
}

fn default_on_battery() -> PowerAutomationRule {
    PowerAutomationRule {
        enabled: true,
        power_mode: Some(PowerMode::Quiet),
        refresh_rate_hz: Some(60),
        overdrive: Some(false),
        keyboard_brightness: Some(0),
        disable_full_speed: true,
    }
}

fn default_on_ac() -> PowerAutomationRule {
    PowerAutomationRule {
        enabled: true,
        power_mode: Some(PowerMode::Balanced),
        refresh_rate_hz: Some(144),
        overdrive: Some(true),
        keyboard_brightness: None,
        disable_full_speed: false,
    }
}

impl Default for UiSettings {
    fn default() -> Self {
        Self {
            close_to_tray: true,
            start_minimized: false,
            startup_power_mode: None,
            cool_shutdown_minutes: default_cool_shutdown_mins(),
            dashboard_cards: default_dashboard_cards(),
            telemetry_interval_ms: default_active_interval_ms(),
            tray_telemetry_interval_ms: default_tray_interval_ms(),
        }
    }
}

impl Default for AutomationConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            on_battery: default_on_battery(),
            on_ac: default_on_ac(),
        }
    }
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            ui: UiSettings::default(),
            automation: AutomationConfig::default(),
            custom_presets: vec![
                CustomPreset {
                    name: "Silent Custom".to_string(),
                    fan_rpm: [0, 1400, 1700, 1900, 2200, 2500, 2900, 3500, 4300, 5200],
                    power_limits: BTreeMap::new(),
                },
                CustomPreset {
                    name: "Balanced Cool".to_string(),
                    fan_rpm: [1400, 1700, 1900, 2500, 2700, 2900, 3100, 3500, 4500, 5200],
                    power_limits: BTreeMap::new(),
                },
                CustomPreset {
                    name: "Aggressive Gaming".to_string(),
                    fan_rpm: [1900, 2200, 2500, 2900, 3300, 3700, 4100, 4500, 5000, 5200],
                    power_limits: BTreeMap::new(),
                },
            ],
            active_preset: Some("Balanced Cool".to_string()),
            ai_engine_balanced: false,
        }
    }
}

impl AppConfig {
    pub fn config_path() -> Result<PathBuf, ConfigError> {
        let dirs = ProjectDirs::from("io", "marco", "LOQControl")
            .ok_or(ConfigError::NoConfigDir)?;
        Ok(dirs.config_dir().join("config.toml"))
    }

    pub fn load_or_default() -> Self {
        match Self::load() {
            Ok(mut cfg) => {
                cfg.ui.ensure_all_cards();
                cfg
            }
            Err(err) => {
                tracing::debug!("Using default config ({err})");
                Self::default()
            }
        }
    }

    pub fn load() -> Result<Self, ConfigError> {
        let path = Self::config_path()?;
        let content = fs::read_to_string(path)?;
        Ok(toml::from_str(&content)?)
    }

    pub fn save(&self) -> Result<PathBuf, ConfigError> {
        let path = Self::config_path()?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let serialized = toml::to_string_pretty(self)?;
        fs::write(&path, serialized)?;
        Ok(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_roundtrip_toml() {
        let cfg = AppConfig::default();
        let raw = toml::to_string_pretty(&cfg).expect("serialize");
        let parsed: AppConfig = toml::from_str(&raw).expect("deserialize");
        assert_eq!(cfg, parsed);
        assert_eq!(parsed.automation.on_battery.power_mode, Some(PowerMode::Quiet));
        assert_eq!(parsed.automation.on_ac.refresh_rate_hz, Some(144));
        assert_eq!(parsed.custom_presets.len(), 3);
    }
}
