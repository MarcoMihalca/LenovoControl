use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use crossbeam_channel::{bounded, select, Sender};
use parking_lot::RwLock;
use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, PeekMessageW, PostThreadMessageW,
    SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, HHOOK, KBDLLHOOKSTRUCT, MSG,
    PM_NOREMOVE, WH_KEYBOARD_LL, WM_KEYDOWN, WM_KEYUP, WM_QUIT, WM_SYSKEYDOWN, WM_SYSKEYUP,
};

use crate::hardware::energy_drv;

const VK_LSHIFT: u32 = 0xA0;
const VK_RSHIFT: u32 = 0xA1;
const VK_LCONTROL: u32 = 0xA2;
const VK_RCONTROL: u32 = 0xA3;
const VK_LMENU: u32 = 0xA4;
const VK_RMENU: u32 = 0xA5;

const ALL_MODIFIER_VKS: [i32; 6] = [
    VK_LSHIFT as i32,
    VK_RSHIFT as i32,
    VK_LCONTROL as i32,
    VK_RCONTROL as i32,
    VK_LMENU as i32,
    VK_RMENU as i32,
];

#[link(name = "user32")]
extern "system" {
    fn GetAsyncKeyState(v_key: i32) -> i16;
    fn OpenInputDesktop(dw_flags: u32, f_inherit: i32, dw_desired_access: u32) -> isize;
    fn CloseDesktop(h_desktop: isize) -> i32;
}

const DESKTOP_READOBJECTS: u32 = 0x0001;

static MODIFIER_MASK: AtomicU8 = AtomicU8::new(0);
static NEXT_HOOK_GEN: AtomicU64 = AtomicU64::new(1);
static HOOK_TX: RwLock<Option<(u64, Sender<bool>)>> = RwLock::new(None);

/// Maps Ctrl / Shift / Alt virtual-key codes to their bitmask position.
pub fn modifier_bit(vk_code: u32) -> Option<u8> {
    match vk_code {
        VK_LSHIFT => Some(1 << 0),
        VK_RSHIFT => Some(1 << 1),
        VK_LCONTROL => Some(1 << 2),
        VK_RCONTROL => Some(1 << 3),
        VK_LMENU => Some(1 << 4),
        VK_RMENU => Some(1 << 5),
        _ => None,
    }
}

/// Pure state transition helper for modifier key bitmask updates.
pub fn update_modifier_mask(current: u8, vk_code: u32, is_down: bool) -> (u8, bool) {
    let Some(bit) = modifier_bit(vk_code) else {
        return (current, current != 0);
    };
    let next = if is_down {
        current | bit
    } else {
        current & !bit
    };
    (next, next != 0)
}

/// Returns the bitmask of modifier bits recorded as down in `tracked` that are no longer
/// physically pressed in `physical`. Clearing via `fetch_and(!stuck)` avoids wiping keys
/// pressed concurrently on the hook thread.
pub fn reconcile_stuck_mask_bits(tracked: u8, physical: u8) -> u8 {
    tracked & !physical
}

fn is_input_desktop_accessible() -> bool {
    unsafe {
        let desk = OpenInputDesktop(0, 0, DESKTOP_READOBJECTS);
        if desk == 0 {
            return false;
        }
        let _ = CloseDesktop(desk);
        true
    }
}

fn read_physical_modifier_mask() -> u8 {
    let mut mask = 0u8;
    unsafe {
        for &vk in &ALL_MODIFIER_VKS {
            if (GetAsyncKeyState(vk) as u16 & 0x8000) != 0 {
                if let Some(bit) = modifier_bit(vk as u32) {
                    mask |= bit;
                }
            }
        }
    }
    mask
}

