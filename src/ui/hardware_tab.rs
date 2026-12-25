use egui::{RichText, Ui};

use crate::hardware::compatibility::short_gpu_label;
use crate::hardware::dgpu::DgpuPowerState;
use crate::hardware::gamezone::GpuWorkingMode;
use crate::hardware::lighting::WhiteKeyboardBacklight;
use crate::hardware::telemetry::TelemetryStore;
use crate::hardware::FullHardwareSnapshot;
use crate::i18n::{is_ro, tr, tr_plural};
use crate::ui::icons::{draw_icon, IconKind};
use crate::ui::theme::{
    card_frame, get_pending_confirm, icon_button, labeled_toggle, page_header, segmented_button,
    set_pending_confirm, status_badge, strong_text, take_escape_cancel, well_frame, ACCENT_CUSTOM,
    ACCENT_OK, ACCENT_PERFORMANCE, ACCENT_QUIET, ACCENT_WARN, TEXT_MUTED, TEXT_PRIMARY,
};

#[derive(Debug, Clone)]
pub enum HardwareUiAction {
    SetFnLock(bool),
    SetSmartFnLock(bool),
    SetWinKeyLock(bool),
    SetTouchpadLock(bool),
    SetKeyboardBacklight(WhiteKeyboardBacklight),
    SetRefreshRate(u32),
    SetOverdrive(bool),
    RequestGpuMode(GpuWorkingMode),
    KillAllDgpuApps,
    KillDgpuProcess { pid: u32, name: String },
    RestartDgpu,
}

