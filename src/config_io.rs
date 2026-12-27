use std::ffi::{c_void, OsString};
use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{HWND, RPC_E_CHANGED_MODE, S_FALSE, S_OK};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FileOpenDialog, FileSaveDialog, IFileDialog, IFileOpenDialog, IFileSaveDialog,
    FILEOPENDIALOGOPTIONS, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR,
    FOS_OVERWRITEPROMPT, FOS_PATHMUSTEXIST, SIGDN_FILESYSPATH,
};

use crate::config::{
    atomic_replace_file, is_reparse_point_error, open_guarded_read, reject_reparse_point,
    sanitize_app_config, sanitize_presets, verify_open_handle_not_reparse, AppConfig, CustomPreset,
    MAX_CONFIG_BYTES, MAX_CUSTOM_PRESETS,
};
use crate::i18n::{is_ro, tr};

pub const SCHEMA_VERSION: u32 = 1;
pub const MAX_IMPORT_BYTES: u64 = MAX_CONFIG_BYTES;

const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
const KIND_CONFIG: &str = "config";
const KIND_PROFILES: &str = "profiles";
const RECOGNIZED_CONFIG_KEYS: [&str; 6] = [
    "ui",
    "automation",
    "custom_presets",
    "active_preset",
    "ai_engine_balanced",
    "smart_fn_lock",
];

const MAX_FILENAME_STEM_CHARS: usize = 120;

const WINDOWS_RESERVED_NAMES: [&str; 22] = [
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ImportMergeReport {
    pub added: usize,
    pub updated: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ImportedConfig {
    pub config: AppConfig,
    pub from_legacy: bool,
}

#[derive(Serialize)]
struct ConfigBundleRef<'a> {
    schema_version: u32,
    kind: &'static str,
    app_version: &'static str,
    config: &'a AppConfig,
}

#[derive(Deserialize)]
struct ConfigBundle {
    config: AppConfig,
}

#[derive(Serialize)]
struct ProfilesBundleRef<'a> {
    schema_version: u32,
    kind: &'static str,
    app_version: &'static str,
    profiles: &'a [CustomPreset],
}

#[derive(Deserialize)]
struct ProfilesBundle {
    profiles: Vec<CustomPreset>,
}

fn is_trim_stem_char(c: char) -> bool {
    c.is_whitespace() || c == '.' || c == '_'
}

