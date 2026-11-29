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

    /// Short labels for the primary and secondary time-series lines available on this card.
    pub fn graph_series_labels(self) -> (&'static str, &'static str) {
        match self {
            Self::Cpu => ("CPU %", "Temp"),
            Self::IGpu => ("GPU %", "VRAM %"),
            Self::Gpu => ("GPU %", "VRAM %"),
            Self::Fans => ("Fan CPU", "Fan GPU"),
            Self::Battery => ("Nivel %", "Putere W"),
            Self::Ram => ("RAM %", "Swap %"),
            Self::Disk => ("I/O %", "Temp"),
        }
    }
}

/// Which data series a Dashboard card plots when its graph is enabled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum CardGraphMode {
    /// Both primary and secondary series on a dual-line chart.
    #[default]
    Both,
    /// Primary series only.
    PrimaryOnly,
    /// Secondary series only.
    SecondaryOnly,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DashboardCardSlot {
    pub id: DashboardCardId,
    #[serde(default = "default_true")]
    pub visible: bool,
    /// Optional 4px horizontal progress bar (OFF by default for a clean graph-first look).
    #[serde(default)]
    pub show_bar: bool,
    /// Selects primary bar, secondary bar, or dual bars when `show_bar` is enabled.
    #[serde(default = "default_bar_mode")]
    pub bar_mode: CardGraphMode,
    /// Live sparkline chart (ON by default).
    #[serde(default = "default_true")]
    pub show_graph: bool,
    /// Selects primary line, secondary line, or dual-line chart when `show_graph` is enabled.
    #[serde(default)]
    pub graph_mode: CardGraphMode,
}

impl DashboardCardSlot {
    pub fn default_for(id: DashboardCardId) -> Self {
        let graph_mode = match id {
            DashboardCardId::Ram | DashboardCardId::Disk => CardGraphMode::PrimaryOnly,
            _ => CardGraphMode::Both,
        };
        Self {
            id,
            visible: true,
            show_bar: false,
            bar_mode: CardGraphMode::PrimaryOnly,
            show_graph: true,
            graph_mode,
        }
    }
}

pub fn default_dashboard_cards() -> Vec<DashboardCardSlot> {
    DashboardCardId::ALL
        .into_iter()
        .map(DashboardCardSlot::default_for)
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
            self.dashboard_cards
                .insert(pos, DashboardCardSlot::default_for(DashboardCardId::IGpu));
        }
        for id in DashboardCardId::ALL {
            if !self.dashboard_cards.iter().any(|c| c.id == id) {
                self.dashboard_cards
                    .push(DashboardCardSlot::default_for(id));
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AutomationConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Apply the matching AC / Battery rule immediately when LOQControl starts (matches LLT RunOnStartup).
    #[serde(default = "default_true")]
    pub run_on_startup: bool,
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
    #[serde(default)]
    pub fan_full_speed: bool,
}

impl CustomPreset {
    /// Encodes numeric capability IDs (e.g. `0x0102FF00`) as readable canonical hex strings for TOML.
    pub fn encode_limit_id(id: u32) -> String {
        format!("0x{id:08X}")
    }

    /// Parses a stored capability ID key (`"0x0102FF00"` or decimal) back into its `u32` ID.
    pub fn decode_limit_id(key: &str) -> Option<u32> {
        let trimmed = key.trim();
        if let Some(hex) = trimmed
            .strip_prefix("0x")
            .or_else(|| trimmed.strip_prefix("0X"))
        {
            u32::from_str_radix(hex, 16).ok()
        } else {
            trimmed.parse::<u32>().ok()
        }
    }

    pub fn limits_from_id_map(map: &BTreeMap<u32, u32>) -> BTreeMap<String, u32> {
        map.iter()
            .map(|(&id, &val)| (Self::encode_limit_id(id), val))
            .collect()
    }

    pub fn limits_to_id_map(&self) -> BTreeMap<u32, u32> {
        self.power_limits
            .iter()
            .filter_map(|(k, &v)| Self::decode_limit_id(k).map(|id| (id, v)))
            .collect()
    }
}

fn default_true() -> bool {
    true
}

fn default_bar_mode() -> CardGraphMode {
    CardGraphMode::PrimaryOnly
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
        refresh_rate_hz: None,
        overdrive: None,
        keyboard_brightness: None,
        disable_full_speed: true,
    }
}

