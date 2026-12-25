use std::collections::{BTreeMap, HashSet};
use std::mem::size_of;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use crossbeam_channel::{bounded, Receiver, RecvTimeoutError, Sender};
use parking_lot::RwLock;
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
    REG_SZ, REG_VALUE_TYPE,
};

use crate::config::reject_reparse_point;
use crate::hardware::gamezone::{IntelligentOpEntry, PowerMode};
use crate::hardware::telemetry::read_ac_online;
use crate::hardware::HardwareController;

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
    status: Arc<RwLock<AiEngineStatus>>,
    wake_tx: Sender<()>,
    last_written_llt_mtime: Arc<RwLock<Option<SystemTime>>>,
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
    /// if installed, and wakes the background evaluator immediately.
    pub fn set_enabled(&self, enabled: bool) -> bool {
        self.enabled.store(enabled, Ordering::Relaxed);
        let synced = write_llt_ai_mode_if_present(enabled);
        if synced {
            *self.last_written_llt_mtime.write() = llt_balance_mode_mtime();
        }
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

/// Updates `AIModeEnabled` inside Lenovo Legion Toolkit's `balancemode.json` if that file already exists.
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
    std::fs::write(&path, updated).is_ok()
}

/// Parses `"AIModeEnabled": true|false` from a JSON document (tolerating UTF-8 BOM & arbitrary whitespace).
pub fn parse_llt_ai_mode(json: &str) -> Option<bool> {
    let s = json.strip_prefix('\u{feff}').unwrap_or(json);
    let key = "\"AIModeEnabled\"";
    let key_pos = s.find(key)?;
    let after_key = &s[key_pos + key.len()..];
    let colon_pos = after_key.find(':')?;
    let val = after_key[colon_pos + 1..].trim_start();
    if val.starts_with("true") {
        Some(true)
    } else if val.starts_with("false") {
        Some(false)
    } else {
        None
    }
}

