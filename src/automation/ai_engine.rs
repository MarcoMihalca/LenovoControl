use std::collections::{BTreeMap, HashSet};
use std::io::Write;
use std::mem::size_of;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crossbeam_channel::{bounded, Receiver, RecvTimeoutError, Sender};
use parking_lot::{Mutex, RwLock};
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS};
use windows::Win32::Storage::FileSystem::GetDriveTypeW;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
    REG_SZ, REG_VALUE_TYPE,
};

use crate::config::{atomic_replace_file, reject_reparse_point};
use crate::hardware::gamezone::{IntelligentOpEntry, PowerMode};
use crate::hardware::telemetry::read_ac_online;
use crate::hardware::HardwareController;

const DRIVE_FIXED: u32 = 3;

#[derive(Debug, Default)]
struct LltSyncState {
    last_written_mtime: Option<SystemTime>,
    last_written_value: Option<bool>,
}

/// Live snapshot of the Balanced AI Engine background controller (LLT `AIController.cs` parity).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AiEngineStatus {
    /// User preference (persisted in `config.toml` and two-way synced with LLT `balancemode.json` if present).
    pub enabled: bool,
    /// Whether the BIOS exposes `LENOVO_GAMEZONE_DATA::GetIntelligentSubMode`.
    pub supported: bool,
    /// Current live firmware `GetIntelligentSubMode()` value (`0` = idle/off, `1..=4` = active game tuning).
    pub active_submode: u32,
    /// Name of the currently detected running game triggering AI SubMode, if any.
    pub detected_game: Option<String>,
    /// Number of firmware entries loaded from `LENOVO_INTELLIGENT_OP_LIST`.
    pub op_list_count: usize,
    /// Number of valid installed games discovered from Windows `GameConfigStore`.
    pub game_store_count: usize,
    /// True when `%LOCALAPPDATA%\LenovoLegionToolkit\balancemode.json` is present and kept in sync.
    pub synced_with_llt: bool,
}

/// Thread-safe handle to control and inspect the background `lenovo-ai-engine` worker.
#[derive(Clone)]
pub struct AiEngineHandle {
    enabled: Arc<AtomicBool>,
    custom_mode_enabled: Arc<AtomicBool>,
    status: Arc<RwLock<AiEngineStatus>>,
    wake_tx: Sender<()>,
    llt_sync: Arc<Mutex<LltSyncState>>,
}

impl AiEngineHandle {
    pub fn status(&self) -> AiEngineStatus {
        self.status.read().clone()
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    pub fn wake_sender(&self) -> Sender<()> {
        self.wake_tx.clone()
    }

    /// Updates the user's AI Engine preference, syncs `%LOCALAPPDATA%\LenovoLegionToolkit\balancemode.json`
    /// atomically (serialized under a mutex with mtime tracking), and wakes the background evaluator immediately.
    pub fn set_enabled(&self, enabled: bool) -> bool {
        self.enabled.store(enabled, Ordering::Relaxed);
        let synced = {
            let mut sync_state = self.llt_sync.lock();
            let ok = write_llt_ai_mode_if_present(enabled);
            if ok {
                sync_state.last_written_mtime = llt_balance_mode_mtime();
                sync_state.last_written_value = Some(enabled);
            }
            ok
        };
        {
            let mut st = self.status.write();
            st.enabled = enabled;
            st.synced_with_llt = synced || llt_balance_mode_path().is_some_and(|p| p.exists());
            if !enabled {
                st.detected_game = None;
            }
        }
        self.notify_state_changed();
        synced
    }

    pub fn set_custom_mode_enabled(&self, enabled: bool) {
        self.custom_mode_enabled.store(enabled, Ordering::Relaxed);
        self.notify_state_changed();
    }

    /// Wakes the AI Engine worker immediately (e.g. after Power Mode switch, Fn+Q, AC/DC change, or Tray action).
    pub fn notify_state_changed(&self) {
        let _ = self.wake_tx.try_send(());
    }
}

/// Returns `%LOCALAPPDATA%\LenovoLegionToolkit\balancemode.json` when `LOCALAPPDATA` is set.
pub fn llt_balance_mode_path() -> Option<PathBuf> {
    let local_app_data = std::env::var_os("LOCALAPPDATA")?;
    Some(
        PathBuf::from(local_app_data)
            .join("LenovoLegionToolkit")
            .join("balancemode.json"),
    )
}

fn llt_balance_mode_mtime() -> Option<SystemTime> {
    let path = llt_balance_mode_path()?;
    std::fs::metadata(path).ok()?.modified().ok()
}

/// Reads `AIModeEnabled` from Lenovo Legion Toolkit's `balancemode.json`, if present.
pub fn read_llt_ai_mode() -> Option<bool> {
    let path = llt_balance_mode_path()?;
    let raw = std::fs::read_to_string(path).ok()?;
    parse_llt_ai_mode(&raw)
}

/// Updates `AIModeEnabled` inside Lenovo Legion Toolkit's `balancemode.json` atomically via
/// temp-file + `atomic_replace_file` if that file already exists.
/// Returns `true` when the file existed and was updated cleanly.
pub fn write_llt_ai_mode_if_present(enabled: bool) -> bool {
    let Some(path) = llt_balance_mode_path() else {
        return false;
    };
    if !path.exists() || reject_reparse_point(&path).is_err() {
        return false;
    }
    let existing = std::fs::read_to_string(&path).unwrap_or_default();
    let updated = update_llt_ai_mode_json(&existing, enabled);
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp_path = path.with_file_name(format!("balancemode.{pid}.{nanos}.tmp"));
    if reject_reparse_point(&tmp_path).is_err() {
        return false;
    }
    let written = (|| -> std::io::Result<()> {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        f.write_all(updated.as_bytes())?;
        f.sync_all()?;
        Ok(())
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp_path);
        return false;
    }
    if atomic_replace_file(&tmp_path, &path).is_err() {
        let _ = std::fs::remove_file(&tmp_path);
        return false;
    }
    true
}

struct JsonObjectInfo {
    close_brace: usize,
    has_any_entry: bool,
    last_entry_end: usize,
    ai_mode_span: Option<(usize, usize, Option<bool>)>,
}

struct JsonScanner<'a> {
    src: &'a [u8],
    pos: usize,
}

