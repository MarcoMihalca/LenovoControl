use muda::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use crate::hardware::gamezone::PowerMode;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    ToggleWindow,
    SetPowerMode(PowerMode),
    ToggleFullSpeed,
    ToggleConservation,
    SetRefresh60,
    SetRefreshMax,
    Quit,
}

pub struct TrayController {
    tray: TrayIcon,
    id_show: MenuId,
    id_quiet: MenuId,
    id_balanced: MenuId,
    id_perf: MenuId,
    id_custom: MenuId,
    id_full_speed: MenuId,
    id_conservation: MenuId,
    id_hz_60: MenuId,
    id_hz_max: MenuId,
    id_quit: MenuId,
    last_mode: Option<PowerMode>,
}

impl TrayController {
    pub fn new(max_hz: u32) -> Result<Self, Box<dyn std::error::Error>> {
        let menu = Menu::new();

        let item_show = MenuItem::new("Deschide / Ascunde LOQControl", true, None);
        let item_quiet = MenuItem::new("Power Mode: Quiet (Albastru)", true, None);
        let item_balanced = MenuItem::new("Power Mode: Balanced (Alb)", true, None);
        let item_perf = MenuItem::new("Power Mode: Performance (Roșu)", true, None);
        let item_custom = MenuItem::new("Power Mode: Custom (Violet)", true, None);
        let item_full_speed = MenuItem::new("Comută Fan Full Speed (100%)", true, None);
        let item_conservation = MenuItem::new("Comută Battery Conservation", true, None);
        let item_hz_60 = MenuItem::new("Refresh Rate: 60 Hz", true, None);
        let item_hz_max = MenuItem::new(format!("Refresh Rate: {max_hz} Hz"), true, None);
        let item_quit = MenuItem::new("Ieșire LOQControl", true, None);

        let id_show = item_show.id().clone();
        let id_quiet = item_quiet.id().clone();
        let id_balanced = item_balanced.id().clone();
        let id_perf = item_perf.id().clone();
        let id_custom = item_custom.id().clone();
        let id_full_speed = item_full_speed.id().clone();
        let id_conservation = item_conservation.id().clone();
        let id_hz_60 = item_hz_60.id().clone();
        let id_hz_max = item_hz_max.id().clone();
        let id_quit = item_quit.id().clone();

        menu.append_items(&[
            &item_show,
            &PredefinedMenuItem::separator(),
            &item_quiet,
            &item_balanced,
            &item_perf,
            &item_custom,
            &PredefinedMenuItem::separator(),
            &item_full_speed,
            &item_conservation,
            &PredefinedMenuItem::separator(),
            &item_hz_60,
            &item_hz_max,
            &PredefinedMenuItem::separator(),
            &item_quit,
        ])?;

        let icon = build_mode_icon(Some(PowerMode::Balanced))?;
        let tray = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip("LOQControl — Lenovo LOQ 15APH8")
            .with_icon(icon)
            .build()?;

        Ok(Self {
            tray,
            id_show,
            id_quiet,
            id_balanced,
            id_perf,
            id_custom,
            id_full_speed,
            id_conservation,
            id_hz_60,
            id_hz_max,
            id_quit,
            last_mode: Some(PowerMode::Balanced),
        })
    }

    pub fn update_status(&mut self, mode: Option<PowerMode>, cpu_temp: u32, fan1: u32, fan2: u32) {
        let mode_label = mode.map(PowerMode::label).unwrap_or("Unknown");
        let tooltip = format!(
            "LOQControl • {mode_label}\nCPU: {cpu_temp}°C | Fans: {fan1} / {fan2} RPM"
        );
        let _ = self.tray.set_tooltip(Some(&tooltip));

        if mode != self.last_mode {
            if let Ok(icon) = build_mode_icon(mode) {
                let _ = self.tray.set_icon(Some(icon));
                self.last_mode = mode;
            }
        }
    }

    pub fn poll_actions(&self) -> Vec<TrayAction> {
        let mut actions = Vec::new();

        while let Ok(evt) = TrayIconEvent::receiver().try_recv() {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = evt
            {
                actions.push(TrayAction::ToggleWindow);
            }
        }

        while let Ok(evt) = MenuEvent::receiver().try_recv() {
            let id = evt.id;
            if id == self.id_show {
                actions.push(TrayAction::ToggleWindow);
            } else if id == self.id_quiet {
                actions.push(TrayAction::SetPowerMode(PowerMode::Quiet));
            } else if id == self.id_balanced {
                actions.push(TrayAction::SetPowerMode(PowerMode::Balanced));
            } else if id == self.id_perf {
                actions.push(TrayAction::SetPowerMode(PowerMode::Performance));
            } else if id == self.id_custom {
                actions.push(TrayAction::SetPowerMode(PowerMode::Custom));
            } else if id == self.id_full_speed {
                actions.push(TrayAction::ToggleFullSpeed);
            } else if id == self.id_conservation {
                actions.push(TrayAction::ToggleConservation);
            } else if id == self.id_hz_60 {
                actions.push(TrayAction::SetRefresh60);
            } else if id == self.id_hz_max {
                actions.push(TrayAction::SetRefreshMax);
            } else if id == self.id_quit {
                actions.push(TrayAction::Quit);
            }
        }

        actions
    }
}

/// Generates a crisp 32x32 RGBA ring icon matching the Lenovo LOQ power button LED color.
pub fn generate_icon_rgba(mode: Option<PowerMode>) -> (Vec<u8>, u32, u32) {
    let size = 32u32;
    let (r, g, b) = match mode {
        Some(PowerMode::Quiet) => (56u8, 189u8, 248u8),       // Sky blue
        Some(PowerMode::Balanced) => (226u8, 232u8, 240u8),   // Crisp white
        Some(PowerMode::Performance) => (244u8, 63u8, 94u8),  // Rose red
        Some(PowerMode::Custom) => (168u8, 85u8, 247u8),      // Vivid violet
        None => (148u8, 163u8, 184u8),
    };

    let mut rgba = vec![0u8; (size * size * 4) as usize];
    let center = (size as f32 - 1.0) * 0.5;

    for y in 0..size {
        for x in 0..size {
            let dx = x as f32 - center;
            let dy = y as f32 - center;
            let dist = (dx * dx + dy * dy).sqrt();
            let idx = ((y * size + x) * 4) as usize;

            if dist <= 14.5 {
                // Dark background disc
                rgba[idx] = 15;
                rgba[idx + 1] = 23;
                rgba[idx + 2] = 42;
                rgba[idx + 3] = 255;

                // Glowing Lenovo power ring
                if (7.5..=12.0).contains(&dist) {
                    rgba[idx] = r;
                    rgba[idx + 1] = g;
                    rgba[idx + 2] = b;
                    rgba[idx + 3] = 255;
                }
                // Center dot
                if dist <= 3.2 {
                    rgba[idx] = r;
                    rgba[idx + 1] = g;
                    rgba[idx + 2] = b;
                    rgba[idx + 3] = 255;
                }
            }
        }
    }

    (rgba, size, size)
}

fn build_mode_icon(mode: Option<PowerMode>) -> Result<Icon, Box<dyn std::error::Error>> {
    let (rgba, w, h) = generate_icon_rgba(mode);
    Ok(Icon::from_rgba(rgba, w, h)?)
}