fn default_on_ac() -> PowerAutomationRule {
    PowerAutomationRule {
        enabled: true,
        power_mode: Some(PowerMode::Balanced),
        refresh_rate_hz: None,
        overdrive: None,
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
            run_on_startup: true,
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
                    fan_full_speed: false,
                },
                CustomPreset {
                    name: "Balanced Cool".to_string(),
                    fan_rpm: [1400, 1700, 1900, 2500, 2700, 2900, 3100, 3500, 4500, 5200],
                    power_limits: BTreeMap::new(),
                    fan_full_speed: false,
                },
                CustomPreset {
                    name: "Aggressive Gaming".to_string(),
                    fan_rpm: [1900, 2200, 2500, 2900, 3300, 3700, 4100, 4500, 5000, 5200],
                    power_limits: BTreeMap::new(),
                    fan_full_speed: false,
                },
            ],
            active_preset: Some("Balanced Cool".to_string()),
            ai_engine_balanced: false,
        }
    }
}

/// Rejects symlinks, junctions, and NTFS reparse points before elevated file writes.
pub fn reject_reparse_point(path: &std::path::Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;

        for candidate in [Some(path), path.parent()].into_iter().flatten() {
            match fs::symlink_metadata(candidate) {
                Ok(meta) => {
                    if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::PermissionDenied,
                            format!(
                                "Refusing elevated write through reparse point: {}",
                                candidate.display()
                            ),
                        ));
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = path;
    }
    Ok(())
}

impl AppConfig {
    pub fn config_path() -> Result<PathBuf, ConfigError> {
        let dirs = ProjectDirs::from("io", "loqcontrol", "LOQControl")
            .ok_or(ConfigError::NoConfigDir)?;
        Ok(dirs.config_dir().join("config.toml"))
    }

