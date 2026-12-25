use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use egui::{Color32, Context, Id};

/// Snappy hover / press color blend duration (seconds).
pub const DUR_FAST: f32 = 0.15;
/// Standard UI glide / tab transition duration (seconds).
pub const DUR_NORMAL: f32 = 0.24;
/// Expressive accent / tile / modal entrance duration (seconds).
pub const DUR_EXPRESSIVE: f32 = 0.32;
/// Smooth telemetry meter interpolation between 1-second samples (seconds).
pub const DUR_METER: f32 = 0.45;

#[cfg(windows)]
#[link(name = "user32")]
extern "system" {
    fn SystemParametersInfoW(
        ui_action: u32,
        ui_param: u32,
        pv_param: *mut std::ffi::c_void,
        f_win_ini: u32,
    ) -> i32;
}

const ANIMATION_SETTING_TTL: Duration = Duration::from_secs(5);

/// Returns whether Windows client-area animations are enabled (`SPI_GETCLIENTAREAANIMATION`),
/// cached with a 5-second TTL so mid-session changes in Windows Animation Effects take effect
/// automatically without per-frame Win32 calls.
pub fn animations_enabled() -> bool {
    static CACHE: OnceLock<Mutex<Option<(Instant, bool)>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = cache.lock() {
        if let Some((checked_at, enabled)) = *guard {
            if checked_at.elapsed() < ANIMATION_SETTING_TTL {
                return enabled;
            }
        }
    }
    let enabled = query_system_animations_enabled();
    if let Ok(mut guard) = cache.lock() {
        *guard = Some((Instant::now(), enabled));
    }
    enabled
}

fn query_system_animations_enabled() -> bool {
    #[cfg(windows)]
    unsafe {
        const SPI_GETCLIENTAREAANIMATION: u32 = 0x1042;
        let mut val: i32 = 1;
        let ok = SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            (&mut val as *mut i32).cast(),
            0,
        );
        if ok != 0 {
            return val != 0;
        }
    }
    true
}

/// Safe unit-interval clamp that converts `NaN` to `0.0`.
#[inline]
pub fn clamp01(t: f32) -> f32 {
    if t.is_finite() {
        t.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Smooth deceleration curve (`1 - (1 - t)^3`), ideal for glides, fades, and meters.
#[inline]
pub fn ease_out_cubic(t: f32) -> f32 {
    let x = clamp01(t);
    let inv = 1.0 - x;
    1.0 - inv * inv * inv
}

/// Subtle expressive overshoot curve (~6% peak overshoot, settles cleanly at `1.0`).
#[inline]
pub fn ease_out_back(t: f32) -> f32 {
    let x = clamp01(t);
    if x <= 0.0 {
        return 0.0;
    }
    if x >= 1.0 {
        return 1.0;
    }
    const C1: f32 = 1.35;
    const C3: f32 = C1 + 1.0;
    let xm1 = x - 1.0;
    1.0 + C3 * xm1 * xm1 * xm1 + C1 * xm1 * xm1
}

/// Linearly interpolates premultiplied RGBA channels between `a` and `b` using clamped `t` in `0.0..=1.0`.
#[inline]
pub fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let x = clamp01(t);
    let inv = 1.0 - x;
    let ch = |u: u8, v: u8| -> u8 { ((u as f32) * inv + (v as f32) * x).round() as u8 };
    Color32::from_rgba_premultiplied(
        ch(a.r(), b.r()),
        ch(a.g(), b.g()),
        ch(a.b(), b.b()),
        ch(a.a(), b.a()),
    )
}

/// Animates a scalar toward `target` over `duration` seconds using `egui`'s built-in
/// zero-idle-overhead animation clock. Respects Windows reduced-motion settings.
#[inline]
pub fn animate_t(ctx: &Context, id: Id, target: f32, duration: f32) -> f32 {
    let safe_target = if target.is_finite() { target } else { 0.0 };
    if !animations_enabled() || duration <= 0.0 {
        return safe_target;
    }
    ctx.animate_value_with_time(id, safe_target, duration)
}

/// Animates a boolean/unit scalar toward `target` (`0.0..=1.0`) and applies `ease`.
#[inline]
pub fn animate_eased(
    ctx: &Context,
    id: Id,
    target: f32,
    duration: f32,
    ease: fn(f32) -> f32,
) -> f32 {
    let raw = animate_t(ctx, id, clamp01(target), duration);
    ease(raw)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ease_out_cubic_endpoints_monotonicity_and_nan_safety() {
        assert_eq!(ease_out_cubic(0.0), 0.0);
        assert_eq!(ease_out_cubic(1.0), 1.0);
        assert_eq!(ease_out_cubic(-5.0), 0.0);
        assert_eq!(ease_out_cubic(5.0), 1.0);
        assert_eq!(ease_out_cubic(f32::NAN), 0.0);

        let mut prev = 0.0;
        for step in 1..=20 {
            let t = step as f32 / 20.0;
            let v = ease_out_cubic(t);
            assert!(v >= prev, "cubic must be monotonic at t={t}");
            assert!((0.0..=1.0).contains(&v));
            prev = v;
        }
    }

    #[test]
    fn ease_out_back_has_bounded_overshoot_and_exact_endpoints() {
        assert_eq!(ease_out_back(0.0), 0.0);
        assert!((ease_out_back(1.0) - 1.0).abs() < 1e-5);
        assert_eq!(ease_out_back(f32::NAN), 0.0);

        let peak = (0..=100)
            .map(|i| ease_out_back(i as f32 / 100.0))
            .fold(0.0_f32, f32::max);
        assert!(peak > 1.02 && peak < 1.15, "unexpected peak={peak}");
    }

    #[test]
    fn lerp_color_blends_endpoints_and_midpoint_cleanly() {
        let a = Color32::from_rgb(10, 20, 30);
        let b = Color32::from_rgb(110, 120, 230);
        assert_eq!(lerp_color(a, b, 0.0), a);
        assert_eq!(lerp_color(a, b, 1.0), b);
        assert_eq!(lerp_color(a, b, f32::NAN), a);
        assert_eq!(lerp_color(a, b, 0.5), Color32::from_rgb(60, 70, 130));
    }
}