unsafe extern "system" fn keyboard_ll_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 && lparam.0 != 0 {
        let msg = wparam.0 as u32;
        let is_down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
        let is_up = msg == WM_KEYUP || msg == WM_SYSKEYUP;
        if is_down || is_up {
            let kb = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
            if let Some(bit) = modifier_bit(kb.vkCode) {
                let prev = if is_down {
                    MODIFIER_MASK.fetch_or(bit, Ordering::AcqRel)
                } else {
                    MODIFIER_MASK.fetch_and(!bit, Ordering::AcqRel)
                };
                let next = if is_down { prev | bit } else { prev & !bit };
                if (next != 0) != (prev != 0) {
                    if let Some(guard) = HOOK_TX.try_read() {
                        if let Some((_, ref tx)) = *guard {
                            let _ = tx.try_send(next != 0);
                        }
                    }
                }
            }
        }
    }
    CallNextHookEx(HHOOK::default(), code, wparam, lparam)
}

struct HookWakeState {
    lock: Mutex<()>,
    cv: Condvar,
}

impl HookWakeState {
    fn new() -> Self {
        Self {
            lock: Mutex::new(()),
            cv: Condvar::new(),
        }
    }

    fn notify(&self) {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        self.cv.notify_all();
    }
}

/// Thread-safe handle for the Smart Fn Lock controller.
#[derive(Clone)]
pub struct SmartFnLockHandle {
    enabled: Arc<AtomicBool>,
    local_stop: Arc<AtomicBool>,
    hook_thread_id: Arc<AtomicU32>,
    hook_wake: Arc<HookWakeState>,
    ctrl_tx: Sender<()>,
}

impl SmartFnLockHandle {
    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::SeqCst);
        let _ = self.ctrl_tx.try_send(());
        self.hook_wake.notify();
        if !enabled {
            let tid = self.hook_thread_id.load(Ordering::Acquire);
            if tid != 0 {
                unsafe {
                    let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0));
                }
            }
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    /// Signals both the worker and Win32 keyboard hook message loop to exit cleanly.
    pub fn request_stop(&self) {
        self.local_stop.store(true, Ordering::Release);
        let _ = self.ctrl_tx.try_send(());
        self.hook_wake.notify();
        let tid = self.hook_thread_id.load(Ordering::Acquire);
        if tid != 0 {
            unsafe {
                let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0));
            }
        }
    }
}