    fn legacy_config_path() -> Option<PathBuf> {
        ProjectDirs::from("io", "marco", "LOQControl")
            .map(|dirs| dirs.config_dir().join("config.toml"))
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
        match fs::read_to_string(&path) {
            Ok(content) => Ok(toml::from_str(&content)?),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                if let Some(legacy) = Self::legacy_config_path() {
                    if legacy.exists() {
                        let content = fs::read_to_string(&legacy)?;
                        let parsed: Self = toml::from_str(&content)?;
                        tracing::info!(
                            "Loaded legacy configuration from {} (will migrate on next save)",
                            legacy.display()
                        );
                        return Ok(parsed);
                    }
                }
                Err(ConfigError::Io(err))
            }
            Err(err) => Err(ConfigError::Io(err)),
        }
    }

    /// Inserts or updates a named Custom Mode preset (case-insensitive match) and marks it active.
    pub fn upsert_custom_preset(&mut self, preset: CustomPreset) {
        let target_name = preset.name.trim().to_string();
        if target_name.is_empty() {
            return;
        }
        let mut stored = preset;
        stored.name = target_name.clone();
        if let Some(existing) = self
            .custom_presets
            .iter_mut()
            .find(|p| p.name.eq_ignore_ascii_case(&target_name))
        {
            *existing = stored;
        } else {
            self.custom_presets.push(stored);
        }
        self.active_preset = Some(target_name);
    }

    /// Removes a Custom Mode preset by name and clears `active_preset` if it matched.
    pub fn delete_custom_preset(&mut self, name: &str) -> bool {
        let before = self.custom_presets.len();
        self.custom_presets
            .retain(|p| !p.name.eq_ignore_ascii_case(name));
        let removed = self.custom_presets.len() < before;
        if removed
            && self
                .active_preset
                .as_deref()
                .is_some_and(|a| a.eq_ignore_ascii_case(name))
        {
            self.active_preset = None;
        }
        removed
    }

    pub fn save(&self) -> Result<PathBuf, ConfigError> {
        let path = Self::config_path()?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        reject_reparse_point(&path)?;
        let serialized = toml::to_string_pretty(self)?;
        let pid = std::process::id();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let tmp_path = path.with_file_name(format!("config.{pid}.{nanos}.tmp"));
        reject_reparse_point(&tmp_path)?;
        {
            use std::io::Write;
            let mut f = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp_path)?;
            f.write_all(serialized.as_bytes())?;
            f.sync_all()?;
        }
        if let Err(err) = fs::rename(&tmp_path, &path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(ConfigError::Io(err));
        }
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
        assert!(parsed.automation.run_on_startup);
        assert_eq!(parsed.automation.on_battery.power_mode, Some(PowerMode::Quiet));
        assert_eq!(parsed.automation.on_ac.refresh_rate_hz, None);
        assert_eq!(parsed.automation.on_battery.refresh_rate_hz, None);
        assert_eq!(parsed.custom_presets.len(), 3);

        // Legacy config.toml without `run_on_startup` must default to `true`
        let legacy_auto = "[automation]\nenabled = true\n";
        let legacy_parsed: AppConfig = toml::from_str(legacy_auto).expect("parse legacy");
        assert!(legacy_parsed.automation.run_on_startup);
    }

    #[test]
    fn config_path_uses_loqcontrol_org() {
        let path = AppConfig::config_path().expect("config path");
        let text = path.to_string_lossy().to_ascii_lowercase();
        assert!(text.contains("loqcontrol"), "path={text}");
        assert!(
            !text.contains("\\loqcontrol\\") || !text.contains("\\marco\\loqcontrol\\"),
            "config org must not embed author username: {text}"
        );
    }

    #[test]
    fn custom_preset_limits_encoding_upsert_and_delete() {
        let mut cfg = AppConfig::default();
        let mut ids = BTreeMap::new();
        ids.insert(0x0102_FF00, 45);
        ids.insert(0x0202_FF00, 95);

        let preset = CustomPreset {
            name: "Gaming 45W".into(),
            fan_rpm: [1400, 1700, 2000, 2400, 2800, 3200, 3600, 4200, 4700, 5200],
            power_limits: CustomPreset::limits_from_id_map(&ids),
            fan_full_speed: false,
        };
        assert_eq!(preset.limits_to_id_map(), ids);

        cfg.upsert_custom_preset(preset.clone());
        assert_eq!(cfg.custom_presets.len(), 4);
        assert_eq!(cfg.active_preset.as_deref(), Some("Gaming 45W"));

        // Case-insensitive overwrite updates in-place instead of duplicating
        let mut updated = preset;
        updated.fan_full_speed = true;
        cfg.upsert_custom_preset(updated);
        assert_eq!(cfg.custom_presets.len(), 4);
        assert!(cfg.custom_presets[3].fan_full_speed);

        assert!(cfg.delete_custom_preset("gaming 45w"));
        assert_eq!(cfg.custom_presets.len(), 3);
        assert_eq!(cfg.active_preset, None);
    }

    #[test]
    fn dashboard_card_slot_legacy_toml_defaults_cleanly() {
        let legacy = r#"
id = "Gpu"
visible = true
"#;
        let slot: DashboardCardSlot = toml::from_str(legacy).expect("parse legacy card slot");
        assert_eq!(slot.id, DashboardCardId::Gpu);
        assert!(slot.visible);
        assert!(!slot.show_bar);
        assert_eq!(slot.bar_mode, CardGraphMode::PrimaryOnly);
        assert!(slot.show_graph);
        assert_eq!(slot.graph_mode, CardGraphMode::Both);

        let mut dual = slot;
        dual.show_bar = true;
        dual.bar_mode = CardGraphMode::Both;
        let raw = toml::to_string_pretty(&dual).expect("serialize dual bar slot");
        let parsed: DashboardCardSlot = toml::from_str(&raw).expect("deserialize dual bar slot");
        assert_eq!(parsed, dual);
        assert_eq!(parsed.bar_mode, CardGraphMode::Both);
    }
}
