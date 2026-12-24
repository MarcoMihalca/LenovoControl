use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::hardware::gamezone::PowerMode;
use crate::i18n::{tr, Language};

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
    #[serde(default = "default_true")]
    pub smart_fn_lock: bool,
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
            Self::Cpu => tr("Processor (CPU)", "Procesor (CPU)"),
            Self::IGpu => tr("Integrated GPU (iGPU)", "Placă Video Integrată (iGPU)"),
            Self::Gpu => tr("Dedicated GPU (dGPU)", "Placă Video Dedicată (dGPU)"),
            Self::Fans => tr("Fans", "Ventilatoare"),
            Self::Battery => tr("Battery & Power", "Baterie & Alimentare"),
            Self::Ram => tr("RAM Memory", "Memorie RAM"),
            Self::Disk => tr("Disk & Storage", "Disk & Stocare"),
        }
    }

    /// Short labels for the primary and secondary time-series lines available on this card.
    pub fn graph_series_labels(self) -> (&'static str, &'static str) {
        match self {
            Self::Cpu => ("CPU %", "Temp"),
            Self::IGpu => ("GPU %", "VRAM %"),
            Self::Gpu => ("GPU %", "VRAM %"),
            Self::Fans => ("Fan CPU", "Fan GPU"),
            Self::Battery => (tr("Level %", "Nivel %"), tr("Power W", "Putere W")),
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
    #[serde(default)]
    pub language: Language,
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
    /// Apply the matching AC / Battery rule immediately when LenovoControl starts (matches LLT RunOnStartup).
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
            language: Language::default(),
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
            smart_fn_lock: true,
        }
    }
}

const REPARSE_POINT_ERR_MSG: &str =
    "Refusing access through a symbolic link, junction, or unsupported reparse point";

/// Returns `true` when `tag` is one of Microsoft's non-name-surrogate Cloud Files filter tags
/// (`IO_REPARSE_TAG_CLOUD` `0x9000001A` through `IO_REPARSE_TAG_CLOUD_F` `0x9000F01A`), such as
/// Windows 11 OneDrive-synced `Desktop` and `Documents` folders.
///
/// Symlinks (`0xA000000C`), mount points / junctions (`0xA0000003`), app-exec links, any
/// name-surrogate tag (bit 29 set), and all non-Microsoft tags return `false`.
pub fn is_cloud_sync_reparse_tag(tag: u32) -> bool {
    const IS_MICROSOFT: u32 = 0x8000_0000;
    const IS_NAME_SURROGATE: u32 = 0x2000_0000;
    const CLOUD_TAG_MASK: u32 = 0xFFFF_0FFF;
    const IO_REPARSE_TAG_CLOUD: u32 = 0x9000_001A;

    (tag & IS_MICROSOFT) != 0
        && (tag & IS_NAME_SURROGATE) == 0
        && (tag & CLOUD_TAG_MASK) == IO_REPARSE_TAG_CLOUD
}

/// Returns `true` when `err` was produced by [`reject_reparse_point`].
pub fn is_reparse_point_error(err: &std::io::Error) -> bool {
    err.kind() == std::io::ErrorKind::PermissionDenied && err.to_string() == REPARSE_POINT_ERR_MSG
}

#[cfg(windows)]
fn read_reparse_tag(path: &std::path::Path) -> Option<u32> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::{FindClose, FindFirstFileW, WIN32_FIND_DATAW};

    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    while matches!(wide.last().copied(), Some(0x005C | 0x002F)) {
        wide.pop();
    }
    if wide.is_empty() || wide.last().copied() == Some(0x003A) {
        // Bare drive specifier (e.g. "C:") — cannot be queried as a reparse point via FindFirstFileW
        return None;
    }
    wide.push(0);

    unsafe {
        let mut data = WIN32_FIND_DATAW::default();
        let handle = FindFirstFileW(PCWSTR(wide.as_ptr()), &mut data).ok()?;
        let _ = FindClose(handle);
        Some(data.dwReserved0)
    }
}