impl<'a> JsonScanner<'a> {
    fn new(s: &'a str) -> Self {
        Self {
            src: s.as_bytes(),
            pos: 0,
        }
    }

    fn peek(&self) -> Option<u8> {
        self.src.get(self.pos).copied()
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\r' | b'\n')) {
            self.pos += 1;
        }
    }

    fn expect_byte(&mut self, expected: u8) -> Option<()> {
        if self.peek() == Some(expected) {
            self.pos += 1;
            Some(())
        } else {
            None
        }
    }

    fn parse_hex4(&mut self) -> Option<u16> {
        if self.pos + 4 > self.src.len() {
            return None;
        }
        let slice = &self.src[self.pos..self.pos + 4];
        let mut val = 0u16;
        for &b in slice {
            let d = match b {
                b'0'..=b'9' => (b - b'0') as u16,
                b'a'..=b'f' => (b - b'a' + 10) as u16,
                b'A'..=b'F' => (b - b'A' + 10) as u16,
                _ => return None,
            };
            val = (val << 4) | d;
        }
        self.pos += 4;
        Some(val)
    }

    fn parse_string(&mut self) -> Option<String> {
        self.expect_byte(b'"')?;
        let mut out = String::new();
        while let Some(b) = self.peek() {
            self.pos += 1;
            match b {
                b'"' => return Some(out),
                b'\\' => {
                    let esc = self.peek()?;
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000C}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let code = self.parse_hex4()?;
                            if (0xD800..=0xDBFF).contains(&code) {
                                self.expect_byte(b'\\')?;
                                self.expect_byte(b'u')?;
                                let low = self.parse_hex4()?;
                                if !(0xDC00..=0xDFFF).contains(&low) {
                                    return None;
                                }
                                let cp = 0x10000
                                    + (((code as u32 - 0xD800) << 10) | (low as u32 - 0xDC00));
                                out.push(char::from_u32(cp)?);
                            } else if (0xDC00..=0xDFFF).contains(&code) {
                                return None;
                            } else {
                                out.push(char::from_u32(code as u32)?);
                            }
                        }
                        _ => return None,
                    }
                }
                0x00..=0x1F => return None,
                0x20..=0x7F => out.push(b as char),
                _ => {
                    // Valid UTF-8 multi-byte sequence inside `&str`: step back 1 byte and decode char.
                    self.pos -= 1;
                    let tail = std::str::from_utf8(&self.src[self.pos..]).ok()?;
                    let ch = tail.chars().next()?;
                    out.push(ch);
                    self.pos += ch.len_utf8();
                }
            }
        }
        None
    }

    fn parse_literal(&mut self, lit: &[u8]) -> Option<()> {
        if self.src.get(self.pos..self.pos + lit.len()) == Some(lit) {
            self.pos += lit.len();
            Some(())
        } else {
            None
        }
    }

    fn parse_number(&mut self) -> Option<()> {
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        match self.peek()? {
            b'0' => self.pos += 1,
            b'1'..=b'9' => {
                self.pos += 1;
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.pos += 1;
                }
            }
            _ => return None,
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return None;
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return None;
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        Some(())
    }

    fn parse_value(&mut self, depth: usize) -> Option<Option<bool>> {
        if depth > 32 {
            return None;
        }
        self.skip_ws();
        match self.peek()? {
            b't' => {
                self.parse_literal(b"true")?;
                Some(Some(true))
            }
            b'f' => {
                self.parse_literal(b"false")?;
                Some(Some(false))
            }
            b'n' => {
                self.parse_literal(b"null")?;
                Some(None)
            }
            b'"' => {
                let _ = self.parse_string()?;
                Some(None)
            }
            b'[' => {
                self.pos += 1;
                self.skip_ws();
                if self.peek() == Some(b']') {
                    self.pos += 1;
                    return Some(None);
                }
                loop {
                    let _ = self.parse_value(depth + 1)?;
                    self.skip_ws();
                    match self.peek()? {
                        b',' => {
                            self.pos += 1;
                            self.skip_ws();
                        }
                        b']' => {
                            self.pos += 1;
                            return Some(None);
                        }
                        _ => return None,
                    }
                }
            }
            b'{' => {
                let _ = self.parse_object(depth + 1)?;
                Some(None)
            }
            b'-' | b'0'..=b'9' => {
                self.parse_number()?;
                Some(None)
            }
            _ => None,
        }
    }

    fn parse_object(&mut self, depth: usize) -> Option<JsonObjectInfo> {
        if depth > 32 {
            return None;
        }
        self.skip_ws();
        self.expect_byte(b'{')?;
        self.skip_ws();
        if self.peek() == Some(b'}') {
            let close_brace = self.pos;
            self.pos += 1;
            return Some(JsonObjectInfo {
                close_brace,
                has_any_entry: false,
                last_entry_end: close_brace,
                ai_mode_span: None,
            });
        }

        let mut ai_mode_span = None;
        let last_entry_end;
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            self.skip_ws();
            self.expect_byte(b':')?;
            self.skip_ws();
            let val_start = self.pos;
            let bool_val = self.parse_value(depth + 1)?;
            let val_end = self.pos;
            if depth == 0 && key == "AIModeEnabled" {
                ai_mode_span = Some((val_start, val_end, bool_val));
            }
            self.skip_ws();
            match self.peek()? {
                b',' => {
                    self.pos += 1;
                }
                b'}' => {
                    last_entry_end = val_end;
                    let close_brace = self.pos;
                    self.pos += 1;
                    return Some(JsonObjectInfo {
                        close_brace,
                        has_any_entry: true,
                        last_entry_end,
                        ai_mode_span,
                    });
                }
                _ => return None,
            }
        }
    }
}