/// Sanitizes an arbitrary profile or label name into a safe Windows filename stem.
///
/// Replaces `< > : " / \ | ? *` and control characters with `_`, trims leading/trailing
/// whitespace, dots, and underscores, caps length, and substitutes `fallback` when the
/// resulting stem is empty or a reserved Windows device name.
pub fn sanitize_filename_stem(name: &str, fallback: &str) -> String {
    let replaced: String = name
        .chars()
        .map(|c| {
            if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect();
    let trimmed = replaced.trim_matches(is_trim_stem_char);
    let capped: String = trimmed.chars().take(MAX_FILENAME_STEM_CHARS).collect();
    let final_stem = capped.trim_end_matches(is_trim_stem_char);
    let base = final_stem.split('.').next().unwrap_or("");
    if final_stem.is_empty()
        || WINDOWS_RESERVED_NAMES
            .iter()
            .any(|reserved| reserved.eq_ignore_ascii_case(base))
    {
        fallback.to_string()
    } else {
        final_stem.to_string()
    }
}

/// Serializes a full [`AppConfig`] into a versioned LenovoControl TOML export bundle.
pub fn serialize_config_bundle(cfg: &AppConfig) -> Result<String, String> {
    let bundle = ConfigBundleRef {
        schema_version: SCHEMA_VERSION,
        kind: KIND_CONFIG,
        app_version: APP_VERSION,
        config: cfg,
    };
    let body = toml::to_string_pretty(&bundle).map_err(|err| {
        if is_ro() {
            format!("Nu s-a putut serializa configurația în format TOML: {err}")
        } else {
            format!("Failed to serialize configuration to TOML: {err}")
        }
    })?;
    Ok(format!(
        "# LenovoControl {KIND_CONFIG} export (v{APP_VERSION}, schema {SCHEMA_VERSION})\n{body}"
    ))
}

/// Serializes one or more [`CustomPreset`] entries into a versioned LenovoControl TOML bundle.
pub fn serialize_profiles_bundle(profiles: &[CustomPreset]) -> Result<String, String> {
    let bundle = ProfilesBundleRef {
        schema_version: SCHEMA_VERSION,
        kind: KIND_PROFILES,
        app_version: APP_VERSION,
        profiles,
    };
    let body = toml::to_string_pretty(&bundle).map_err(|err| {
        if is_ro() {
            format!("Nu s-au putut serializa profilurile în format TOML: {err}")
        } else {
            format!("Failed to serialize profiles to TOML: {err}")
        }
    })?;
    Ok(format!(
        "# LenovoControl {KIND_PROFILES} export (v{APP_VERSION}, schema {SCHEMA_VERSION})\n{body}"
    ))
}

/// Parses and sanitizes either a versioned configuration bundle or a legacy bare `config.toml`.
pub fn parse_config_toml(raw: &str) -> Result<ImportedConfig, String> {
    let (stripped, table) = parse_root_table(raw)?;
    if table.contains_key("schema_version") || table.contains_key("kind") {
        validate_bundle_header(&table, KIND_CONFIG)?;
        if !table.contains_key("config") {
            return Err(tr(
                "Missing required config section.",
                "Lipsește secțiunea obligatorie config.",
            )
            .to_string());
        }
        let bundle: ConfigBundle = toml::from_str(stripped).map_err(invalid_toml_error)?;
        return Ok(ImportedConfig {
            config: sanitize_config(bundle.config),
            from_legacy: false,
        });
    }

    if table.is_empty() {
        return Err(empty_toml_error());
    }
    if !RECOGNIZED_CONFIG_KEYS
        .iter()
        .any(|key| table.contains_key(*key))
    {
        return Err(tr(
            "This TOML file does not contain any recognized LenovoControl settings.",
            "Acest fișier TOML nu conține setări LenovoControl recunoscute.",
        )
        .to_string());
    }
    let cfg: AppConfig = toml::from_str(stripped).map_err(invalid_toml_error)?;
    Ok(ImportedConfig {
        config: sanitize_config(cfg),
        from_legacy: true,
    })
}

/// Parses and sanitizes a versioned custom profiles bundle (`schema_version = 1`, `kind = "profiles"`).
pub fn parse_profiles_toml(raw: &str) -> Result<Vec<CustomPreset>, String> {
    let (stripped, table) = parse_root_table(raw)?;
    if table.is_empty() {
        return Err(empty_toml_error());
    }
    validate_bundle_header(&table, KIND_PROFILES)?;
    if !table.contains_key("profiles") {
        return Err(tr(
            "Missing required profiles section.",
            "Lipsește secțiunea obligatorie profiles.",
        )
        .to_string());
    }
    let bundle: ProfilesBundle = toml::from_str(stripped).map_err(invalid_toml_error)?;
    let profiles = sanitize_presets(bundle.profiles);
    if profiles.is_empty() {
        return Err(tr(
            "The file does not contain any valid custom profiles.",
            "Fișierul nu conține niciun profil personalizat valid.",
        )
        .to_string());
    }
    Ok(profiles)
}

/// Merges `incoming` presets into `cfg.custom_presets` via case-insensitive upsert.
///
/// Updates matching presets in place (preserving the existing preset's name casing), appends new
/// presets up to the preset limit, leaves unrelated presets intact, and never modifies
/// `cfg.active_preset`.
pub fn merge_profiles_into(
    cfg: &mut AppConfig,
    incoming: Vec<CustomPreset>,
) -> ImportMergeReport {
    let mut report = ImportMergeReport::default();
    for preset in sanitize_presets(incoming) {
        if let Some(existing) = cfg
            .custom_presets
            .iter_mut()
            .find(|p| p.name.eq_ignore_ascii_case(&preset.name))
        {
            let preserved_name = existing.name.clone();
            *existing = preset;
            existing.name = preserved_name;
            report.updated += 1;
        } else if cfg.custom_presets.len() < MAX_CUSTOM_PRESETS {
            cfg.custom_presets.push(preset);
            report.added += 1;
        }
    }
    report
}

/// Atomically exports a full configuration bundle to `path` with reparse-point checks.
pub fn export_config_to_path(cfg: &AppConfig, path: &Path) -> Result<(), String> {
    let serialized = serialize_config_bundle(cfg)?;
    write_guarded_atomic(path, &serialized)
}

/// Atomically exports a profiles bundle to `path` with reparse-point checks.
pub fn export_profiles_to_path(profiles: &[CustomPreset], path: &Path) -> Result<(), String> {
    let serialized = serialize_profiles_bundle(profiles)?;
    write_guarded_atomic(path, &serialized)
}

/// Reads and parses a configuration file from `path` with reparse-point and size-cap guards.
pub fn import_config_from_path(path: &Path) -> Result<ImportedConfig, String> {
    let raw = read_guarded_toml(path)?;
    parse_config_toml(&raw)
}

/// Reads and parses a profiles bundle from `path` with reparse-point and size-cap guards.
pub fn import_profiles_from_path(path: &Path) -> Result<Vec<CustomPreset>, String> {
    let raw = read_guarded_toml(path)?;
    parse_profiles_toml(&raw)
}

/// Opens the native Windows Save File dialog filtered to `TOML (*.toml)`.
pub fn pick_save_toml_path(owner: HWND, title: &str, default_name: &str) -> Option<PathBuf> {
    let _com = ComGuard::init_sta()?;
    // SAFETY: COM is initialized on this thread for the lifetime of `_com`, which outlives `dialog`.
    let dialog: IFileSaveDialog =
        unsafe { CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER).ok()? };
    let result = run_dialog(
        &dialog,
        owner,
        title,
        Some(default_name),
        FOS_OVERWRITEPROMPT,
    );
    drop(dialog);
    result
}

/// Opens the native Windows Open File dialog filtered to `TOML (*.toml)`.
pub fn pick_open_toml_path(owner: HWND, title: &str) -> Option<PathBuf> {
    let _com = ComGuard::init_sta()?;
    // SAFETY: COM is initialized on this thread for the lifetime of `_com`, which outlives `dialog`.
    let dialog: IFileOpenDialog =
        unsafe { CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()? };
    let result = run_dialog(&dialog, owner, title, None, FOS_FILEMUSTEXIST);
    drop(dialog);
    result
}

fn parse_root_table(raw: &str) -> Result<(&str, toml::Table), String> {
    let stripped = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let value: toml::Value = toml::from_str(stripped).map_err(invalid_toml_error)?;
    match value {
        toml::Value::Table(table) => Ok((stripped, table)),
        _ => Err(tr(
            "Invalid TOML file: expected a top-level table.",
            "Fișier TOML invalid: se aștepta un tabel la nivelul rădăcină.",
        )
        .to_string()),
    }
}

fn validate_bundle_header(table: &toml::Table, expected_kind: &str) -> Result<(), String> {
    let kind_val = table.get("kind");
    if let Some(kind) = kind_val {
        validate_kind(kind, expected_kind)?;
    }
    validate_schema_version(table.get("schema_version"))?;
    if kind_val.is_none() {
        return Err(tr(
            "Missing required kind field.",
            "Lipsește câmpul obligatoriu kind.",
        )
        .to_string());
    }
    Ok(())
}

fn validate_schema_version(value: Option<&toml::Value>) -> Result<u32, String> {
    match value {
        None => Err(tr(
            "Missing required schema_version field.",
            "Lipsește câmpul obligatoriu schema_version.",
        )
        .to_string()),
        Some(toml::Value::Integer(version)) => {
            let Ok(parsed) = u32::try_from(*version) else {
                return Err(unsupported_schema_error(*version));
            };
            if !(1..=SCHEMA_VERSION).contains(&parsed) {
                return Err(unsupported_schema_error(*version));
            }
            Ok(parsed)
        }
        Some(_) => Err(tr(
            "Invalid schema_version field (expected an integer).",
            "Câmpul schema_version este invalid (se aștepta un număr întreg).",
        )
        .to_string()),
    }
}

fn validate_kind(value: &toml::Value, expected: &str) -> Result<(), String> {
    let toml::Value::String(actual) = value else {
        return Err(tr(
            "Invalid kind field (expected a string).",
            "Câmpul kind este invalid (se aștepta un text).",
        )
        .to_string());
    };
    if actual == expected {
        return Ok(());
    }
    if expected == KIND_CONFIG && actual == KIND_PROFILES {
        return Err(tr(
            "Wrong file type: this is a profiles export, not a full configuration backup.",
            "Tip de fișier greșit: acesta este un export de profiluri, nu un backup complet de configurație.",
        )
        .to_string());
    }
    if expected == KIND_PROFILES && actual == KIND_CONFIG {
        return Err(tr(
            "Wrong file type: this is a full configuration backup, not a profiles export.",
            "Tip de fișier greșit: acesta este un backup complet de configurație, nu un export de profiluri.",
        )
        .to_string());
    }
    let shown: String = actual.chars().take(32).collect();
    if is_ro() {
        Err(format!(
            "Tip de fișier greșit: se aștepta \"{expected}\", dar s-a găsit \"{shown}\"."
        ))
    } else {
        Err(format!(
            "Wrong file type: expected \"{expected}\", found \"{shown}\"."
        ))
    }
}

fn invalid_toml_error(err: toml::de::Error) -> String {
    let msg = err.message();
    if is_ro() {
        format!("Fișier TOML invalid: {msg}")
    } else {
        format!("Invalid TOML file: {msg}")
    }
}

fn empty_toml_error() -> String {
    tr("The TOML file is empty.", "Fișierul TOML este gol.").to_string()
}

fn unsupported_schema_error(version: i64) -> String {
    if is_ro() {
        format!("Versiune de schemă nesuportată: {version} (suportat: 1..={SCHEMA_VERSION}).")
    } else {
        format!("Unsupported schema version {version} (supported: 1..={SCHEMA_VERSION}).")
    }
}

fn file_too_large_error() -> String {
    let max_mb = MAX_IMPORT_BYTES / (1024 * 1024);
    if is_ro() {
        format!("Fișierul selectat este prea mare (maxim {max_mb} MB).")
    } else {
        format!("The selected file is too large (maximum {max_mb} MB).")
    }
}

fn sanitize_config(cfg: AppConfig) -> AppConfig {
    sanitize_app_config(cfg)
}

fn map_io_error(err: &std::io::Error, writing: bool) -> String {
    if is_reparse_point_error(err) {
        return tr(
            "Blocked: the selected path uses a symbolic link, junction, or unsupported reparse point.",
            "Blocat: calea selectată folosește o legătură simbolică, o joncțiune sau un reparse point nesuportat.",
        )
        .to_string();
    }
    match err.kind() {
        ErrorKind::NotFound => tr(
            "The selected file or folder could not be found.",
            "Fișierul sau folderul selectat nu a putut fi găsit.",
        )
        .to_string(),
        ErrorKind::PermissionDenied => {
            if writing {
                tr(
                    "Permission denied while writing to the selected path.",
                    "Permisiune refuzată la scrierea la calea selectată.",
                )
            } else {
                tr(
                    "Permission denied while reading the selected file.",
                    "Permisiune refuzată la citirea fișierului selectat.",
                )
            }
            .to_string()
        }
        ErrorKind::InvalidData => tr(
            "The selected file is not valid UTF-8 text.",
            "Fișierul selectat nu este un text UTF-8 valid.",
        )
        .to_string(),
        ErrorKind::AlreadyExists => tr(
            "The destination path already exists and could not be prepared.",
            "Calea de destinație există deja și nu a putut fi pregătită.",
        )
        .to_string(),
        _ => {
            let base = if writing {
                tr(
                    "Could not save the file to the selected path.",
                    "Nu s-a putut salva fișierul la calea selectată.",
                )
            } else {
                tr(
                    "Could not read the selected file.",
                    "Nu s-a putut citi fișierul selectat.",
                )
            };
            if let Some(code) = err.raw_os_error() {
                if is_ro() {
                    format!("{base} (cod eroare {code})")
                } else {
                    format!("{base} (error code {code})")
                }
            } else {
                base.to_string()
            }
        }
    }
}

fn make_temp_sibling_path(path: &Path) -> PathBuf {
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    path.with_file_name(format!(".lenovocontrol.{pid}.{nanos}.{seq}.tmp"))
}

fn write_and_sync(file: &mut fs::File, bytes: &[u8]) -> std::io::Result<()> {
    file.write_all(bytes)?;
    file.sync_all()
}

fn write_guarded_atomic(path: &Path, content: &str) -> Result<(), String> {
    if path.file_name().is_none() {
        return Err(tr(
            "No destination file name was provided.",
            "Nu a fost furnizat niciun nume de fișier destinație.",
        )
        .to_string());
    }
    reject_reparse_point(path).map_err(|e| map_io_error(&e, true))?;
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        reject_reparse_point(parent).map_err(|e| map_io_error(&e, true))?;
        fs::create_dir_all(parent).map_err(|e| map_io_error(&e, true))?;
        reject_reparse_point(parent).map_err(|e| map_io_error(&e, true))?;
    }
    if fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir()) {
        return Err(tr(
            "The selected path is a folder, not a file.",
            "Calea selectată este un folder, nu un fișier.",
        )
        .to_string());
    }
    reject_reparse_point(path).map_err(|e| map_io_error(&e, true))?;

    let tmp_path = make_temp_sibling_path(path);
    reject_reparse_point(&tmp_path).map_err(|e| map_io_error(&e, true))?;
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0);
    }
    let mut file = opts.open(&tmp_path).map_err(|e| map_io_error(&e, true))?;
    if let Err(err) = verify_open_handle_not_reparse(&file) {
        drop(file);
        let _ = fs::remove_file(&tmp_path);
        return Err(map_io_error(&err, true));
    }
    let write_res = write_and_sync(&mut file, content.as_bytes());
    drop(file);
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(map_io_error(&err, true));
    }
    if let Err(err) = atomic_replace_file(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(map_io_error(&err, true));
    }
    Ok(())
}