/// Updates `"AIModeEnabled"` in-place inside an existing JSON string, preserving any other keys.
pub fn update_llt_ai_mode_json(existing: &str, enabled: bool) -> String {
    let replacement = if enabled { "true" } else { "false" };
    let clean = existing.strip_prefix('\u{feff}').unwrap_or(existing);
    let key = "\"AIModeEnabled\"";
    if let Some(key_pos) = clean.find(key) {
        let after_key_start = key_pos + key.len();
        if let Some(colon_rel) = clean[after_key_start..].find(':') {
            let after_colon = after_key_start + colon_rel + 1;
            let trimmed_rel = clean[after_colon..]
                .find(|c: char| !c.is_ascii_whitespace())
                .unwrap_or(0);
            let val_start = after_colon + trimmed_rel;
            let tail = &clean[val_start..];
            let old_len = if tail.starts_with("true") {
                Some(4)
            } else if tail.starts_with("false") {
                Some(5)
            } else {
                None
            };
            if let Some(len) = old_len {
                let mut out = String::with_capacity(clean.len() + 2);
                out.push_str(&clean[..val_start]);
                out.push_str(replacement);
                out.push_str(&clean[val_start + len..]);
                return out;
            }
        }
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

/// Exact matching policy matching Lenovo Legion Toolkit's `AIController.EnableAsync()` + `GameAutoListener`:
/// 1. If a running process matches an entry in WMI `LENOVO_INTELLIGENT_OP_LIST`, return its firmware SubMode (`1..=4`).
/// 2. Otherwise, if a running process matches an installed game in Windows `GameConfigStore`, return SubMode `1`.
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
    // Pass 2: Windows GameConfigStore (any game registered with Game Bar / Game Mode -> SubMode 1)
    for (stem, display_name) in game_store {
        if running_stems.contains(stem) {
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
                    let is_network_path =
                        full_path.starts_with("\\\\") || full_path.starts_with("//");
                    if !full_path.is_empty() && !is_network_path && Path::new(&full_path).exists() {
                        if let Some(stem) = normalize_exe_stem(&full_path) {
                            let display = Path::new(&full_path)
                                .file_name()
                                .map(|f| f.to_string_lossy().into_owned())
                                .unwrap_or_else(|| stem.clone());
                            games.entry(stem).or_insert(display);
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
    let llt_present = llt_balance_mode_path().is_some_and(|p| p.exists());
    let last_written_llt_mtime = Arc::new(RwLock::new(llt_balance_mode_mtime()));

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
        status: Arc::clone(&status),
        wake_tx,
        last_written_llt_mtime: Arc::clone(&last_written_llt_mtime),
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
                status,
                last_written_llt_mtime,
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
    status: Arc<RwLock<AiEngineStatus>>,
    last_written_llt_mtime: Arc<RwLock<Option<SystemTime>>>,
    wake_rx: Receiver<()>,
) {
    if !supported {
        return;
    }

    let op_list = build_op_list_map(hw.read_intelligent_op_list());
    let mut game_store = if enabled.load(Ordering::Relaxed) {
        read_game_config_store()
    } else {
        BTreeMap::new()
    };
    let mut store_loaded = enabled.load(Ordering::Relaxed);
    let mut last_store_refresh = Instant::now();
    let mut last_seen_llt_mtime = *last_written_llt_mtime.read();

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
    let mut last_power_mode = *shared_power_mode.read();
    let mut last_on_ac = read_ac_online();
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
        if let Some(disk_mtime) = llt_balance_mode_mtime() {
            let written_mtime = *last_written_llt_mtime.read();
            if Some(disk_mtime) != last_seen_llt_mtime && Some(disk_mtime) != written_mtime {
                last_seen_llt_mtime = Some(disk_mtime);
                if let Some(llt_val) = read_llt_ai_mode() {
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

        // Purely local checks first (zero WMI traffic when idle so Lenovo ACPI WMI never wakes dGPU!)
        let is_enabled = enabled.load(Ordering::Relaxed);

        // Only scan Windows GameConfigStore when AI Engine is actually enabled
        if is_enabled && (!store_loaded || last_store_refresh.elapsed() >= Duration::from_secs(30))
        {
            game_store = read_game_config_store();
            store_loaded = true;
            last_store_refresh = Instant::now();
            status.write().game_store_count = game_store.len();
        }

        let on_ac = read_ac_online();
        let power_mode = *shared_power_mode.read();

        let matched = if is_enabled && on_ac && power_mode == Some(PowerMode::Balanced) {
            let running = snapshot_running_process_stems();
            match_running_game(&running, &op_list, &game_store)
        } else {
            None
        };
        let desired_submode = matched.as_ref().map(|(m, _)| *m).unwrap_or(0);

        let needs_wmi = should_sync_ai_wmi(
            force_eval,
            is_enabled,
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
                is_enabled,
                on_ac,
                &op_list,
                &game_store,
                matched,
                &status,
            );
            last_power_mode = *shared_power_mode.read();
            last_on_ac = on_ac;
            last_enabled = is_enabled;
        } else {
            last_power_mode = power_mode;
            last_on_ac = on_ac;
            last_enabled = is_enabled;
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
            if hw.get_intelligent_submode().unwrap_or(0) != 0 {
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
    on_ac: bool,
    op_list: &BTreeMap<String, (String, u32)>,
    game_store: &BTreeMap<String, String>,
    pre_matched: Option<(u32, String)>,
    status: &RwLock<AiEngineStatus>,
) -> u32 {
    let power_mode = hw
        .get_power_mode_live()
        .ok()
        .flatten()
        .or_else(|| *shared_power_mode.read());

    if power_mode != Some(PowerMode::Balanced) {
        let mut st = status.write();
        st.enabled = is_enabled;
        st.active_submode = 0;
        st.detected_game = None;
        return 0;
    }

    let current_submode = hw.get_intelligent_submode().unwrap_or(0);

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