fn parse_root_object(json: &str) -> Option<(&str, JsonObjectInfo)> {
    let clean = json.strip_prefix('\u{feff}').unwrap_or(json);
    let mut scanner = JsonScanner::new(clean);
    let info = scanner.parse_object(0)?;
    scanner.skip_ws();
    if scanner.pos != clean.len() {
        return None;
    }
    Some((clean, info))
}

/// Strictly parses top-level `"AIModeEnabled": true|false` from a valid JSON object
/// (tolerating optional UTF-8 BOM & JSON whitespace; rejects nested keys, strings, comments,
/// trailing commas, and malformed JSON).
pub fn parse_llt_ai_mode(json: &str) -> Option<bool> {
    let (_, info) = parse_root_object(json)?;
    info.ai_mode_span.and_then(|(_, _, b)| b)
}

/// Updates top-level `"AIModeEnabled"` inside a valid JSON object while preserving all other
/// keys and formatting. Falls back to a minimal clean document if `existing` is empty or invalid.
pub fn update_llt_ai_mode_json(existing: &str, enabled: bool) -> String {
    let replacement = if enabled { "true" } else { "false" };
    if let Some((clean, info)) = parse_root_object(existing) {
        if let Some((val_start, val_end, _)) = info.ai_mode_span {
            let mut out = String::with_capacity(clean.len() + 5);
            out.push_str(&clean[..val_start]);
            out.push_str(replacement);
            out.push_str(&clean[val_end..]);
            return out;
        }
        let mut out = String::with_capacity(clean.len() + 32);
        if info.has_any_entry {
            out.push_str(&clean[..info.last_entry_end]);
            out.push_str(",\r\n  \"AIModeEnabled\": ");
            out.push_str(replacement);
            out.push_str(&clean[info.last_entry_end..]);
        } else {
            out.push_str(&clean[..info.close_brace]);
            out.push_str("\"AIModeEnabled\": ");
            out.push_str(replacement);
            out.push_str(&clean[info.close_brace..]);
        }
        return out;
    }
    format!("{{\r\n  \"AIModeEnabled\": {replacement}\r\n}}")
}

/// Normalizes a filename or full Windows path into a lowercase executable stem without `.exe`.
pub fn normalize_exe_stem(name_or_path: &str) -> Option<String> {
    let trimmed = name_or_path.trim().trim_matches('"');
    if trimmed.is_empty() {
        return None;
    }
    let file_part = trimmed
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(trimmed)
        .trim();
    if file_part.is_empty() {
        return None;
    }
    let lower = file_part.to_ascii_lowercase();
    let stem = lower.strip_suffix(".exe").unwrap_or(&lower).trim();
    if stem.is_empty() {
        None
    } else {
        Some(stem.to_string())
    }
}

/// Denylist of common non-game apps (browsers, comms, media players, editors, generic launchers)
/// that Windows `GameConfigStore` sometimes registers automatically. Only applied to
/// `GameConfigStore` entries — never to firmware's explicit `LENOVO_INTELLIGENT_OP_LIST`.
pub fn is_denylisted_non_game_stem(stem: &str) -> bool {
    let s = stem.trim().to_ascii_lowercase();
    matches!(
        s.as_str(),
        // Browsers
        "chrome"
            | "msedge"
            | "firefox"
            | "brave"
            | "opera"
            | "operagx"
            | "vivaldi"
            | "arc"
            | "waterfox"
            | "librewolf"
            | "tor"
            | "iexplore"
            // Comms / Media / Streaming
            | "discord"
            | "discordcanary"
            | "discordptb"
            | "slack"
            | "teams"
            | "ms-teams"
            | "zoom"
            | "skype"
            | "telegram"
            | "whatsapp"
            | "signal"
            | "vlc"
            | "mpv"
            | "potplayermini"
            | "potplayermini64"
            | "mpc-hc"
            | "mpc-hc64"
            | "wmplayer"
            | "spotify"
            | "itunes"
            | "obs"
            | "obs32"
            | "obs64"
            | "streamlabs"
            | "audacity"
            | "plex"
            | "kodi"
            // Generic launchers / stores / system tools / editors
            | "launcher"
            | "gamelauncher"
            | "play"
            | "start"
            | "setup"
            | "installer"
            | "uninstall"
            | "unins000"
            | "updater"
            | "update"
            | "patcher"
            | "bootstrapper"
            | "crashhandler"
            | "crashpad_handler"
            | "steam"
            | "steamwebhelper"
            | "epicgameslauncher"
            | "epicwebhelper"
            | "battle.net"
            | "blizzardupdateagent"
            | "agent"
            | "origin"
            | "eadesktop"
            | "ealocalhostsvc"
            | "ubisoftconnect"
            | "upc"
            | "galaxyclient"
            | "riotclientservices"
            | "riotclientux"
            | "xboxpcapp"
            | "xboxapp"
            | "playnite"
            | "heroic"
            | "lutris"
            | "code"
            | "devenv"
            | "explorer"
            | "cmd"
            | "powershell"
            | "pwsh"
            | "wt"
            | "windowsterminal"
            | "notepad"
            | "notepad++"
            | "taskmgr"
            | "regedit"
            | "msiexec"
            | "python"
            | "pythonw"
            | "node"
            | "java"
            | "javaw"
            | "dotnet"
    )
}