/// Spawns the low-overhead Smart Fn Lock hook + worker threads.
/// While enabled, holding Ctrl, Shift, or Alt temporarily disables Lenovo Fn Lock
/// (if it was currently enabled) and restores it as soon as all modifiers are released.
/// The global `WH_KEYBOARD_LL` hook is installed ONLY while enabled.
pub fn spawn_smart_fn_lock(
    initial_enabled: bool,
    stop_flag: Arc<AtomicBool>,
) -> SmartFnLockHandle {
    let enabled = Arc::new(AtomicBool::new(initial_enabled));
    let local_stop = Arc::new(AtomicBool::new(false));
    let hook_thread_id = Arc::new(AtomicU32::new(0));
    let hook_wake = Arc::new(HookWakeState::new());
    let (tx, rx) = bounded::<bool>(16);
    let (ctrl_tx, ctrl_rx) = bounded::<()>(1);
    let my_gen = NEXT_HOOK_GEN.fetch_add(1, Ordering::Relaxed);
    *HOOK_TX.write() = Some((my_gen, tx));

    // 1. Dedicated Win32 message-pump thread for WH_KEYBOARD_LL (zero IOCTL work on hook thread).
    //    Installs the global hook only while `enabled == true` and parks silently otherwise.
    {
        let tid_store = Arc::clone(&hook_thread_id);
        let enabled_h = Arc::clone(&enabled);
        let stop_hook = Arc::clone(&stop_flag);
        let local_stop_h = Arc::clone(&local_stop);
        let wake_h = Arc::clone(&hook_wake);
        let _ = std::thread::Builder::new()
            .name("lenovo-smart-fnlock-hook".into())
            .spawn(move || unsafe {
                let tid = GetCurrentThreadId();
                loop {
                    // Park with zero hook installed until enabled or stopped.
                    {
                        let mut guard = wake_h.lock.lock().unwrap_or_else(|e| e.into_inner());
                        while !stop_hook.load(Ordering::Acquire)
                            && !local_stop_h.load(Ordering::Acquire)
                            && !enabled_h.load(Ordering::Acquire)
                        {
                            guard = wake_h.cv.wait(guard).unwrap_or_else(|e| e.into_inner());
                        }
                    }
                    if stop_hook.load(Ordering::Acquire) || local_stop_h.load(Ordering::Acquire) {
                        break;
                    }

                    // Initialize this thread's Win32 message queue BEFORE publishing `tid_store`
                    // so PostThreadMessageW(tid, WM_QUIT, ...) can never be dropped.
                    let mut msg = MSG::default();
                    let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
                    tid_store.store(tid, Ordering::Release);

                    if stop_hook.load(Ordering::Acquire)
                        || local_stop_h.load(Ordering::Acquire)
                        || !enabled_h.load(Ordering::Acquire)
                    {
                        tid_store.store(0, Ordering::Release);
                        continue;
                    }

                    let Ok(hook) =
                        SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_ll_proc), None, 0)
                    else {
                        tracing::warn!("Smart Fn Lock: SetWindowsHookExW failed");
                        tid_store.store(0, Ordering::Release);
                        std::thread::sleep(Duration::from_millis(500));
                        continue;
                    };

                    while !stop_hook.load(Ordering::Acquire)
                        && !local_stop_h.load(Ordering::Acquire)
                        && enabled_h.load(Ordering::Acquire)
                    {
                        let ret = GetMessageW(&mut msg, None, 0, 0);
                        if ret.0 <= 0 {
                            break;
                        }
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }

                    let _ = UnhookWindowsHookEx(hook);
                    tid_store.store(0, Ordering::Release);
                    MODIFIER_MASK.store(0, Ordering::Release);
                }
                tid_store.store(0, Ordering::Release);
                MODIFIER_MASK.store(0, Ordering::Release);
            });
    }

    // 2. Worker thread performing EnergyDrv IOCTLs off the keyboard hook thread
    {
        let enabled_w = Arc::clone(&enabled);
        let stop_w = Arc::clone(&stop_flag);
        let local_stop_w = Arc::clone(&local_stop);
        let tid_w = Arc::clone(&hook_thread_id);
        let wake_w = Arc::clone(&hook_wake);
        let _ = std::thread::Builder::new()
            .name("lenovo-smart-fnlock-worker".into())
            .spawn(move || {
                let mut temporarily_disabled = false;
                let mut pending_any_down: Option<bool> = None;

                let try_restore_fn_lock = |temporarily_disabled: &mut bool| {
                    if *temporarily_disabled {
                        match energy_drv::set_fn_lock(true) {
                            Ok(()) => *temporarily_disabled = false,
                            Err(err) => {
                                tracing::debug!(
                                    "Smart Fn Lock: failed to restore Fn Lock (will retry): {err}"
                                );
                            }
                        }
                    }
                };

                while !stop_w.load(Ordering::Acquire) && !local_stop_w.load(Ordering::Acquire) {
                    let is_enabled = enabled_w.load(Ordering::Acquire);
                    if !is_enabled {
                        MODIFIER_MASK.store(0, Ordering::Release);
                        try_restore_fn_lock(&mut temporarily_disabled);
                    }

                    let wait_for = if temporarily_disabled
                        || (is_enabled && MODIFIER_MASK.load(Ordering::Acquire) != 0)
                    {
                        Duration::from_millis(200)
                    } else if is_enabled {
                        Duration::from_millis(500)
                    } else {
                        Duration::from_secs(5)
                    };

                    let woke_event = select! {
                        recv(rx) -> msg => match msg {
                            Ok(any_down) => {
                                let mut latest = any_down;
                                while let Ok(newer) = rx.try_recv() {
                                    latest = newer;
                                }
                                pending_any_down = Some(latest);
                                true
                            }
                            Err(_) => break,
                        },
                        recv(ctrl_rx) -> msg => match msg {
                            Ok(()) => true,
                            Err(_) => break,
                        },
                        default(wait_for) => false,
                    };

                    if stop_w.load(Ordering::Acquire) || local_stop_w.load(Ordering::Acquire) {
                        break;
                    }

                    let is_enabled = enabled_w.load(Ordering::Acquire);
                    if !is_enabled {
                        pending_any_down = None;
                        MODIFIER_MASK.store(0, Ordering::Release);
                        try_restore_fn_lock(&mut temporarily_disabled);
                        continue;
                    }

                    if let Some(any_down) = pending_any_down.take() {
                        if any_down && !temporarily_disabled {
                            if let Ok(st) = energy_drv::read_energy_state() {
                                if st.fn_lock == Some(true)
                                    && energy_drv::set_fn_lock(false).is_ok()
                                {
                                    temporarily_disabled = true;
                                }
                            }
                        } else if !any_down && temporarily_disabled {
                            try_restore_fn_lock(&mut temporarily_disabled);
                        }
                    } else if !woke_event {
                        // Periodic reconciliation runs even when `!temporarily_disabled` so lost
                        // WM_KEYUP events (Alt+Tab to elevated app, sleep/resume) cannot wedge
                        // MODIFIER_MASK. Skip on Secure Desktop (UAC / Win+L) where
                        // GetAsyncKeyState returns 0.
                        if is_input_desktop_accessible() {
                            let phys = read_physical_modifier_mask();
                            let tracked = MODIFIER_MASK.load(Ordering::Acquire);
                            let stuck = reconcile_stuck_mask_bits(tracked, phys);
                            if stuck != 0 {
                                MODIFIER_MASK.fetch_and(!stuck, Ordering::AcqRel);
                            }
                            if phys == 0 && temporarily_disabled {
                                try_restore_fn_lock(&mut temporarily_disabled);
                            }
                        }
                    }
                }

                // Final cleanup: restore Fn Lock if temporarily disabled and stop hook thread.
                if temporarily_disabled {
                    let _ = energy_drv::set_fn_lock(true);
                }
                {
                    let mut guard = HOOK_TX.write();
                    if guard.as_ref().is_some_and(|(gen_id, _)| *gen_id == my_gen) {
                        *guard = None;
                    }
                }
                wake_w.notify();
                let tid = tid_w.load(Ordering::Acquire);
                if tid != 0 {
                    unsafe {
                        let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0));
                    }
                }
            });
    }

    SmartFnLockHandle {
        enabled,
        local_stop,
        hook_thread_id,
        hook_wake,
        ctrl_tx,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modifier_mask_tracks_ctrl_shift_alt_independently() {
        let (m, down) = update_modifier_mask(0, VK_LCONTROL, true);
        assert!(down);
        let (m, down) = update_modifier_mask(m, VK_LSHIFT, true);
        assert!(down);
        // Releasing Ctrl while Shift is still held must keep modifier state active
        let (m, down) = update_modifier_mask(m, VK_LCONTROL, false);
        assert!(down);
        // Releasing Shift clears all modifiers
        let (m, down) = update_modifier_mask(m, VK_LSHIFT, false);
        assert!(!down);
        assert_eq!(m, 0);
        // Non-modifier keys are ignored
        let (m, down) = update_modifier_mask(0, 0x41, true);
        assert!(!down);
        assert_eq!(m, 0);
        // Alt works too
        let (m, down) = update_modifier_mask(0, VK_LMENU, true);
        assert!(down);
        let (m, down) = update_modifier_mask(m, VK_LMENU, false);
        assert!(!down);
        assert_eq!(m, 0);
    }

    #[test]
    fn reconcile_stuck_mask_bits_preserves_concurrently_pressed_keys() {
        let lctrl = modifier_bit(VK_LCONTROL).unwrap();
        let lshift = modifier_bit(VK_LSHIFT).unwrap();
        let tracked = lctrl | lshift;
        // Ctrl stuck, Shift genuinely held -> only Ctrl is cleared
        let stuck = reconcile_stuck_mask_bits(tracked, lshift);
        assert_eq!(stuck, lctrl);
        assert_eq!(tracked & !stuck, lshift);
        // Nothing physically held -> all tracked bits marked stuck
        assert_eq!(reconcile_stuck_mask_bits(tracked, 0), tracked);
        // New key physically pressed not yet in tracked -> nothing cleared
        assert_eq!(reconcile_stuck_mask_bits(lctrl, tracked), 0);
    }
}