pub fn render_hardware_tab(
    ui: &mut Ui,
    hw: &FullHardwareSnapshot,
    telemetry: &TelemetryStore,
    smart_fn_lock: bool,
    dgpu_restarting: bool,
    gpu_mode_switching: bool,
    actions: &mut Vec<HardwareUiAction>,
) {
    page_header(
        ui,
        "Hardware & Display",
        tr(
            "Input locks, display refresh rate, GPU mode, and keyboard lighting",
            "Blocări taste/touchpad, rată de refresh, mod GPU și iluminare tastatură",
        ),
    );

    let energy_avail = hw.energy_state.available;
    let energy_sub_unavail = if hw.is_elevated {
        tr(
            "Lenovo power driver not detected on this system",
            "Driverul Lenovo Power nu a fost detectat pe acest sistem",
        )
    } else {
        tr(
            "Requires Lenovo power driver and Administrator privileges",
            "Necesită driverul Lenovo Power și drepturi de Administrator",
        )
    };

    // 1. Lenovo Hardware Switches & Input
    card_frame().show(ui, |ui| {
        ui.horizontal(|ui| {
            draw_icon(ui, IconKind::Hardware, 15.0, ACCENT_QUIET);
            ui.label(strong_text(
                tr("Hardware Switches & Input", "Comutatoare Hardware & Input"),
                13.5,
                TEXT_PRIMARY,
            ));
        });
        ui.add_space(10.0);

        let fn_supported = hw.energy_state.fn_lock.is_some();
        let fn_lock = hw.energy_state.fn_lock.unwrap_or(false);
        let win_lock = hw.gamezone_state.win_key_locked;
        let tp_lock = hw.gamezone_state.touchpad_locked;
        let win_supported = hw.gamezone_caps.win_key_supported;
        let tp_supported = hw.gamezone_caps.touchpad_supported;
        let switches = [
            (
                IconKind::Keyboard,
                "Fn Lock",
                if !energy_avail {
                    energy_sub_unavail
                } else if !fn_supported {
                    tr(
                        "Reported unsupported by firmware",
                        "Raportat nesuportat de firmware",
                    )
                } else if fn_lock {
                    tr("Direct F1–F12 keys", "Taste F1–F12 directe")
                } else {
                    tr("Media keys default", "Multimedia implicit")
                },
                fn_lock,
                energy_avail && fn_supported,
                HardwareUiAction::SetFnLock(!fn_lock),
            ),
            (
                IconKind::Keyboard,
                "Smart Fn Lock",
                if !energy_avail {
                    energy_sub_unavail
                } else if !fn_supported {
                    tr(
                        "Reported unsupported by firmware",
                        "Raportat nesuportat de firmware",
                    )
                } else if smart_fn_lock {
                    tr(
                        "Hold Ctrl / Shift / Alt to temporarily disable Fn Lock",
                        "Ține Ctrl / Shift / Alt pentru a dezactiva temporar Fn Lock",
                    )
                } else {
                    tr("Off", "Oprit")
                },
                smart_fn_lock,
                energy_avail && fn_supported,
                HardwareUiAction::SetSmartFnLock(!smart_fn_lock),
            ),
            (
                IconKind::Lock,
                "Win Key Lock",
                if !win_supported {
                    tr("Unsupported by BIOS", "Nesuportat de BIOS")
                } else if win_lock {
                    tr("Windows key locked", "Tasta Windows blocată")
                } else {
                    tr("Windows key enabled", "Tasta Windows activă")
                },
                win_lock,
                win_supported,
                HardwareUiAction::SetWinKeyLock(!win_lock),
            ),
            (
                IconKind::Lock,
                "Touchpad Lock",
                if !tp_supported {
                    tr("Unsupported by BIOS", "Nesuportat de BIOS")
                } else if tp_lock {
                    tr("Touchpad disabled", "Touchpad dezactivat")
                } else {
                    tr("Touchpad enabled", "Touchpad activ")
                },
                tp_lock,
                tp_supported,
                HardwareUiAction::SetTouchpadLock(!tp_lock),
            ),
        ];
        let sw_cols = responsive_columns(ui.available_width(), 4).min(switches.len());
        for (row_idx, chunk) in switches.chunks(sw_cols).enumerate() {
            if row_idx > 0 {
                ui.add_space(8.0);
            }
            ui.columns(sw_cols, |cols| {
                for (i, (icon, label, sub, on, enabled, action)) in chunk.iter().enumerate() {
                    if labeled_toggle(&mut cols[i], *icon, label, Some(sub), *on, *enabled) {
                        actions.push(action.clone());
                    }
                }
            });
        }
    });

    ui.add_space(10.0);

    // 3. Display & GPU Working Mode
    let dgpu = &telemetry.latest.dgpu;
    let dgpu_short_name = dgpu
        .name
        .as_deref()
        .map(short_gpu_label)
        .filter(|s| !s.is_empty());
    let gsync_supported = hw.gamezone_caps.gsync_supported;
    let igpu_mode_supported = hw.gamezone_caps.igpu_mode_supported;
    let gpu_mode_supported = gsync_supported || igpu_mode_supported;
    card_frame().show(ui, |ui| {
        ui.horizontal(|ui| {
            draw_icon(ui, IconKind::Monitor, 15.0, ACCENT_QUIET);
            let display_title = if gpu_mode_supported {
                tr(
                    "Display & GPU Mode (Hybrid / MUX)",
                    "Display & Mod GPU (Hybrid / MUX)",
                )
            } else {
                tr("Display & Screen", "Display & Ecran")
            };
            ui.label(strong_text(display_title, 13.5, TEXT_PRIMARY));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(
                    RichText::new(format!("{}x{}", hw.display.width, hw.display.height))
                        .monospace()
                        .size(11.5)
                        .color(TEXT_MUTED),
                );
            });
        });

        ui.add_space(10.0);
        egui::Grid::new("display_gpu_controls_grid")
            .num_columns(2)
            .min_col_width(108.0)
            .spacing([12.0, 8.0])
            .show(ui, |ui| {
                ui.label(
                    RichText::new(tr("Refresh Rate", "Rată de Refresh"))
                        .size(12.5)
                        .color(TEXT_MUTED),
                );
                if hw.display.supported_rates.is_empty() {
                    status_badge(ui, tr("Unavailable", "Indisponibil"), TEXT_MUTED);
                } else {
                    well_frame().show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 3.0;
                            for &hz in &hw.display.supported_rates {
                                let selected = hw.display.current_hz == hz;
                                if segmented_button(ui, &format!("{hz} Hz"), selected, ACCENT_QUIET)
                                    .clicked()
                                    && !selected
                                {
                                    actions.push(HardwareUiAction::SetRefreshRate(hz));
                                }
                            }
                        });
                    });
                }
                ui.end_row();

                if gpu_mode_supported {
                    ui.label(
                        RichText::new(tr("GPU Mode", "Mod GPU"))
                            .size(12.5)
                            .color(TEXT_MUTED),
                    );
                    well_frame().show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 3.0;
                            let cur_gpu = hw.gamezone_state.gpu_mode;
                            let mut available_modes = vec![GpuWorkingMode::Hybrid];
                            if igpu_mode_supported {
                                available_modes.push(GpuWorkingMode::HybridIGpuOnly);
                                available_modes.push(GpuWorkingMode::HybridAuto);
                            }
                            if gsync_supported {
                                available_modes.push(GpuWorkingMode::DGpuOnly);
                            }
                            let dgpu_tip_target = dgpu_short_name.as_deref().unwrap_or(tr(
                                "the dedicated GPU (dGPU)",
                                "placa video dedicată (dGPU)",
                            ));
                            for mode in available_modes {
                                let selected = cur_gpu == Some(mode);
                                let accent = if mode == GpuWorkingMode::DGpuOnly {
                                    ACCENT_PERFORMANCE
                                } else {
                                    ACCENT_QUIET
                                };
                                let mode_tip = match mode {
                                    GpuWorkingMode::Hybrid => tr(
                                        "Hybrid Mode: NVIDIA dGPU stays in D3Cold sleep (0 W) when no 3D apps are running and wakes automatically for games.",
                                        "Hybrid Mode: dGPU NVIDIA stă în D3Cold sleep (0 W) când nu rulează aplicații 3D și pornește automat la jocuri.",
                                    )
                                    .to_string(),
                                    GpuWorkingMode::HybridIGpuOnly => tr(
                                        "Hybrid-iGPU Only: completely disconnects the NVIDIA dGPU from the PCIe bus (0 W). Requires no external monitor on dGPU and closing apps keeping it awake.",
                                        "Hybrid-iGPU Only: deconectează complet dGPU NVIDIA de pe magistrala PCIe (0 W). Necesită lipsa unui monitor extern pe dGPU și închiderea aplicațiilor care țin placa activă.",
                                    )
                                    .to_string(),
                                    GpuWorkingMode::HybridAuto => tr(
                                        "Hybrid-Auto: automatically disconnects the dGPU on battery (DC) and reconnects it when on AC power.",
                                        "Hybrid-Auto: deconectează automat dGPU doar pe baterie (DC) și îl reconectează automat când laptopul este pe încărcător (AC).",
                                    )
                                    .to_string(),
                                    GpuWorkingMode::DGpuOnly => {
                                        if is_ro() {
                                            format!("dGPU Only (MUX): conectează ecranul laptopului direct la {dgpu_tip_target} (necesită repornirea Windows). GPU-ul integrat rămâne listat în Windows (Task Manager / Device Manager), dar este inactiv; doar setarea \"Discrete Graphics\" din BIOS îl ascunde complet.")
                                        } else {
                                            format!("dGPU Only (MUX): connects the laptop display directly to {dgpu_tip_target} (requires a Windows restart). The integrated GPU stays listed in Windows (Task Manager / Device Manager) but sits idle; only the BIOS \"Discrete Graphics\" setting hides it completely.")
                                        }
                                    }
                                };
                                let resp = ui
                                    .add_enabled_ui(!gpu_mode_switching, |ui| {
                                        segmented_button(ui, mode.label(), selected, accent)
                                    })
                                    .inner
                                    .on_hover_text(mode_tip)
                                    .on_disabled_hover_text(tr(
                                        "Switching GPU mode — please wait for the operation to complete.",
                                        "Se aplică schimbarea modului GPU — așteaptă finalizarea operațiunii.",
                                    ));
                                if resp.clicked() && !selected {
                                    actions.push(HardwareUiAction::RequestGpuMode(mode));
                                }
                            }
                        });
                    });
                    ui.end_row();
                }
            });

        if gsync_supported {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                draw_icon(ui, IconKind::Warning, 13.0, ACCENT_WARN);
                ui.label(
                    RichText::new(tr(
                        "Switching to or from dGPU Only (MUX) requires restarting Windows to take effect.",
                        "Trecerea către sau dinspre dGPU Only (MUX) necesită repornirea Windows pentru a intra în efect.",
                    ))
                    .size(11.5)
                    .color(TEXT_MUTED),
                );
            });
        }

        ui.add_space(10.0);
        ui.separator();
        ui.add_space(8.0);
        let od_supported = hw.gamezone_caps.overdrive_supported;
        let od = hw.gamezone_state.overdrive;
        let od_sub = if !od_supported {
            tr(
                "Reported unsupported by BIOS for this display",
                "Raportat nesuportat de BIOS pentru acest ecran",
            )
        } else if od {
            tr(
                "Accelerated LCD response time — less ghosting and blur in fast games (On)",
                "Timp de răspuns LCD accelerat — mai puțin ghosting și blur în jocuri rapide (Pornit)",
            )
        } else {
            tr(
                "Reduces LCD pixel response time for less ghosting in fast games",
                "Reduce timpul de răspuns al pixelilor LCD pentru mai puțin ghosting în jocuri rapide",
            )
        };
        if labeled_toggle(
            ui,
            IconKind::Monitor,
            tr("Screen Overdrive", "Overdrive Ecran"),
            Some(od_sub),
            od,
            od_supported,
        ) {
            actions.push(HardwareUiAction::SetOverdrive(!od));
        }
    });

    ui.add_space(10.0);

    // 4. Dedicated GPU (dGPU) Live State, Running Apps & Restart / Kill Controls
    let no_dgpu = !hw.capabilities.has_nvidia_dgpu && !dgpu.pnp_present;
    let is_mux_only = hw.gamezone_state.gpu_mode == Some(GpuWorkingMode::DGpuOnly);
    let killable_count = dgpu.processes.iter().filter(|p| p.killable).count();
    let (dgpu_badge, dgpu_col, dgpu_desc) = if no_dgpu {
        (
            tr("No dGPU", "Fără dGPU").to_string(),
            TEXT_MUTED,
            tr(
                "No dedicated NVIDIA GPU was detected on this laptop.",
                "Nu a fost detectată o placă video dedicată NVIDIA pe acest laptop.",
            ),
        )
    } else {
        match dgpu.state {
            DgpuPowerState::PoweredOff => {
                if !dgpu.pnp_present {
                    (
                        tr("Off (iGPU Only)", "Oprit (iGPU Only)").to_string(),
                        ACCENT_OK,
                        tr(
                            "Dedicated NVIDIA GPU is electrically disconnected (0 W draw).",
                            "Placa video dedicată NVIDIA este deconectată electric (0 W consum).",
                        ),
                    )
                } else {
                    (
                        tr("Off (D3 Sleep)", "Oprit (D3 Sleep)").to_string(),
                        ACCENT_OK,
                        tr(
                            "Dedicated GPU is in D3Cold sleep (0 W) — no active applications.",
                            "Placa video dedicată este în sleep D3Cold (0 W) — nicio aplicație activă.",
                        ),
                    )
                }
            }
            DgpuPowerState::Inactive => (
                tr("Inactive (No Apps)", "Inactiv (Fără aplicații)").to_string(),
                ACCENT_QUIET,
                tr(
                    "dGPU is powered (D0), but no apps are using it. You can use Restart dGPU if it stays awake.",
                    "dGPU este alimentat (D0), dar nicio aplicație nu îl folosește. Poți folosi Restart dGPU dacă rămâne treaz.",
                ),
            ),
            DgpuPowerState::Active => (
                {
                    let n = dgpu.processes.len();
                    let unit = tr_plural(n, "app", "apps", "aplicație", "aplicații");
                    if is_ro() {
                        format!("Activ ({n} {unit})")
                    } else {
                        format!("Active ({n} {unit})")
                    }
                },
                ACCENT_CUSTOM,
                tr(
                    "Dedicated GPU is running the applications below. Stop them or use Restart dGPU to save battery.",
                    "Placa video dedicată rulează aplicațiile de mai jos. Oprește-le sau dă Restart dGPU pentru a economisi baterie.",
                ),
            ),
            DgpuPowerState::MonitorConnected => (
                tr("External Monitor Connected", "Monitor extern conectat").to_string(),
                ACCENT_WARN,
                tr(
                    "An external monitor is connected directly to the dGPU output, so the GPU remains active.",
                    "Un monitor extern este conectat direct la ieșirea dGPU, deci placa rămâne activă.",
                ),
            ),
        }
    };

    card_frame().show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            draw_icon(ui, IconKind::Power, 15.0, dgpu_col);
            let card_title = if no_dgpu {
                tr("dGPU Control", "Control dGPU").to_string()
            } else {
                format!(
                    "{} — {}",
                    tr("dGPU Control", "Control dGPU"),
                    dgpu.name
                        .as_deref()
                        .unwrap_or(tr("Dedicated GPU", "GPU Dedicat"))
                )
            };
            ui.label(strong_text(card_title, 13.5, TEXT_PRIMARY));
            status_badge(ui, &dgpu_badge, dgpu_col);
            if dgpu.active {
                if let Some(t) = dgpu.temp_c {
                    status_badge(ui, &format!("{t}°C"), TEXT_MUTED);
                }
                if let Some(w) = dgpu.power_watts {
                    status_badge(ui, &format!("{w:.1} W"), TEXT_MUTED);
                }
            }
        });

        ui.add_space(4.0);
        ui.label(RichText::new(dgpu_desc).size(11.5).color(TEXT_MUTED));
        if !no_dgpu {
            ui.add_space(8.0);

            let kill_confirm_id = ui.id().with("hw_kill_all_dgpu_confirm");
            let proc_confirm_id = ui.id().with("hw_kill_proc_confirm");
            let mut kill_pending: bool =
                get_pending_confirm::<bool>(ui, kill_confirm_id).unwrap_or(false);
            let mut proc_pending: Option<u32> = get_pending_confirm::<u32>(ui, proc_confirm_id);
            if killable_count == 0 || dgpu_restarting {
                kill_pending = false;
            }
            if dgpu_restarting
                || proc_pending.is_some_and(|pid| {
                    !dgpu.processes.iter().any(|p| p.pid == pid && p.killable)
                })
            {
                proc_pending = None;
            }
            if (kill_pending || proc_pending.is_some()) && take_escape_cancel(ui) {
                kill_pending = false;
                proc_pending = None;
            }

            ui.horizontal_wrapped(|ui| {
                let app_unit = tr_plural(killable_count, "app", "apps", "aplicație", "aplicații");
                let kill_lbl = if killable_count > 0 {
                    if is_ro() {
                        format!("Oprește aplicații dGPU ({killable_count})")
                    } else {
                        format!("Stop dGPU Apps ({killable_count})")
                    }
                } else {
                    tr("Stop dGPU Apps", "Oprește aplicații dGPU").to_string()
                };
                let kill_disabled_tip = if dgpu_restarting {
                    tr(
                        "Restarting dGPU — please wait for the operation to finish.",
                        "Se repornește dGPU — așteaptă finalizarea operațiunii.",
                    )
                } else {
                    tr(
                        "No user applications are currently using the dGPU.",
                        "Nicio aplicație utilizator nu folosește momentan placa video dedicată.",
                    )
                };
                if kill_pending {
                    let confirm_lbl = if is_ro() {
                        format!("Confirmi oprirea ({killable_count} {app_unit})?")
                    } else {
                        format!("Confirm Stop ({killable_count} {app_unit})?")
                    };
                    if icon_button(
                        ui,
                        IconKind::Warning,
                        &confirm_lbl,
                        Some(ACCENT_PERFORMANCE),
                        killable_count > 0 && !dgpu_restarting,
                    )
                    .on_hover_text(tr(
                        "Close all user apps running on the dGPU (critical Windows system processes are protected).",
                        "Închide toate aplicațiile utilizator de pe dGPU (procesele critice de sistem Windows sunt protejate).",
                    ))
                    .on_disabled_hover_text(kill_disabled_tip)
                    .clicked()
                    {
                        kill_pending = false;
                        actions.push(HardwareUiAction::KillAllDgpuApps);
                    }
                    if icon_button(ui, IconKind::Close, tr("Cancel", "Anulează"), None, true)
                        .clicked()
                    {
                        kill_pending = false;
                    }
                } else if icon_button(
                    ui,
                    IconKind::Power,
                    &kill_lbl,
                    if killable_count > 0 {
                        Some(ACCENT_PERFORMANCE)
                    } else {
                        None
                    },
                    killable_count > 0 && !dgpu_restarting,
                )
                .on_hover_text(tr(
                    "Closes all user applications using the dGPU after confirmation (critical Windows system processes are protected).",
                    "Închide toate aplicațiile utilizator care folosesc dGPU după confirmare (procesele critice de sistem Windows sunt protejate).",
                ))
                .on_disabled_hover_text(kill_disabled_tip)
                .clicked()
                {
                    kill_pending = true;
                    proc_pending = None;
                }

                let can_restart = dgpu.pnp_present && !is_mux_only && !dgpu_restarting;
                let restart_lbl = if dgpu_restarting {
                    tr("Restarting dGPU...", "Se repornește dGPU...")
                } else {
                    "Restart dGPU"
                };
                let restart_tip = if dgpu_restarting {
                    tr(
                        "Restarting dGPU — please wait for the operation to finish.",
                        "Se repornește dGPU — așteaptă finalizarea operațiunii.",
                    )
                } else if is_mux_only {
                    tr(
                        "Unavailable in dGPU Only (MUX) mode — the NVIDIA GPU drives the primary display.",
                        "Indisponibil în modul dGPU Only (MUX) — placa NVIDIA controlează ecranul principal.",
                    )
                } else if !dgpu.pnp_present {
                    tr(
                        "dGPU is already electrically powered off (Hybrid-iGPU Only).",
                        "dGPU este deja oprit electric (Hybrid-iGPU Only).",
                    )
                } else {
                    tr(
                        "Disables and re-enables the NVIDIA GPU (just like Legion Toolkit) to release stuck processes and enter D3 Sleep.",
                        "Dezactivează și reactivează placa NVIDIA (exact ca Legion Toolkit) pentru a elibera procesele blocate și a intra în D3 Sleep.",
                    )
                };
                if icon_button(
                    ui,
                    IconKind::Refresh,
                    restart_lbl,
                    if can_restart { Some(ACCENT_QUIET) } else { None },
                    can_restart,
                )
                .on_hover_text(restart_tip)
                .on_disabled_hover_text(restart_tip)
                .clicked()
                {
                    actions.push(HardwareUiAction::RestartDgpu);
                }
            });

            ui.add_space(8.0);
            ui.separator();
            ui.add_space(6.0);

            if dgpu.processes.is_empty() {
                ui.label(
                    RichText::new(tr(
                        "No applications are currently running on the dedicated GPU.",
                        "Nicio aplicație nu rulează momentan pe placa video dedicată.",
                    ))
                    .size(11.5)
                    .color(TEXT_MUTED),
                );
            } else {
                ui.label(strong_text(
                    tr("Active apps on dGPU:", "Aplicații active pe dGPU:"),
                    12.0,
                    TEXT_PRIMARY,
                ));
                ui.add_space(4.0);
                egui::Grid::new("dgpu_processes_grid")
                    .striped(true)
                    .num_columns(4)
                    .min_col_width(56.0)
                    .spacing([14.0, 5.0])
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(tr("Application", "Aplicație"))
                                .size(11.0)
                                .color(TEXT_MUTED),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(RichText::new("PID").size(11.0).color(TEXT_MUTED));
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(RichText::new("VRAM").size(11.0).color(TEXT_MUTED));
                        });
                        ui.label(
                            RichText::new(tr("Action", "Acțiune"))
                                .size(11.0)
                                .color(TEXT_MUTED),
                        );
                        ui.end_row();

                        for proc in &dgpu.processes {
                            ui.add(
                                egui::Label::new(strong_text(&proc.name, 12.0, TEXT_PRIMARY))
                                    .truncate(),
                            )
                            .on_hover_text(&proc.name);
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.label(
                                    RichText::new(proc.pid.to_string())
                                        .monospace()
                                        .size(11.5)
                                        .color(TEXT_MUTED),
                                );
                            });
                            let vram_str = proc
                                .vram_mb
                                .map(|m| format!("{m} MB"))
                                .unwrap_or_else(|| "—".into());
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.label(
                                    RichText::new(vram_str)
                                        .monospace()
                                        .size(11.5)
                                        .color(TEXT_MUTED),
                                );
                            });
                            if proc.killable {
                                let stop_disabled_tip = tr(
                                    "Restarting dGPU — please wait for the operation to finish.",
                                    "Se repornește dGPU — așteaptă finalizarea operațiunii.",
                                );
                                if proc_pending == Some(proc.pid) {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 4.0;
                                        let confirm_btn = ui
                                            .add_enabled(
                                                !dgpu_restarting,
                                                egui::Button::new(
                                                    RichText::new(tr("Confirm?", "Confirmi?"))
                                                        .strong()
                                                        .color(ACCENT_PERFORMANCE),
                                                )
                                                .small(),
                                            )
                                            .on_hover_text(tr(
                                                "Terminate this application using the dGPU.",
                                                "Închide această aplicație care folosește dGPU.",
                                            ))
                                            .on_disabled_hover_text(stop_disabled_tip);
                                        let confirm_btn = if !dgpu_restarting {
                                            confirm_btn.on_hover_cursor(egui::CursorIcon::PointingHand)
                                        } else {
                                            confirm_btn
                                        };
                                        if confirm_btn.clicked() {
                                            proc_pending = None;
                                            actions.push(HardwareUiAction::KillDgpuProcess {
                                                pid: proc.pid,
                                                name: proc.name.clone(),
                                            });
                                        }
                                        if ui
                                            .add(
                                                egui::Button::new(
                                                    RichText::new(tr("Cancel", "Anulează"))
                                                        .color(TEXT_MUTED),
                                                )
                                                .small(),
                                            )
                                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                                            .clicked()
                                        {
                                            proc_pending = None;
                                        }
                                    });
                                } else {
                                    let btn = ui
                                        .add_enabled(
                                            !dgpu_restarting,
                                            egui::Button::new(
                                                RichText::new(tr("Stop", "Oprește"))
                                                    .color(ACCENT_PERFORMANCE),
                                            )
                                            .small(),
                                        )
                                        .on_hover_text(tr(
                                            "Ask for confirmation before stopping this app.",
                                            "Cere confirmare înainte de a opri această aplicație.",
                                        ))
                                        .on_disabled_hover_text(stop_disabled_tip);
                                    let btn = if !dgpu_restarting {
                                        btn.on_hover_cursor(egui::CursorIcon::PointingHand)
                                    } else {
                                        btn
                                    };
                                    if btn.clicked() {
                                        proc_pending = Some(proc.pid);
                                        kill_pending = false;
                                    }
                                }
                            } else {
                                status_badge(ui, tr("System", "Sistem"), TEXT_MUTED);
                            }
                            ui.end_row();
                        }
                    });
            }

            set_pending_confirm(ui, kill_confirm_id, kill_pending.then_some(true));
            set_pending_confirm(ui, proc_confirm_id, proc_pending);
        }
    });

    ui.add_space(10.0);

    // 5. White Keyboard Backlight (Off / Low / High) — only shown when hardware supports it
    if hw.keyboard_backlight.supported {
        card_frame().show(ui, |ui| {
            ui.horizontal(|ui| {
                draw_icon(ui, IconKind::Keyboard, 15.0, ACCENT_QUIET);
                ui.label(strong_text(
                    tr("Keyboard Backlight", "Iluminare Tastatură"),
                    13.5,
                    TEXT_PRIMARY,
                ));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let cur_lbl = hw
                        .keyboard_backlight
                        .state
                        .map(WhiteKeyboardBacklight::label)
                        .unwrap_or("—");
                    status_badge(ui, cur_lbl, ACCENT_QUIET);
                });
            });
            ui.add_space(8.0);

            well_frame().show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 3.0;
                    let cur = hw.keyboard_backlight.state;
                    for state in [
                        WhiteKeyboardBacklight::Off,
                        WhiteKeyboardBacklight::Low,
                        WhiteKeyboardBacklight::High,
                    ] {
                        let selected = cur == Some(state);
                        if segmented_button(ui, state.label(), selected, ACCENT_QUIET).clicked()
                            && !selected
                        {
                            actions.push(HardwareUiAction::SetKeyboardBacklight(state));
                        }
                    }
                });
            });
        });
    }
}

fn responsive_columns(avail_width: f32, max_cols: usize) -> usize {
    if avail_width < 680.0 {
        2
    } else if avail_width < 820.0 {
        3.min(max_cols)
    } else {
        max_cols
    }
}