/// Checks whether a Windows path resides on a local fixed drive (`DRIVE_FIXED`), avoiding
/// `Path::exists()` stalls on UNC or mapped network drives.
fn is_local_fixed_path(full_path: &str) -> bool {
    if full_path.is_empty() || full_path.starts_with("\\\\") || full_path.starts_with("//") {
        return false;
    }
    let bytes = full_path.as_bytes();
    if bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        let root = format!("{}:\\", bytes[0] as char);
        let wide: Vec<u16> = root.encode_utf16().chain(std::iter::once(0)).collect();
        let dtype = unsafe { GetDriveTypeW(PCWSTR(wide.as_ptr())) };
        return dtype == DRIVE_FIXED;
    }
    false
}

/// Exact matching policy matching Lenovo Legion Toolkit's `AIController.EnableAsync()` + `GameAutoListener`:
/// 1. If a running process matches an entry in WMI `LENOVO_INTELLIGENT_OP_LIST`, return its firmware SubMode (`1..=4`).
/// 2. Otherwise, if a running process matches an installed game in Windows `GameConfigStore`
///    (excluding denylisted non-game apps), return SubMode `1`.
/// 3. Otherwise, no game is running (`None` -> SubMode `0`).
pub fn match_running_game(
    running_stems: &HashSet<String>,
    op_list: &BTreeMap<String, (String, u32)>,
    game_store: &BTreeMap<String, String>,
) -> Option<(u32, String)> {
    // Pass 1: firmware-tuned game list (gives optimal SubMode 1..4 per title)
    for (stem, (display_name, submode)) in op_list {
        if running_stems.contains(stem) {
            return Some((*submode, display_name.clone()));
        }
    }
    // Pass 2: Windows GameConfigStore (any non-denylisted game -> SubMode 1)
    for (stem, display_name) in game_store {
        if !is_denylisted_non_game_stem(stem) && running_stems.contains(stem) {
            return Some((1, display_name.clone()));
        }
    }
    None
}

/// Reads installed games from `HKCU\System\GameConfigStore\Children\*\MatchedExeFullPath`
/// (exact native Rust equivalent of LLT's `GameConfigStoreDetector.cs`), filtering to local
/// executables that currently exist on disk (skipping UNC/network paths to avoid stalls).
pub fn read_game_config_store() -> BTreeMap<String, String> {
    let mut games = BTreeMap::new();
    let subkey_w: Vec<u16> = "System\\GameConfigStore\\Children\0"
        .encode_utf16()
        .collect();

    unsafe {
        let mut root = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey_w.as_ptr()),
            0,
            KEY_READ,
            &mut root,
        ) != ERROR_SUCCESS
        {
            return games;
        }

        let mut index = 0u32;
        let mut name_buf = [0u16; 260];
        let val_name_w: Vec<u16> = "MatchedExeFullPath\0".encode_utf16().collect();

        loop {
            let mut name_len = name_buf.len() as u32;
            let status = RegEnumKeyExW(
                root,
                index,
                PWSTR(name_buf.as_mut_ptr()),
                &mut name_len,
                None,
                PWSTR::null(),
                None,
                None,
            );
            if status == ERROR_NO_MORE_ITEMS {
                break;
            }
            index += 1;
            if status != ERROR_SUCCESS {
                continue;
            }

            let mut child = HKEY::default();
            if RegOpenKeyExW(
                root,
                PCWSTR(name_buf.as_ptr()),
                0,
                KEY_READ,
                &mut child,
            ) != ERROR_SUCCESS
            {
                continue;
            }

            let mut reg_type = REG_VALUE_TYPE::default();
            let mut byte_len = 0u32;
            let q1 = RegQueryValueExW(
                child,
                PCWSTR(val_name_w.as_ptr()),
                None,
                Some(&mut reg_type),
                None,
                Some(&mut byte_len),
            );
            if q1 == ERROR_SUCCESS && reg_type == REG_SZ && (4..=8192).contains(&byte_len) {
                let mut raw_bytes = vec![0u8; byte_len as usize];
                let q2 = RegQueryValueExW(
                    child,
                    PCWSTR(val_name_w.as_ptr()),
                    None,
                    Some(&mut reg_type),
                    Some(raw_bytes.as_mut_ptr()),
                    Some(&mut byte_len),
                );
                if q2 == ERROR_SUCCESS {
                    let u16_len = (byte_len as usize) / 2;
                    let mut wide = Vec::with_capacity(u16_len);
                    for &chunk in raw_bytes[..u16_len * 2].as_chunks::<2>().0 {
                        wide.push(u16::from_le_bytes(chunk));
                    }
                    while wide.last() == Some(&0) {
                        wide.pop();
                    }
                    let full_path = String::from_utf16_lossy(&wide);
                    if is_local_fixed_path(&full_path) && Path::new(&full_path).exists() {
                        if let Some(stem) = normalize_exe_stem(&full_path) {
                            if !is_denylisted_non_game_stem(&stem) {
                                let display = Path::new(&full_path)
                                    .file_name()
                                    .map(|f| f.to_string_lossy().into_owned())
                                    .unwrap_or_else(|| stem.clone());
                                games.entry(stem).or_insert(display);
                            }
                        }
                    }
                }
            }

            let _ = RegCloseKey(child);
        }

        let _ = RegCloseKey(root);
    }

    games
}