fn read_guarded_toml(path: &Path) -> Result<String, String> {
    if path.as_os_str().is_empty() {
        return Err(tr(
            "No file path was selected.",
            "Nu a fost selectată nicio cale de fișier.",
        )
        .to_string());
    }
    let file = open_guarded_read(path).map_err(|e| map_io_error(&e, false))?;
    let meta = file.metadata().map_err(|e| map_io_error(&e, false))?;
    if !meta.is_file() {
        return Err(tr(
            "The selected path is not a regular file.",
            "Calea selectată nu este un fișier obișnuit.",
        )
        .to_string());
    }
    if meta.len() > MAX_IMPORT_BYTES {
        return Err(file_too_large_error());
    }
    let mut limited = file.take(MAX_IMPORT_BYTES.saturating_add(1));
    let mut bytes = Vec::with_capacity(usize::try_from(meta.len()).unwrap_or(0));
    limited
        .read_to_end(&mut bytes)
        .map_err(|e| map_io_error(&e, false))?;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > MAX_IMPORT_BYTES {
        return Err(file_too_large_error());
    }
    String::from_utf8(bytes).map_err(|_| {
        tr(
            "The selected file is not valid UTF-8 text.",
            "Fișierul selectat nu este un text UTF-8 valid.",
        )
        .to_string()
    })
}