/// Rejects symlinks, junctions, and unsupported NTFS reparse points along the target path and all
/// of its existing ancestors before privileged directory creation or file access.
///
/// Microsoft Cloud Files filter tags (`IO_REPARSE_TAG_CLOUD*`, used by OneDrive Folder Backup on
/// `Desktop` and `Documents`) are explicitly permitted because they are non-name-surrogate tags
/// and cannot redirect writes to another target path.
pub fn reject_reparse_point(path: &std::path::Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;

        for candidate in path.ancestors() {
            if candidate.as_os_str().is_empty() || candidate.parent().is_none() {
                continue;
            }
            match fs::symlink_metadata(candidate) {
                Ok(meta) => {
                    if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
                        let allowed_cloud =
                            read_reparse_tag(candidate).is_some_and(is_cloud_sync_reparse_tag);
                        if !allowed_cloud {
                            return Err(std::io::Error::new(
                                std::io::ErrorKind::PermissionDenied,
                                REPARSE_POINT_ERR_MSG,
                            ));
                        }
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

pub(crate) fn atomic_replace_file(src: &std::path::Path, dst: &std::path::Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows::core::PCWSTR;
        use windows::Win32::Storage::FileSystem::{
            MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
        };

        let src_w: Vec<u16> = src
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let dst_w: Vec<u16> = dst
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        unsafe {
            MoveFileExW(
                PCWSTR(src_w.as_ptr()),
                PCWSTR(dst_w.as_ptr()),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
            .map_err(|e| std::io::Error::other(e.to_string()))
        }
    }
    #[cfg(not(windows))]
    {
        fs::rename(src, dst)
    }
}

/// One-time migration from the legacy `LOQControl` config path to `target`.
///
/// Copies via atomic replace only when `target` does not yet exist and `legacy` exists, passes
/// [`reject_reparse_point`], and deserializes cleanly as [`AppConfig`]. Never deletes or overwrites
/// an existing file.
pub fn migrate_legacy_config_at(legacy: &std::path::Path, target: &std::path::Path) -> bool {
    if target.exists() || !legacy.exists() {
        return false;
    }
    if reject_reparse_point(legacy).is_err() || reject_reparse_point(target).is_err() {
        return false;
    }
    let Ok(raw) = fs::read_to_string(legacy) else {
        return false;
    };
    let Ok(mut parsed) = toml::from_str::<AppConfig>(&raw) else {
        return false;
    };
    parsed.ui.ensure_all_cards();
    parsed.save_to_path(target).is_ok()
}

impl AppConfig {
    pub fn legacy_config_path() -> Result<PathBuf, ConfigError> {
        let dirs = ProjectDirs::from("io", "loqcontrol", "LOQControl")
            .ok_or(ConfigError::NoConfigDir)?;
        Ok(dirs.config_dir().join("config.toml"))
    }

    pub fn config_path() -> Result<PathBuf, ConfigError> {
        let dirs = ProjectDirs::from("io", "lenovocontrol", "LenovoControl")
            .ok_or(ConfigError::NoConfigDir)?;
        Ok(dirs.config_dir().join("config.toml"))
    }

    pub fn load_or_default() -> Self {
        if let (Ok(legacy), Ok(target)) = (Self::legacy_config_path(), Self::config_path()) {
            if migrate_legacy_config_at(&legacy, &target) {
                tracing::info!("Migrated legacy LOQControl config.toml to LenovoControl");
            }
        }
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
        let content = fs::read_to_string(&path)?;
        Ok(toml::from_str(&content)?)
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
        self.save_to_path(&path)?;
        Ok(path)
    }

    fn save_to_path(&self, path: &std::path::Path) -> Result<(), ConfigError> {
        // Validate all existing ancestor directories BEFORE creating any missing directories
        reject_reparse_point(path)?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        reject_reparse_point(path)?;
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
        if let Err(err) = atomic_replace_file(&tmp_path, path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(ConfigError::Io(err));
        }
        Ok(())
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
    fn config_path_uses_lenovocontrol_org() {
        let path = AppConfig::config_path().expect("config path");
        let normalized = path.to_string_lossy().replace('/', "\\").to_ascii_lowercase();
        assert!(
            normalized.ends_with("\\lenovocontrol\\lenovocontrol\\config\\config.toml")
                || normalized.ends_with("\\lenovocontrol\\config.toml"),
            "unexpected config path layout: {normalized}"
        );
        let legacy = AppConfig::legacy_config_path().expect("legacy config path");
        let leg_norm = legacy.to_string_lossy().replace('/', "\\").to_ascii_lowercase();
        assert!(leg_norm.contains("\\loqcontrol\\"), "unexpected legacy layout: {leg_norm}");
    }

    #[test]
    fn cloud_sync_reparse_tag_allowlist() {
        assert!(is_cloud_sync_reparse_tag(0x9000_001A)); // IO_REPARSE_TAG_CLOUD
        assert!(is_cloud_sync_reparse_tag(0x9000_101A)); // IO_REPARSE_TAG_CLOUD_1
        assert!(is_cloud_sync_reparse_tag(0x9000_F01A)); // IO_REPARSE_TAG_CLOUD_F

        assert!(!is_cloud_sync_reparse_tag(0xA000_000C)); // IO_REPARSE_TAG_SYMLINK
        assert!(!is_cloud_sync_reparse_tag(0xA000_0003)); // IO_REPARSE_TAG_MOUNT_POINT
        assert!(!is_cloud_sync_reparse_tag(0x8000_001B)); // IO_REPARSE_TAG_APPEXECLINK
        assert!(!is_cloud_sync_reparse_tag(0xB000_001A)); // name-surrogate bit set
        assert!(!is_cloud_sync_reparse_tag(0x1000_001A)); // non-Microsoft bit
        assert!(!is_cloud_sync_reparse_tag(0x0000_0000));
    }

    #[test]
    fn reject_reparse_point_handles_normal_trailing_slash_and_root() {
        let dir = std::env::temp_dir().join(format!("lenovocontrol_rp_test_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let file = dir.join("sample.toml");
        fs::write(&file, "smart_fn_lock = true\n").expect("write sample");

        assert!(reject_reparse_point(std::path::Path::new(r"C:\")).is_ok());
        assert!(reject_reparse_point(&dir).is_ok());
        let with_slash = PathBuf::from(format!("{}\\", dir.display()));
        assert!(reject_reparse_point(&with_slash).is_ok());
        assert!(reject_reparse_point(&file).is_ok());
        assert!(reject_reparse_point(&dir.join("missing\\nested.toml")).is_ok());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn migrate_legacy_config_copies_only_when_target_missing() {
        let base = std::env::temp_dir().join(format!("lenovocontrol_mig_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let legacy = base.join("old").join("config.toml");
        let target = base.join("new").join("config.toml");

        // Missing legacy -> false
        assert!(!migrate_legacy_config_at(&legacy, &target));

        // Valid legacy, missing target -> migrates and preserves legacy
        let mut old_cfg = AppConfig {
            smart_fn_lock: false,
            ..Default::default()
        };
        old_cfg.ui.cool_shutdown_minutes = 7;
        old_cfg.save_to_path(&legacy).expect("save legacy");

        assert!(migrate_legacy_config_at(&legacy, &target));
        assert!(legacy.exists());
        let migrated: AppConfig =
            toml::from_str(&fs::read_to_string(&target).expect("read target")).expect("parse");
        assert!(!migrated.smart_fn_lock);
        assert_eq!(migrated.ui.cool_shutdown_minutes, 7);

        // Existing target must NEVER be overwritten
        let mut newer = AppConfig {
            smart_fn_lock: true,
            ..Default::default()
        };
        newer.ui.cool_shutdown_minutes = 12;
        newer.save_to_path(&target).expect("save newer");

        assert!(!migrate_legacy_config_at(&legacy, &target));
        let kept: AppConfig =
            toml::from_str(&fs::read_to_string(&target).expect("read kept")).expect("parse");
        assert!(kept.smart_fn_lock);
        assert_eq!(kept.ui.cool_shutdown_minutes, 12);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn atomic_replace_overwrites_existing_destination() {
        let dir = std::env::temp_dir().join(format!("lenovocontrol_replace_test_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let dst = dir.join("config.toml");
        let tmp1 = dir.join("tmp1.tmp");
        let tmp2 = dir.join("tmp2.tmp");
        fs::write(&tmp1, "first = 1\n").expect("write tmp1");
        atomic_replace_file(&tmp1, &dst).expect("first replace");
        assert_eq!(fs::read_to_string(&dst).expect("read first"), "first = 1\n");

        fs::write(&tmp2, "second = 2\n").expect("write tmp2");
        atomic_replace_file(&tmp2, &dst).expect("second replace over existing dst");
        assert_eq!(fs::read_to_string(&dst).expect("read second"), "second = 2\n");

        let _ = fs::remove_file(&dst);
        let _ = fs::remove_dir(&dir);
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