/// Fast Win32 ToolHelp process snapshot returning lowercase executable stems (no `.exe`).
/// Does not require `OpenProcess` handles, so anti-cheat protected games are detected reliably.
fn snapshot_running_process_stems() -> HashSet<String> {
    let mut stems = HashSet::with_capacity(192);
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return stems;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        if Process32FirstW(snap, &mut entry).is_ok() {
            loop {
                let nul_pos = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let exe = String::from_utf16_lossy(&entry.szExeFile[..nul_pos]);
                if let Some(stem) = normalize_exe_stem(&exe) {
                    stems.insert(stem);
                }
                if Process32NextW(snap, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }
    stems
}

fn build_op_list_map(entries: Vec<IntelligentOpEntry>) -> BTreeMap<String, (String, u32)> {
    let mut map = BTreeMap::new();
    for entry in entries {
        if entry.submode == 0 {
            continue;
        }
        if let Some(stem) = normalize_exe_stem(&entry.process_name) {
            map.entry(stem)
                .or_insert((entry.process_name, entry.submode));
        }
    }
    map
}

/// Spawns the continuous Balanced AI Engine controller thread (`lenovo-ai-engine`), matching
/// Lenovo Legion Toolkit's `AIController.cs`:
/// - Only applies `SetIntelligentSubMode(1..=4)` when **AI Engine is enabled** AND **on AC**
///   AND **Power Mode == Balanced** AND **a game is running** (from `LENOVO_INTELLIGENT_OP_LIST`
///   or Windows `GameConfigStore`).
/// - Automatically resets `SetIntelligentSubMode(0)` when the game exits, AC is unplugged, or
///   AI Engine is turned off while in Balanced mode.
pub fn spawn_ai_engine(
    hw: Arc<HardwareController>,
    shared_power_mode: Arc<RwLock<Option<PowerMode>>>,
    system_suspended: Arc<AtomicBool>,
    stop_flag: Arc<AtomicBool>,
    supported: bool,
    initial_enabled: bool,
    initial_submode: u32,
) -> AiEngineHandle {
    let (wake_tx, wake_rx) = bounded::<()>(8);
    let enabled = Arc::new(AtomicBool::new(initial_enabled));
    let custom_mode_enabled = Arc::new(AtomicBool::new(false));
    let llt_present = llt_balance_mode_path().is_some_and(|p| p.exists());
    let llt_sync = Arc::new(Mutex::new(LltSyncState {
        last_written_mtime: llt_balance_mode_mtime(),
        last_written_value: Some(initial_enabled),
    }));

    let status = Arc::new(RwLock::new(AiEngineStatus {
        enabled: initial_enabled,
        supported,
        active_submode: initial_submode,
        detected_game: None,
        op_list_count: 0,
        game_store_count: 0,
        synced_with_llt: llt_present,
    }));

    let handle = AiEngineHandle {
        enabled: Arc::clone(&enabled),
        custom_mode_enabled: Arc::clone(&custom_mode_enabled),
        status: Arc::clone(&status),
        wake_tx,
        llt_sync: Arc::clone(&llt_sync),
    };

    let _ = std::thread::Builder::new()
        .name("lenovo-ai-engine".into())
        .spawn(move || {
            run_ai_engine_loop(
                hw,
                shared_power_mode,
                system_suspended,
                stop_flag,
                supported,
                enabled,
                custom_mode_enabled,
                status,
                llt_sync,
                wake_rx,
            );
        });

    handle
}

#[allow(clippy::too_many_arguments)]
fn run_ai_engine_loop(
    hw: Arc<HardwareController>,
    shared_power_mode: Arc<RwLock<Option<PowerMode>>>,
    system_suspended: Arc<AtomicBool>,
    stop_flag: Arc<AtomicBool>,
    supported: bool,
    enabled: Arc<AtomicBool>,
    custom_mode_enabled: Arc<AtomicBool>,
    status: Arc<RwLock<AiEngineStatus>>,
    llt_sync: Arc<Mutex<LltSyncState>>,
    wake_rx: Receiver<()>,
) {
    if !supported {
        return;
    }

    let op_list = build_op_list_map(hw.read_intelligent_op_list());
    let init_on_ac = read_ac_online();
    let init_mode = *shared_power_mode.read();
    let init_should_scan =
        enabled.load(Ordering::Relaxed) && init_on_ac && init_mode == Some(PowerMode::Balanced);
    let mut game_store = if init_should_scan {
        read_game_config_store()
    } else {
        BTreeMap::new()
    };
    let mut store_loaded = init_should_scan;
    let mut last_store_refresh = Instant::now();
    let mut last_seen_llt_mtime = llt_sync.lock().last_written_mtime;

    {
        let mut st = status.write();
        st.op_list_count = op_list.len();
        st.game_store_count = game_store.len();
    }

    tracing::info!(
        "AI Engine controller started (enabled={}, op_list={}, game_store={})",
        enabled.load(Ordering::Relaxed),
        op_list.len(),
        game_store.len()
    );

    let mut force_eval = true;
    let mut cached_submode = status.read().active_submode;
    let mut last_power_mode = init_mode;
    let mut last_on_ac = init_on_ac;
    let mut last_enabled = enabled.load(Ordering::Relaxed);

    while !stop_flag.load(Ordering::Relaxed) {
        if system_suspended.load(Ordering::Relaxed) {
            match wake_rx.recv_timeout(Duration::from_millis(1000)) {
                Ok(()) => {
                    while wake_rx.try_recv().is_ok() {}
                    force_eval = true;
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            continue;
        }

        // Two-way sync if user changed AIModeEnabled directly in Lenovo Legion Toolkit
        {
            let mut sync_state = llt_sync.lock();
            if let Some(disk_mtime) = llt_balance_mode_mtime() {
                if Some(disk_mtime) != last_seen_llt_mtime
                    && Some(disk_mtime) != sync_state.last_written_mtime
                {
                    last_seen_llt_mtime = Some(disk_mtime);
                    if let Some(llt_val) = read_llt_ai_mode() {
                        let changed_from_written = sync_state.last_written_value != Some(llt_val);
                        sync_state.last_written_mtime = Some(disk_mtime);
                        sync_state.last_written_value = Some(llt_val);
                        if changed_from_written {
                            let prev = enabled.swap(llt_val, Ordering::Relaxed);
                            if prev != llt_val {
                                tracing::info!(
                                    "AI Engine preference synced from Legion Toolkit balancemode.json -> {llt_val}"
                                );
                                status.write().enabled = llt_val;
                                force_eval = true;
                            }
                        }
                    }
                }
            }
        }

        // Purely local checks first (zero WMI traffic when idle so Lenovo ACPI WMI never wakes dGPU!)
        let is_enabled = enabled.load(Ordering::Relaxed);
        let custom_opt_in = custom_mode_enabled.load(Ordering::Relaxed);
        let on_ac = read_ac_online();
        let power_mode = *shared_power_mode.read();

        // Only scan Windows GameConfigStore when AI Engine is actively eligible (AC + Balanced, or Custom when opted in)
        let mode_allows_ai = power_mode == Some(PowerMode::Balanced)
            || (custom_opt_in && power_mode == Some(PowerMode::Custom));
        let effective_enabled = match power_mode {
            Some(PowerMode::Custom) => custom_opt_in,
            _ => is_enabled,
        };
        let eligible_for_ai = effective_enabled && on_ac && mode_allows_ai;
        if eligible_for_ai
            && (!store_loaded || last_store_refresh.elapsed() >= Duration::from_secs(30))
        {
            game_store = read_game_config_store();
            store_loaded = true;
            last_store_refresh = Instant::now();
            status.write().game_store_count = game_store.len();
        }

        let matched = if eligible_for_ai {
            let running = snapshot_running_process_stems();
            match_running_game(&running, &op_list, &game_store)
        } else {
            None
        };
        let desired_submode = matched.as_ref().map(|(m, _)| *m).unwrap_or(0);

        let needs_wmi = should_sync_ai_wmi(
            force_eval,
            effective_enabled,
            last_enabled,
            on_ac,
            last_on_ac,
            power_mode,
            last_power_mode,
            desired_submode,
            cached_submode,
        );

        if needs_wmi {
            force_eval = false;
            cached_submode = evaluate_once(
                &hw,
                &shared_power_mode,
                effective_enabled,
                custom_opt_in,
                on_ac,
                &op_list,
                &game_store,
                matched,
                cached_submode,
                &status,
            );
            last_power_mode = *shared_power_mode.read();
            last_on_ac = on_ac;
            last_enabled = effective_enabled;
        } else {
            last_power_mode = power_mode;
            last_on_ac = on_ac;
            last_enabled = effective_enabled;
            let mut st = status.write();
            st.enabled = is_enabled;
            st.detected_game = matched.map(|(_, g)| g);
        }

        match wake_rx.recv_timeout(Duration::from_millis(2500)) {
            Ok(()) => {
                // Drain coalesced wake signals
                while wake_rx.try_recv().is_ok() {}
                force_eval = true;
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }

    // Clean shutdown parity with LLT AIController.StopAsync(): release active SubMode if still in Balanced
    if cached_submode != 0 {
        if let Ok(Some(PowerMode::Balanced)) = hw.get_power_mode_live() {
            if hw.get_intelligent_submode().unwrap_or(cached_submode) != 0 {
                let _ = hw.set_intelligent_submode(0);
            }
        }
    }
}

/// Pure transition guard matching Lenovo Legion Toolkit's event-driven `AIController.cs`:
/// avoids calling `LENOVO_GAMEZONE_DATA` WMI methods on idle 2.5s ticks (which on Lenovo
/// BIOSes can wake the dGPU from D3Cold sleep), syncing firmware ONLY on real state transitions
/// and skipping WMI completely while AI Engine is disabled and SubMode is already 0.
#[allow(clippy::too_many_arguments)]
pub fn should_sync_ai_wmi(
    force_eval: bool,
    is_enabled: bool,
    last_enabled: bool,
    on_ac: bool,
    last_on_ac: bool,
    power_mode: Option<PowerMode>,
    last_power_mode: Option<PowerMode>,
    desired_submode: u32,
    cached_submode: u32,
) -> bool {
    if !is_enabled && cached_submode == 0 {
        return false;
    }
    if desired_submode != cached_submode {
        return true;
    }
    if is_enabled != last_enabled || on_ac != last_on_ac || power_mode != last_power_mode {
        return true;
    }
    if force_eval
        && (cached_submode != 0
            || (is_enabled
                && on_ac
                && power_mode == Some(PowerMode::Balanced)
                && desired_submode != 0))
    {
        return true;
    }
    false
}

#[allow(clippy::too_many_arguments)]
fn evaluate_once(
    hw: &HardwareController,
    shared_power_mode: &RwLock<Option<PowerMode>>,
    is_enabled: bool,
    custom_opt_in: bool,
    on_ac: bool,
    op_list: &BTreeMap<String, (String, u32)>,
    game_store: &BTreeMap<String, String>,
    pre_matched: Option<(u32, String)>,
    cached_submode: u32,
    status: &RwLock<AiEngineStatus>,
) -> u32 {
    let power_mode = hw
        .get_power_mode_live()
        .ok()
        .flatten()
        .or_else(|| *shared_power_mode.read());

    let mode_allows_ai = power_mode == Some(PowerMode::Balanced)
        || (custom_opt_in && power_mode == Some(PowerMode::Custom));
    if !mode_allows_ai {
        let mut st = status.write();
        st.enabled = is_enabled;
        st.active_submode = 0;
        st.detected_game = None;
        return 0;
    }

    let current_submode = match hw.get_intelligent_submode() {
        Ok(m) => m,
        Err(err) => {
            tracing::debug!(
                "AI Engine failed to read GetIntelligentSubMode (retaining {cached_submode}): {err}"
            );
            cached_submode
        }
    };

    let effective_match = if is_enabled && on_ac {
        pre_matched.or_else(|| {
            let running = snapshot_running_process_stems();
            match_running_game(&running, op_list, game_store)
        })
    } else {
        None
    };

    let (final_submode, final_game) = match effective_match {
        Some((target_submode, game_name)) => {
            if current_submode != target_submode {
                if current_submode != 0 {
                    let _ = hw.set_intelligent_submode(0);
                }
                match hw.set_intelligent_submode(target_submode) {
                    Ok(actual) => {
                        tracing::info!(
                            "AI Engine activated SubMode {actual} for running game '{game_name}'"
                        );
                        (actual, Some(game_name))
                    }
                    Err(err) => {
                        tracing::warn!("AI Engine failed to set SubMode {target_submode}: {err}");
                        (current_submode, Some(game_name))
                    }
                }
            } else {
                (current_submode, Some(game_name))
            }
        }
        None => {
            if current_submode != 0 {
                match hw.set_intelligent_submode(0) {
                    Ok(actual) => {
                        tracing::info!("AI Engine reset SubMode -> {actual}");
                        (actual, None)
                    }
                    Err(err) => {
                        tracing::warn!("AI Engine failed to reset SubMode to 0: {err}");
                        (current_submode, None)
                    }
                }
            } else {
                (0, None)
            }
        }
    };

    let mut st = status.write();
    st.enabled = is_enabled;
    st.active_submode = final_submode;
    st.detected_game = final_game;
    final_submode
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_updates_llt_balancemode_json() {
        let sample = "\u{feff}{\r\n  \"AIModeEnabled\": true\r\n}";
        assert_eq!(parse_llt_ai_mode(sample), Some(true));

        let toggled_off = update_llt_ai_mode_json(sample, false);
        assert_eq!(parse_llt_ai_mode(&toggled_off), Some(false));
        assert!(toggled_off.contains("\"AIModeEnabled\": false"));

        let extra_fields = "{\n  \"OtherFlag\": 42,\n  \"AIModeEnabled\": false\n}";
        let toggled_on = update_llt_ai_mode_json(extra_fields, true);
        assert_eq!(parse_llt_ai_mode(&toggled_on), Some(true));
        assert!(toggled_on.contains("\"OtherFlag\": 42"));

        // Nested key, string literal, trailing comma, or malformed JSON must NOT match
        assert_eq!(
            parse_llt_ai_mode(r#"{"nested": {"AIModeEnabled": true}}"#),
            None
        );
        assert_eq!(
            parse_llt_ai_mode(r#"{"note": "\"AIModeEnabled\": true"}"#),
            None
        );
        assert_eq!(parse_llt_ai_mode(r#"{"AIModeEnabled": "true"}"#), None);
        assert_eq!(parse_llt_ai_mode(r#"{"AIModeEnabled": true,}"#), None);
        assert_eq!(parse_llt_ai_mode(r#"{"AIModeEnabled": trueish}"#), None);
        assert_eq!(parse_llt_ai_mode("not json"), None);

        // Updating a document where nested key appears first must update ONLY the top-level key
        let nested_and_top = r#"{"meta": {"AIModeEnabled": true}, "AIModeEnabled": false}"#;
        let updated = update_llt_ai_mode_json(nested_and_top, true);
        assert!(updated.contains(r#""meta": {"AIModeEnabled": true}"#));
        assert_eq!(parse_llt_ai_mode(&updated), Some(true));

        // Updating a valid object missing AIModeEnabled preserves existing keys
        let added = update_llt_ai_mode_json(r#"{"Other": 1}"#, true);
        assert_eq!(parse_llt_ai_mode(&added), Some(true));
        assert!(added.contains(r#""Other": 1"#));
        let added_empty = update_llt_ai_mode_json("{}", false);
        assert_eq!(parse_llt_ai_mode(&added_empty), Some(false));
    }

    #[test]
    fn denylist_blocks_non_game_apps_in_game_config_store_only() {
        assert!(is_denylisted_non_game_stem("chrome"));
        assert!(is_denylisted_non_game_stem("Discord"));
        assert!(is_denylisted_non_game_stem("vlc"));
        assert!(is_denylisted_non_game_stem("launcher"));
        assert!(!is_denylisted_non_game_stem("eldenring"));
        assert!(!is_denylisted_non_game_stem("cyberpunk2077"));

        let op_list = build_op_list_map(vec![IntelligentOpEntry {
            process_name: "launcher.exe".into(),
            submode: 3,
        }]);
        let mut store = BTreeMap::new();
        store.insert("discord".into(), "Discord.exe".into());
        store.insert("chrome".into(), "chrome.exe".into());
        store.insert("eldenring".into(), "eldenring.exe".into());

        let running_noise: HashSet<String> = ["discord".into(), "chrome".into()].into_iter().collect();
        assert_eq!(match_running_game(&running_noise, &op_list, &store), None);

        // Firmware OP list still matches explicitly even if stem is generic
        let running_op: HashSet<String> = ["launcher".into()].into_iter().collect();
        assert_eq!(
            match_running_game(&running_op, &op_list, &store),
            Some((3, "launcher.exe".into()))
        );
    }

    #[test]
    fn normalizes_paths_and_exe_names() {
        assert_eq!(
            normalize_exe_stem(r"C:\Program Files\Steam\cs2.exe").as_deref(),
            Some("cs2")
        );
        assert_eq!(normalize_exe_stem("Dota2.EXE").as_deref(), Some("dota2"));
        assert_eq!(normalize_exe_stem("  \"Cyberpunk2077\" "), Some("cyberpunk2077".into()));
        assert_eq!(normalize_exe_stem("   "), None);
    }

    #[test]
    fn matches_op_list_before_game_config_store() {
        let op_list = build_op_list_map(vec![
            IntelligentOpEntry {
                process_name: "dota2.exe".into(),
                submode: 4,
            },
            IntelligentOpEntry {
                process_name: "FortniteClient-Win64-Shipping.exe".into(),
                submode: 2,
            },
        ]);
        let mut store = BTreeMap::new();
        store.insert("dota2".into(), "dota2.exe".into());
        store.insert("eldenring".into(), "eldenring.exe".into());

        // Desktop idle -> None (SubMode 0)
        let idle: HashSet<String> = ["explorer".into(), "chrome".into()].into_iter().collect();
        assert_eq!(match_running_game(&idle, &op_list, &store), None);

        // Game in both OP list and GameConfigStore -> OP list wins with BIOS-tuned SubMode 4
        let dota: HashSet<String> = ["explorer".into(), "dota2".into()].into_iter().collect();
        assert_eq!(
            match_running_game(&dota, &op_list, &store),
            Some((4, "dota2.exe".into()))
        );

        // Game only in Windows GameConfigStore -> SubMode 1 (LLT default)
        let elden: HashSet<String> = ["eldenring".into()].into_iter().collect();
        assert_eq!(
            match_running_game(&elden, &op_list, &store),
            Some((1, "eldenring.exe".into()))
        );
    }

    #[test]
    fn ai_engine_transition_policy_skips_idle_wmi() {
        // Steady idle desktop in Balanced on AC with AI enabled -> ZERO WMI calls!
        assert!(!should_sync_ai_wmi(
            false,
            true,
            true,
            true,
            true,
            Some(PowerMode::Balanced),
            Some(PowerMode::Balanced),
            0,
            0,
        ));
        // Game starts -> desired_submode 0 -> 1 triggers WMI sync
        assert!(should_sync_ai_wmi(
            false,
            true,
            true,
            true,
            true,
            Some(PowerMode::Balanced),
            Some(PowerMode::Balanced),
            1,
            0,
        ));
        // Game exits -> desired_submode 1 -> 0 triggers WMI sync
        assert!(should_sync_ai_wmi(
            false,
            true,
            true,
            true,
            true,
            Some(PowerMode::Balanced),
            Some(PowerMode::Balanced),
            0,
            1,
        ));
        // AC unplugged -> triggers WMI sync
        assert!(should_sync_ai_wmi(
            false,
            true,
            true,
            false,
            true,
            Some(PowerMode::Balanced),
            Some(PowerMode::Balanced),
            0,
            0,
        ));
        // User toggles AI Engine off while SubMode active -> triggers WMI reset
        assert!(should_sync_ai_wmi(
            false,
            false,
            true,
            true,
            true,
            Some(PowerMode::Balanced),
            Some(PowerMode::Balanced),
            0,
            1,
        ));
    }

    #[test]
    fn ai_engine_skips_wmi_when_disabled_and_submode_zero() {
        // When AI Engine is disabled and SubMode is already 0, neither AC changes nor power mode
        // changes nor force_eval should trigger WMI traffic (never wake sleeping dGPU).
        assert!(!should_sync_ai_wmi(
            true,
            false,
            false,
            false,
            true,
            Some(PowerMode::Quiet),
            Some(PowerMode::Balanced),
            0,
            0,
        ));
        assert!(!should_sync_ai_wmi(
            false,
            false,
            true,
            true,
            true,
            Some(PowerMode::Balanced),
            Some(PowerMode::Balanced),
            0,
            0,
        ));
    }
}