struct ComGuard {
    should_uninit: bool,
}

impl ComGuard {
    fn init_sta() -> Option<Self> {
        // SAFETY: `CoInitializeEx` with `None` reserved pointer is valid on the calling thread.
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        if hr == S_OK || hr == S_FALSE {
            Some(Self {
                should_uninit: true,
            })
        } else if hr == RPC_E_CHANGED_MODE {
            // Thread already initialized COM in another apartment (e.g. MTA); do not uninitialize.
            Some(Self {
                should_uninit: false,
            })
        } else {
            None
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            // SAFETY: Paired 1:1 with a successful `CoInitializeEx` (`S_OK` or `S_FALSE`) call.
            unsafe {
                CoUninitialize();
            }
        }
    }
}

struct CoTaskMemStr(PWSTR);

impl Drop for CoTaskMemStr {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: Pointer was allocated by COM via `IShellItem::GetDisplayName`.
            unsafe {
                CoTaskMemFree(Some(self.0.as_ptr().cast_const().cast::<c_void>()));
            }
        }
    }
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16()
        .filter(|&unit| unit != 0)
        .chain(std::iter::once(0))
        .collect()
}

fn run_dialog(
    dialog: &IFileDialog,
    owner: HWND,
    title: &str,
    default_name: Option<&str>,
    extra_flags: FILEOPENDIALOGOPTIONS,
) -> Option<PathBuf> {
    let filter_label = to_wide_null("TOML (*.toml)");
    let filter_pattern = to_wide_null("*.toml");
    let filters = [COMDLG_FILTERSPEC {
        pszName: PCWSTR(filter_label.as_ptr()),
        pszSpec: PCWSTR(filter_pattern.as_ptr()),
    }];
    let default_ext = to_wide_null("toml");
    let title_w = to_wide_null(title);
    let default_name_w = default_name
        .filter(|name| !name.is_empty())
        .map(to_wide_null);

    // SAFETY: `dialog` is a valid STA-created `IFileDialog`; all wide-string buffers stay alive
    // for the entire call sequence, and the COM-allocated path string is freed by `CoTaskMemStr`.
    unsafe {
        let existing_opts = dialog.GetOptions().ok()?;
        let opts = existing_opts
            | FOS_FORCEFILESYSTEM
            | FOS_NOCHANGEDIR
            | FOS_PATHMUSTEXIST
            | extra_flags;
        dialog.SetOptions(opts).ok()?;
        dialog.SetFileTypes(&filters).ok()?;
        dialog.SetFileTypeIndex(1).ok()?;
        dialog
            .SetDefaultExtension(PCWSTR(default_ext.as_ptr()))
            .ok()?;
        dialog.SetTitle(PCWSTR(title_w.as_ptr())).ok()?;
        if let Some(name_w) = default_name_w.as_ref() {
            dialog.SetFileName(PCWSTR(name_w.as_ptr())).ok()?;
        }
        dialog.Show(owner).ok()?;
        let item = dialog.GetResult().ok()?;
        let display_name = CoTaskMemStr(item.GetDisplayName(SIGDN_FILESYSPATH).ok()?);
        if display_name.0.is_null() {
            return None;
        }
        let wide = display_name.0.as_wide();
        if wide.is_empty() {
            None
        } else {
            Some(PathBuf::from(OsString::from_wide(wide)))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use crate::config::{AutomationConfig, DashboardCardId, UiSettings};
    use crate::hardware::gamezone::PowerMode;
    use crate::i18n::Language;

    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            let pid = std::process::id();
            let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("lenovocontrol_cfgio_{label}_{pid}_{seq}"));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).expect("create temp dir");
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn sample_preset(name: &str, rpm: u16, full_speed: bool) -> CustomPreset {
        let mut power_limits = BTreeMap::new();
        power_limits.insert("0x0102FF00".to_string(), 45);
        CustomPreset {
            name: name.to_string(),
            fan_rpm: [rpm; 10],
            power_limits,
            fan_full_speed: full_speed,
        }
    }

    #[test]
    fn full_config_bundle_roundtrip_and_bom() {
        let cfg = AppConfig {
            ui: UiSettings {
                language: Language::Romanian,
                close_to_tray: false,
                start_minimized: true,
                startup_power_mode: Some(PowerMode::Quiet),
                cool_shutdown_minutes: 12,
                telemetry_interval_ms: 750,
                tray_telemetry_interval_ms: 8_000,
                ..UiSettings::default()
            },
            automation: AutomationConfig {
                enabled: false,
                run_on_startup: false,
                ..AutomationConfig::default()
            },
            custom_presets: vec![sample_preset("Gaming 45W", 3600, true)],
            active_preset: Some("Gaming 45W".to_string()),
            ai_engine_balanced: true,
            ai_engine_custom_mode: false,
            smart_fn_lock: false,
        };

        let raw = serialize_config_bundle(&cfg).expect("serialize config bundle");
        let expected_header =
            format!("# LenovoControl config export (v{APP_VERSION}, schema {SCHEMA_VERSION})\n");
        assert!(raw.starts_with(&expected_header));
        assert!(raw.contains("schema_version = 1"));
        assert!(raw.contains("kind = \"config\""));

        let parsed = parse_config_toml(&raw).expect("parse config bundle");
        assert!(!parsed.from_legacy);
        assert_eq!(parsed.config, cfg);

        let with_bom = format!("\u{feff}{raw}");
        let parsed_bom = parse_config_toml(&with_bom).expect("parse BOM config bundle");
        assert!(!parsed_bom.from_legacy);
        assert_eq!(parsed_bom.config, cfg);
    }

    #[test]
    fn legacy_bare_config_import_with_bom_and_unknown_keys() {
        let legacy = "\u{feff}smart_fn_lock = false\nfuture_unknown_flag = true\n\n[ui]\ncool_shutdown_minutes = 9\n";
        let imported = parse_config_toml(legacy).expect("parse legacy config");
        assert!(imported.from_legacy);
        assert!(!imported.config.smart_fn_lock);
        assert_eq!(imported.config.ui.cool_shutdown_minutes, 9);
        assert_eq!(
            imported.config.ui.dashboard_cards.len(),
            DashboardCardId::ALL.len()
        );

        let recognized_samples = [
            "[ui]\nclose_to_tray = false\n",
            "[automation]\nenabled = false\n",
            "custom_presets = []\n",
            "active_preset = \"Missing\"\n",
            "ai_engine_balanced = true\n",
            "smart_fn_lock = true\n",
        ];
        for sample in recognized_samples {
            let res = parse_config_toml(sample).expect("recognized legacy key should pass");
            assert!(res.from_legacy);
        }
    }

    #[test]
    fn rejects_unrelated_empty_comment_only_and_malformed_toml() {
        for bad in [
            "",
            "   \r\n\t ",
            "\u{feff}",
            "# just a comment\n   # another\n",
            "[package]\nname = \"x\"\n",
            "not valid toml = [",
        ] {
            assert!(
                parse_config_toml(bad).is_err(),
                "config should reject: {bad:?}"
            );
            assert!(
                parse_profiles_toml(bad).is_err(),
                "profiles should reject: {bad:?}"
            );
        }

        let bare_legacy = "[[custom_presets]]\nname = \"Legacy\"\nfan_rpm = [0,0,0,0,0,0,0,0,0,0]\n";
        assert!(parse_profiles_toml(bare_legacy).is_err());
    }

    #[test]
    fn single_and_multi_profile_bundle_roundtrip() {
        let first = sample_preset("Studio", 2400, false);
        let second = sample_preset("Turbo", 4800, true);

        let single_raw =
            serialize_profiles_bundle(std::slice::from_ref(&first)).expect("serialize single");
        let expected_header =
            format!("# LenovoControl profiles export (v{APP_VERSION}, schema {SCHEMA_VERSION})\n");
        assert!(single_raw.starts_with(&expected_header));
        let single_parsed = parse_profiles_toml(&format!("\u{feff}{single_raw}"))
            .expect("parse single profile bundle");
        assert_eq!(single_parsed, vec![first.clone()]);

        let multi_raw = serialize_profiles_bundle(&[first.clone(), second.clone()])
            .expect("serialize multiple");
        let multi_parsed = parse_profiles_toml(&multi_raw).expect("parse multi profile bundle");
        assert_eq!(multi_parsed, vec![first, second]);

        let empty_raw = serialize_profiles_bundle(&[]).expect("serialize empty slice");
        assert!(parse_profiles_toml(&empty_raw).is_err());
    }

    #[test]
    fn merge_profiles_counts_and_preserves_unrelated_and_active() {
        let mut cfg = AppConfig::default();
        assert_eq!(cfg.active_preset.as_deref(), Some("Balanced Cool"));
        let original_balanced = cfg.custom_presets[1].clone();
        let original_aggressive = cfg.custom_presets[2].clone();

        let incoming = vec![
            sample_preset("   ", 2000, false),
            sample_preset("  silent custom  ", 12_500, true),
            sample_preset("Night Mode", 1800, false),
            sample_preset("night mode", 2200, true),
        ];
        let report = merge_profiles_into(&mut cfg, incoming);
        assert_eq!(
            report,
            ImportMergeReport {
                added: 1,
                updated: 1,
            }
        );
        assert_eq!(cfg.active_preset.as_deref(), Some("Balanced Cool"));
        assert_eq!(cfg.custom_presets.len(), 4);
        assert_eq!(cfg.custom_presets[0].name, "Silent Custom");
        assert_eq!(cfg.custom_presets[0].fan_rpm, [10_000; 10]);
        assert!(cfg.custom_presets[0].fan_full_speed);
        assert_eq!(cfg.custom_presets[1], original_balanced);
        assert_eq!(cfg.custom_presets[2], original_aggressive);
        assert_eq!(cfg.custom_presets[3].name, "night mode");
        assert_eq!(cfg.custom_presets[3].fan_rpm, [2200; 10]);
        assert!(cfg.custom_presets[3].fan_full_speed);

        let mut none_active = AppConfig {
            active_preset: None,
            ..AppConfig::default()
        };
        let second_report =
            merge_profiles_into(&mut none_active, vec![sample_preset("Travel", 1600, false)]);
        assert_eq!(
            second_report,
            ImportMergeReport {
                added: 1,
                updated: 0,
            }
        );
        assert_eq!(none_active.active_preset, None);
    }

    #[test]
    fn rejects_wrong_kind_and_invalid_schema_versions() {
        let config_cases = [
            "schema_version = 1\nkind = \"profiles\"\nprofiles = []\n",
            "schema_version = 1\nkind = \"unknown\"\n[config]\n",
            "schema_version = 1\nkind = 123\n[config]\n",
            "schema_version = 1\n[config]\n",
            "kind = \"config\"\n[config]\n",
            "kind = \"profiles\"\n",
            "schema_version = 0\nkind = \"config\"\n[config]\n",
            "schema_version = -1\nkind = \"config\"\n[config]\n",
            "schema_version = 99\nkind = \"config\"\n[config]\n",
            "schema_version = 99\n",
            "schema_version = \"1\"\nkind = \"config\"\n[config]\n",
            "schema_version = 1.0\nkind = \"config\"\n[config]\n",
            "schema_version = true\nkind = \"config\"\n[config]\n",
            "schema_version = 1\nkind = \"config\"\n",
        ];
        for raw in config_cases {
            assert!(
                parse_config_toml(raw).is_err(),
                "expected config error for: {raw:?}"
            );
        }

        let err_zero =
            parse_config_toml("schema_version = 0\nkind = \"config\"\n[config]\n").unwrap_err();
        assert!(err_zero.contains('0'));
        let err_future =
            parse_config_toml("schema_version = 99\nkind = \"config\"\n[config]\n").unwrap_err();
        assert!(err_future.contains("99"));

        let profile_cases = [
            "schema_version = 1\nkind = \"config\"\n[config]\n",
            "schema_version = 1\nkind = \"other\"\nprofiles = []\n",
            "schema_version = 1\nkind = 42\nprofiles = []\n",
            "schema_version = 1\nprofiles = []\n",
            "kind = \"profiles\"\nprofiles = []\n",
            "schema_version = 0\nkind = \"profiles\"\nprofiles = []\n",
            "schema_version = 99\nkind = \"profiles\"\nprofiles = []\n",
            "schema_version = \"1\"\nkind = \"profiles\"\nprofiles = []\n",
            "schema_version = 1\nkind = \"profiles\"\n",
        ];
        for raw in profile_cases {
            assert!(
                parse_profiles_toml(raw).is_err(),
                "expected profiles error for: {raw:?}"
            );
        }
    }

    #[test]
    fn sanitizes_presets_duplicates_clamping_cards_and_active_preset() {
        let low_and_dups = r#"
schema_version = 1
kind = "config"

[config]
active_preset = "DoesNotExist"

[config.ui]
cool_shutdown_minutes = 0
telemetry_interval_ms = 50
tray_telemetry_interval_ms = 100

[[config.ui.dashboard_cards]]
id = "Gpu"
visible = false

[[config.custom_presets]]
name = "   "
fan_rpm = [2000, 2000, 2000, 2000, 2000, 2000, 2000, 2000, 2000, 2000]

[[config.custom_presets]]
name = "Gaming"
fan_rpm = [25000, 1000, 1000, 1000, 1000, 1000, 1000, 1000, 1000, 1000]
fan_full_speed = false

[[config.custom_presets]]
name = "  gaming  "
fan_rpm = [15000, 3000, 3000, 3000, 3000, 3000, 3000, 3000, 3000, 3000]
fan_full_speed = true

[[config.custom_presets]]
name = "Quiet"
fan_rpm = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
"#;
        let imported = parse_config_toml(low_and_dups).expect("parse sanitized config");
        assert_eq!(imported.config.ui.cool_shutdown_minutes, 1);
        assert_eq!(imported.config.ui.telemetry_interval_ms, 250);
        assert_eq!(imported.config.ui.tray_telemetry_interval_ms, 1_000);
        assert_eq!(
            imported.config.ui.dashboard_cards.len(),
            DashboardCardId::ALL.len()
        );
        let gpu_card = imported
            .config
            .ui
            .dashboard_cards
            .iter()
            .find(|c| c.id == DashboardCardId::Gpu)
            .expect("gpu card present");
        assert!(!gpu_card.visible);
        assert_eq!(imported.config.custom_presets.len(), 2);
        assert_eq!(imported.config.custom_presets[0].name, "gaming");
        assert_eq!(imported.config.custom_presets[0].fan_rpm[0], 10_000);
        assert_eq!(imported.config.custom_presets[0].fan_rpm[1], 3_000);
        assert!(imported.config.custom_presets[0].fan_full_speed);
        assert_eq!(imported.config.custom_presets[1].name, "Quiet");
        assert_eq!(imported.config.active_preset, None);

        let high_clamp = r#"
[ui]
cool_shutdown_minutes = 999
telemetry_interval_ms = 120000
tray_telemetry_interval_ms = 999999
"#;
        let clamped_high = parse_config_toml(high_clamp).expect("parse high clamp");
        assert_eq!(clamped_high.config.ui.cool_shutdown_minutes, 60);
        assert_eq!(clamped_high.config.ui.telemetry_interval_ms, 60_000);
        assert_eq!(clamped_high.config.ui.tray_telemetry_interval_ms, 300_000);

        let active_case_match = r#"
active_preset = "GAMING"

[[custom_presets]]
name = "Gaming"
fan_rpm = [1000, 1000, 1000, 1000, 1000, 1000, 1000, 1000, 1000, 1000]

[[custom_presets]]
name = "gaming"
fan_rpm = [2000, 2000, 2000, 2000, 2000, 2000, 2000, 2000, 2000, 2000]
"#;
        let matched = parse_config_toml(active_case_match).expect("parse active case match");
        assert_eq!(matched.config.active_preset.as_deref(), Some("gaming"));
        assert_eq!(matched.config.custom_presets.len(), 1);
        assert_eq!(matched.config.custom_presets[0].fan_rpm, [2000; 10]);

        let only_blank_profiles = r#"
schema_version = 1
kind = "profiles"

[[profiles]]
name = "   "
fan_rpm = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0]
"#;
        assert!(parse_profiles_toml(only_blank_profiles).is_err());

        let dup_profiles = r#"
schema_version = 1
kind = "profiles"

[[profiles]]
name = "Gaming"
fan_rpm = [1000, 1000, 1000, 1000, 1000, 1000, 1000, 1000, 1000, 1000]

[[profiles]]
name = "gaming"
fan_rpm = [65535, 2000, 2000, 2000, 2000, 2000, 2000, 2000, 2000, 2000]
"#;
        let deduped = parse_profiles_toml(dup_profiles).expect("parse dup profiles");
        assert_eq!(deduped.len(), 1);
        assert_eq!(deduped[0].name, "gaming");
        assert_eq!(deduped[0].fan_rpm[0], 10_000);
    }

    #[test]
    fn rejects_oversized_invalid_utf8_missing_and_maps_reparse_error() {
        let dir = TempDir::new("guards");
        let dir_marker = dir
            .path()
            .file_name()
            .expect("dir name")
            .to_string_lossy()
            .into_owned();

        let oversized = dir.path().join("huge.toml");
        let payload = vec![b' '; (MAX_IMPORT_BYTES + 1) as usize];
        fs::write(&oversized, payload).expect("write oversized file");
        let cfg_err = import_config_from_path(&oversized).unwrap_err();
        assert!(cfg_err.contains("2 MB"));
        assert!(!cfg_err.contains(&dir_marker));
        let prof_err = import_profiles_from_path(&oversized).unwrap_err();
        assert!(prof_err.contains("2 MB"));
        assert!(!prof_err.contains(&dir_marker));

        let invalid_utf8 = dir.path().join("bad_utf8.toml");
        fs::write(&invalid_utf8, [0xFF_u8, 0xFE, 0x00]).expect("write invalid utf8");
        let utf8_err = import_config_from_path(&invalid_utf8).unwrap_err();
        assert!(!utf8_err.contains(&dir_marker));

        let missing = dir.path().join("missing.toml");
        let missing_err = import_config_from_path(&missing).unwrap_err();
        assert!(!missing_err.contains(&dir_marker));

        assert!(import_config_from_path(dir.path()).is_err());
        assert!(export_config_to_path(&AppConfig::default(), dir.path()).is_err());
        assert!(export_config_to_path(&AppConfig::default(), Path::new("")).is_err());

        let reparse_err = std::io::Error::new(
            ErrorKind::PermissionDenied,
            "Refusing access through a symbolic link, junction, or unsupported reparse point",
        );
        assert!(is_reparse_point_error(&reparse_err));
        for writing in [false, true] {
            let mapped = map_io_error(&reparse_err, writing);
            assert!(!mapped.to_ascii_lowercase().contains("elevated write"));
            assert!(mapped.contains("path") || mapped.contains("calea"));
        }
    }

    #[test]
    fn atomic_export_and_overwrite_roundtrip() {
        let dir = TempDir::new("export");
        let cfg_path = dir.path().join("backup.toml");

        let first_cfg = AppConfig {
            smart_fn_lock: false,
            ..AppConfig::default()
        };
        export_config_to_path(&first_cfg, &cfg_path).expect("export first config");
        let loaded_first = import_config_from_path(&cfg_path).expect("import first config");
        assert!(!loaded_first.from_legacy);
        assert_eq!(loaded_first.config, first_cfg);

        let second_cfg = AppConfig {
            ai_engine_balanced: true,
            smart_fn_lock: true,
            ..AppConfig::default()
        };
        export_config_to_path(&second_cfg, &cfg_path).expect("overwrite config");
        let loaded_second = import_config_from_path(&cfg_path).expect("import overwritten config");
        assert_eq!(loaded_second.config, second_cfg);

        let profiles_path = dir.path().join("nested").join("profiles.toml");
        let initial_profiles = vec![sample_preset("One", 2000, false)];
        export_profiles_to_path(&initial_profiles, &profiles_path).expect("export profiles");
        let updated_profiles = vec![sample_preset("Two", 4200, true)];
        export_profiles_to_path(&updated_profiles, &profiles_path).expect("overwrite profiles");
        let loaded_profiles =
            import_profiles_from_path(&profiles_path).expect("import overwritten profiles");
        assert_eq!(loaded_profiles, updated_profiles);

        for entry in fs::read_dir(dir.path()).expect("read temp dir") {
            let name = entry.expect("dir entry").file_name();
            let name_str = name.to_string_lossy();
            assert!(!name_str.ends_with(".tmp"), "leftover temp file: {name_str}");
        }
    }

    #[test]
    fn sanitize_filename_stem_cases() {
        assert_eq!(sanitize_filename_stem("Gaming 45W", "profile"), "Gaming 45W");
        assert_eq!(
            sanitize_filename_stem("My:Gaming/Profile*Mode?", "profile"),
            "My_Gaming_Profile_Mode"
        );
        assert_eq!(sanitize_filename_stem("<>:\"/\\|?*", "profile"), "profile");
        assert_eq!(sanitize_filename_stem("   ", "profile"), "profile");
        assert_eq!(sanitize_filename_stem("...", "profile"), "profile");
        assert_eq!(sanitize_filename_stem("a.b", "profile"), "a.b");
        assert_eq!(sanitize_filename_stem("  .Silent.  ", "profile"), "Silent");
        assert_eq!(
            sanitize_filename_stem("Mode\x00One\nTwo", "profile"),
            "Mode_One_Two"
        );
        assert_eq!(sanitize_filename_stem("CON", "profile"), "profile");
        assert_eq!(sanitize_filename_stem("nul", "profile"), "profile");
        assert_eq!(sanitize_filename_stem("com1.bak", "profile"), "profile");
        assert_eq!(sanitize_filename_stem("LPT9", "profile"), "profile");

        let long_name = format!("{}:tail", "a".repeat(119));
        let sanitized_long = sanitize_filename_stem(&long_name, "profile");
        assert_eq!(sanitized_long.len(), 119);
    }

    #[test]
    fn sanitizes_preset_caps_power_limits_and_automation_bounds() {
        use crate::config::{MAX_POWER_LIMIT_ENTRIES, MAX_PRESET_NAME_CHARS};

        let mut raw_limits = BTreeMap::new();
        raw_limits.insert("not-a-number".to_string(), 10);
        raw_limits.insert("0xZZZZ".to_string(), 20);
        for i in 0..(MAX_POWER_LIMIT_ENTRIES + 10) {
            raw_limits.insert(format!("0x{:08X}", 0x0102_0000 + i as u32), 50);
        }

        let long_preset = CustomPreset {
            name: "X".repeat(MAX_PRESET_NAME_CHARS + 30),
            fan_rpm: [15_000; 10],
            power_limits: raw_limits,
            fan_full_speed: false,
        };
        let mut many: Vec<CustomPreset> = (0..(MAX_CUSTOM_PRESETS + 15))
            .map(|i| sample_preset(&format!("P{i}"), 2000, false))
            .collect();
        many.insert(0, long_preset);

        let sanitized = sanitize_presets(many);
        assert_eq!(sanitized.len(), MAX_CUSTOM_PRESETS);
        assert_eq!(sanitized[0].name.chars().count(), MAX_PRESET_NAME_CHARS);
        assert_eq!(sanitized[0].fan_rpm, [10_000; 10]);
        assert_eq!(sanitized[0].power_limits.len(), MAX_POWER_LIMIT_ENTRIES);
        assert!(sanitized[0]
            .power_limits
            .keys()
            .all(|k| CustomPreset::decode_limit_id(k).is_some()));

        let auto_raw = r#"
[automation.on_battery]
keyboard_brightness = 5
refresh_rate_hz = 0
[automation.on_ac]
keyboard_brightness = 3
refresh_rate_hz = 5000
[[ui.dashboard_cards]]
id = "Cpu"
visible = false
[[ui.dashboard_cards]]
id = "Cpu"
visible = true
"#;
        let parsed = parse_config_toml(auto_raw).expect("parse automation bounds");
        assert_eq!(parsed.config.automation.on_battery.keyboard_brightness, Some(2));
        assert_eq!(parsed.config.automation.on_battery.refresh_rate_hz, None);
        assert_eq!(parsed.config.automation.on_ac.keyboard_brightness, Some(2));
        assert_eq!(parsed.config.automation.on_ac.refresh_rate_hz, None);
        assert_eq!(
            parsed.config.ui.dashboard_cards.len(),
            DashboardCardId::ALL.len()
        );
        let cpu = parsed
            .config
            .ui
            .dashboard_cards
            .iter()
            .find(|c| c.id == DashboardCardId::Cpu)
            .expect("cpu card");
        assert!(!cpu.visible);
    }
}
