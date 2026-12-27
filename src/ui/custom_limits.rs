use std::collections::BTreeMap;

use egui::{Color32, CornerRadius, Frame, Margin, RichText, Sense, Stroke, Ui, Vec2};

use crate::config::{AppConfig, CustomPreset};
use crate::hardware::gamezone::PowerMode;
use crate::hardware::power_limits::PowerLimitSpec;
use crate::hardware::FullHardwareSnapshot;
use crate::i18n::{is_ro, tr, tr_plural};
use crate::ui::icons::{draw_icon, IconKind};
use crate::ui::theme::{
    card_frame, close_icon_button, get_pending_confirm, icon_button, mode_color, page_header,
    segmented_button, set_pending_confirm, status_badge, strong_text, take_escape_cancel,
    toggle_switch_labeled, well_frame, ACCENT_CUSTOM, ACCENT_OK, ACCENT_PERFORMANCE, ACCENT_QUIET,
    ACCENT_WARN, BORDER_SUBTLE, TEXT_MUTED, TEXT_PRIMARY,
};

/// Active sub-view inside the unified full-page Custom Mode workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CustomModeSection {
    #[default]
    Limits,
    FanCurve,
    Profiles,
}

impl CustomModeSection {
    pub const ALL: [Self; 3] = [Self::Limits, Self::FanCurve, Self::Profiles];

    pub fn label(self) -> &'static str {
        match self {
            Self::Limits => tr("Limits", "Limite"),
            Self::FanCurve => tr("Fan Curve", "Ventilatoare"),
            Self::Profiles => tr("Profiles", "Profiluri"),
        }
    }
}

#[derive(Debug, Clone)]
pub enum PowerLimitUiAction {
    SetFullSpeed(bool),
    SetAiMode(bool),
    OpenFanCurve,
    DiscardDrafts,
    LoadBiosModePreset(PowerMode),
    LoadSavedPreset { name: String, apply_now: bool },
    SaveCurrentPreset { name: String },
    DeleteSavedPreset { name: String },
    ExportSelectedPreset { name: String },
    ImportPresets,
    ApplyLimit { spec: PowerLimitSpec, value: u32 },
    ApplyChanges {
        limits: Vec<(PowerLimitSpec, u32)>,
        apply_fans: bool,
    },
    ResetDefaults,
}

/// Returns `true` for CPU/GPU power and thermal limit capabilities that AI Engine adjusts
/// dynamically while active (leaving fan curves, Full Speed, and unrelated flags editable).
pub fn is_ai_managed_power_limit(id: u32) -> bool {
    matches!(id >> 16, 0x0101..=0x0107 | 0x0201..=0x0204 | 0x020B)
}

#[derive(Debug, Default)]
pub struct GroupedPowerLimits<'a> {
    pub cpu: Vec<&'a PowerLimitSpec>,
    pub gpu: Vec<&'a PowerLimitSpec>,
    pub other: Vec<&'a PowerLimitSpec>,
}

fn limit_sort_rank(id: u32) -> u32 {
    match id >> 16 {
        // CPU: sustained -> short -> peak -> cross-load -> APU sPPT -> Tau -> Temp
        0x0102 => 10,
        0x0101 => 20,
        0x0103 => 30,
        0x0106 => 40,
        0x0105 => 50,
        0x0107 => 60,
        0x0104 => 70,
        // GPU: cTGP -> Dynamic Boost -> TPP -> GPU->CPU Boost -> Temp
        0x0202 => 10,
        0x0201 => 20,
        0x0204 => 30,
        0x020B => 40,
        0x0203 => 50,
        other => other.saturating_add(100),
    }
}

/// Partitions firmware power/thermal capabilities into CPU, GPU, and Other groups,
/// ordered from sustained wattage limits down to thermal ceilings.
pub fn group_power_limits(specs: &[PowerLimitSpec]) -> GroupedPowerLimits<'_> {
    let mut out = GroupedPowerLimits::default();
    for spec in specs {
        match spec.id >> 16 {
            0x0100..=0x01FF => out.cpu.push(spec),
            0x0200..=0x02FF => out.gpu.push(spec),
            _ => out.other.push(spec),
        }
    }
    out.cpu.sort_by_key(|s| (limit_sort_rank(s.id), s.id));
    out.gpu.sort_by_key(|s| (limit_sort_rank(s.id), s.id));
    out.other.sort_by_key(|s| (limit_sort_rank(s.id), s.id));
    out
}

/// Crisp, scannable display label for a capability row (full BIOS name stays on hover).
pub fn short_limit_label(spec: &PowerLimitSpec) -> String {
    match spec.id >> 16 {
        0x0101 => "sPPT / PL2".to_string(),
        0x0102 => "SPL / PL1".to_string(),
        0x0103 => "fPPT".to_string(),
        0x0104 => tr("CPU Temp Limit", "Limită Temp CPU").to_string(),
        0x0105 => "APU sPPT".to_string(),
        0x0106 => tr("Cross-Load Limit", "Limită Cross-Load").to_string(),
        0x0107 => "PL1 Tau".to_string(),
        0x0201 => tr("Dynamic Boost", "Dynamic Boost").to_string(),
        0x0202 => "cTGP".to_string(),
        0x0203 => tr("GPU Temp Limit", "Limită Temp GPU").to_string(),
        0x0204 => tr("GPU TPP (AC)", "GPU TPP (AC)").to_string(),
        0x020B => tr("GPU→CPU Boost", "Boost GPU→CPU").to_string(),
        _ => spec.name.clone(),
    }
}

/// Counts how many limits differ between draft values and the currently reported BIOS values.
pub fn count_dirty_limits(specs: &[PowerLimitSpec], draft_limits: &BTreeMap<u32, u32>) -> usize {
    specs
        .iter()
        .filter(|s| {
            draft_limits
                .get(&s.id)
                .is_some_and(|v| *v != s.current_value)
        })
        .count()
}

fn ai_mode_tooltip() -> &'static str {
    tr(
        "Warning: while AI Mode is ON, power & thermal limits are dynamically adjusted by the AI Engine — manual wattage and temperature values are overridden and greyed out. Fan curves and Full Speed stay active. (Some Lenovo BIOSes restrict AI Engine to Balanced mode; requests rejected by firmware fall back safely.)",
        "Avertisment: cât timp AI Mode este PORNIT, limitele de putere și temperatură sunt ajustate dinamic de AI Engine — valorile manuale de wați și temperatură sunt suprascrise și dezactivate. Curba de ventilatoare și Full Speed rămân active. (Unele BIOS-uri Lenovo limitează AI Engine la modul Balanced; cererile respinse de firmware revin în siguranță.)",
    )
}

fn ai_limit_disabled_tip() -> &'static str {
    tr(
        "Dynamically adjusted by AI Engine — turn off AI Mode above to edit or apply manual power & thermal limits.",
        "Ajustat dinamic de AI Engine — oprește AI Mode de sus pentru a edita sau aplica manual limitele de putere și temperatură.",
    )
}

fn apply_disabled_tooltip(on_ac: bool, is_custom_mode: bool) -> &'static str {
    if !on_ac && !is_custom_mode {
        tr(
            "Connect the charger (AC) and switch to Custom Mode to apply limits (you can still inspect, draft, save, export, and import profiles).",
            "Conectează încărcătorul (AC) și comută în Custom Mode pentru a aplica limitele (poți în continuare să inspectezi, pregătești, salvezi, exporți și imporți profiluri).",
        )
    } else if !on_ac {
        tr(
            "Connect the charger (AC) to apply power limits to hardware.",
            "Conectează încărcătorul (AC) pentru a aplica limitele de putere pe hardware.",
        )
    } else {
        tr(
            "Switch to Custom Mode to apply power limits (you can still inspect, load, draft, save, export, and import profiles).",
            "Comută în Custom Mode pentru a aplica limitele de putere (poți în continuare să inspectezi, încarci, pregătești, salvezi, exporți și imporți profiluri).",
        )
    }
}

fn status_notice_banner(ui: &mut Ui, icon: IconKind, color: Color32, text: &str) {
    Frame::new()
        .fill(Color32::from_rgba_unmultiplied(
            color.r(),
            color.g(),
            color.b(),
            18,
        ))
        .stroke(Stroke::new(
            1.0_f32,
            Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 110),
        ))
        .corner_radius(CornerRadius::same(7))
        .inner_margin(Margin::symmetric(11, 7))
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 7.0;
                draw_icon(ui, icon, 13.5, color);
                ui.add(egui::Label::new(RichText::new(text).size(11.5).color(color)).wrap());
            });
        });
}

/// Renders the shared full-page Custom Mode header + single control strip
/// (`Limits | Fan Curve | Profiles` + global `Full Speed` & `AI Mode` switches).
#[allow(clippy::too_many_arguments)]
pub fn render_custom_mode_header(
    ui: &mut Ui,
    hw: &FullHardwareSnapshot,
    config: &AppConfig,
    on_ac: bool,
    temp_full_speed_mode: Option<PowerMode>,
    section: &mut CustomModeSection,
    dirty_count: usize,
    fan_curve_dirty: bool,
    actions: &mut Vec<PowerLimitUiAction>,
) {
    page_header(
        ui,
        tr("Custom Mode", "Mod Custom"),
        tr(
            "Tune CPU/GPU power & thermal limits, fan curves, and saved profiles in one place",
            "Ajustează limitele CPU/GPU de putere și temperatură, curbele ventilatoarelor și profilurile salvate",
        ),
    );

    let fs = hw.gamezone_state.fan_full_speed;
    let fs_supported = hw.capabilities.has_other_method || hw.gamezone_caps.fan_cooling_supported;
    let fs_enabled = fs_supported && (on_ac || fs);
    let ai_supported = hw.gamezone_caps.ai_mode_supported;
    let ai_custom_on = ai_supported && config.ai_engine_custom_mode;
    let fs_tip = tr(
        "Sets fans to maximum speed. On supported laptops this temporarily switches to Custom Mode while preserving your power limits.",
        "Setează ventilatoarele la turație maximă. Pe laptopurile suportate comută temporar în Custom Mode păstrând limitele de putere.",
    );
    let fs_disabled_tip = if !fs_supported {
        tr(
            "Unavailable: BIOS does not expose Full Speed control on this laptop.",
            "Indisponibil: BIOS-ul nu expune controlul Full Speed pe acest laptop.",
        )
    } else {
        tr(
            "Connect the charger (AC) to enable Full Speed.",
            "Conectează încărcătorul (AC) pentru a porni Full Speed.",
        )
    };

    let render_section_tabs = |ui: &mut Ui, section: &mut CustomModeSection| {
        well_frame().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 3.0;
                for item in CustomModeSection::ALL {
                    let selected = *section == item;
                    let show_limits_dirty = item == CustomModeSection::Limits
                        && dirty_count > 0
                        && !ai_custom_on
                        && temp_full_speed_mode.is_none();
                    let show_fan_dirty = item == CustomModeSection::FanCurve
                        && fan_curve_dirty
                        && temp_full_speed_mode.is_none();
                    let text = if show_limits_dirty {
                        format!("{} ({dirty_count})", item.label())
                    } else if show_fan_dirty {
                        format!("{} •", item.label())
                    } else {
                        item.label().to_string()
                    };
                    let accent = if show_limits_dirty || show_fan_dirty {
                        ACCENT_QUIET
                    } else {
                        ACCENT_CUSTOM
                    };
                    if segmented_button(ui, &text, selected, accent).clicked() && !selected {
                        *section = item;
                    }
                }
            });
        });
    };

    let render_global_toggles = |ui: &mut Ui, actions: &mut Vec<PowerLimitUiAction>| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
            if let Some(prev) = temp_full_speed_mode {
                let badge = if is_ro() {
                    format!("{} temporar + Full Speed", prev.label())
                } else {
                    format!("Temp {} + Full Speed", prev.label())
                };
                let tip = if is_ro() {
                    format!(
                        "Full Speed folosește temporar Custom Mode cu limitele BIOS pentru {}. Profilul Custom salvat și drafturile tale sunt neatinse și revin când oprești Full Speed.",
                        prev.label()
                    )
                } else {
                    format!(
                        "Full Speed is using temporary Custom Mode with {} BIOS limits. Your saved Custom profile and drafts are untouched and return when Full Speed is turned off.",
                        prev.label()
                    )
                };
                status_badge(ui, &badge, mode_color(prev)).on_hover_text(tip);
                ui.add_space(2.0);
            } else if let Some(ref active) = config.active_preset {
                let badge = if is_ro() {
                    format!("Profil: {active}")
                } else {
                    format!("Profile: {active}")
                };
                status_badge(ui, &badge, ACCENT_CUSTOM);
                ui.add_space(2.0);
            }

            draw_icon(
                ui,
                IconKind::Fan,
                13.5,
                if fs {
                    ACCENT_PERFORMANCE
                } else if fs_enabled {
                    ACCENT_QUIET
                } else {
                    TEXT_MUTED
                },
            );
            ui.label(strong_text(
                tr("Full Speed", "Full Speed"),
                12.0,
                if fs {
                    ACCENT_PERFORMANCE
                } else if fs_enabled {
                    TEXT_PRIMARY
                } else {
                    TEXT_MUTED
                },
            ))
            .on_hover_text(fs_tip);
            let fs_sw = toggle_switch_labeled(ui, "Full Speed", fs, fs_enabled)
                .on_hover_text(fs_tip)
                .on_disabled_hover_text(fs_disabled_tip);
            if fs_sw.clicked() && fs_enabled {
                actions.push(PowerLimitUiAction::SetFullSpeed(!fs));
            }

            if ai_supported {
                ui.add_space(6.0);
                draw_icon(
                    ui,
                    IconKind::Bolt,
                    13.5,
                    if ai_custom_on {
                        ACCENT_WARN
                    } else {
                        ACCENT_QUIET
                    },
                );
                ui.label(strong_text(
                    "AI Mode",
                    12.0,
                    if ai_custom_on {
                        ACCENT_WARN
                    } else {
                        TEXT_PRIMARY
                    },
                ))
                .on_hover_text(ai_mode_tooltip());
                let ai_sw = toggle_switch_labeled(ui, "AI Mode", ai_custom_on, true)
                    .on_hover_text(ai_mode_tooltip());
                if ai_sw.clicked() {
                    actions.push(PowerLimitUiAction::SetAiMode(!ai_custom_on));
                }
                if ai_custom_on {
                    status_badge(ui, tr("Dynamic", "Dinamic"), ACCENT_WARN);
                }
            }
        });
    };

    card_frame().show(ui, |ui| {
        let narrow = ui.available_width() < 640.0;
        if narrow {
            render_section_tabs(ui, section);
            ui.add_space(8.0);
            render_global_toggles(ui, actions);
        } else {
            ui.horizontal(|ui| {
                render_section_tabs(ui, section);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    render_global_toggles(ui, actions);
                });
            });
        }
    });

    ui.add_space(10.0);
}

/// Renders the redesigned 2-column CPU/GPU Power & Thermal Limits sub-view.
/// Applying runs through the shared Custom Mode footer bar rendered below `Limits` and `Fan Curve`.
pub fn render_custom_limits_view(
    ui: &mut Ui,
    hw: &FullHardwareSnapshot,
    config: &AppConfig,
    on_ac: bool,
    temp_full_speed_mode: Option<PowerMode>,
    draft_limits: &mut BTreeMap<u32, u32>,
) {
    let ai_custom_on = hw.gamezone_caps.ai_mode_supported && config.ai_engine_custom_mode;
    let is_custom_mode = hw.gamezone_state.power_mode == Some(PowerMode::Custom);
    let can_apply = on_ac && is_custom_mode;
    let ai_tip = ai_limit_disabled_tip();

    if let Some(prev) = temp_full_speed_mode {
        let notice = if is_ro() {
            format!(
                "Full Speed este activ prin Custom Mode temporar cu limitele BIOS pentru {}. Profilul Custom salvat și valorile draft de mai jos rămân neatinse și revin când oprești Full Speed. (Apăsarea Aplică iese din modul temporar {}.)",
                prev.label(),
                prev.label()
            )
        } else {
            format!(
                "Full Speed is active via temporary Custom Mode using {}'s BIOS limits. Your saved Custom profile and drafts below are untouched and will return when Full Speed is turned off. (Clicking Apply exits temporary {} mode.)",
                prev.label(),
                prev.label()
            )
        };
        status_notice_banner(ui, IconKind::Info, ACCENT_WARN, &notice);
        ui.add_space(8.0);
    }

    if ai_custom_on {
        status_notice_banner(
            ui,
            IconKind::Warning,
            ACCENT_WARN,
            tr(
                "AI Mode is ON: CPU/GPU power & thermal limits are dynamically adjusted by AI Engine and greyed out below. Fan curves and Full Speed stay active.",
                "AI Mode este PORNIT: limitele de putere și temperatură CPU/GPU sunt ajustate dinamic de AI Engine și dezactivate mai jos. Curba de ventilatoare și Full Speed rămân active.",
            ),
        );
        ui.add_space(8.0);
    } else if !can_apply {
        let notice = if !on_ac && !is_custom_mode {
            tr(
                "Applying limits requires Custom Mode + AC power. You can still inspect, draft, save, export, and import profiles.",
                "Aplicarea limitelor necesită Custom Mode + alimentare AC. Poți în continuare să inspectezi, pregătești, salvezi, exporți și imporți profiluri.",
            )
        } else if !on_ac {
            tr(
                "Applying limits requires AC power. You can still prepare and save draft limits for later.",
                "Aplicarea limitelor necesită alimentare AC. Poți în continuare să pregătești și să salvezi valori draft.",
            )
        } else {
            tr(
                "Custom Mode is not active. You can still draft and save limits; click Apply on AC in Custom Mode to write them to BIOS.",
                "Custom Mode nu este activ. Poți pregăti și salva valori draft; apasă Aplică pe AC în Custom Mode pentru a le scrie în BIOS.",
            )
        };
        status_notice_banner(ui, IconKind::Info, ACCENT_WARN, notice);
        ui.add_space(8.0);
    }

    if hw.power_limits.is_empty() {
        card_frame().show(ui, |ui| {
            ui.horizontal(|ui| {
                draw_icon(ui, IconKind::Warning, 15.0, ACCENT_WARN);
                ui.label(strong_text(
                    tr(
                        "No configurable BIOS limits detected.",
                        "Nu s-au detectat limite configurabile în BIOS.",
                    ),
                    13.0,
                    ACCENT_WARN,
                ));
            });
            ui.add_space(4.0);
            let hint = if hw.is_elevated {
                tr(
                    "This model's BIOS does not expose configurable Custom Mode power limits. Switch to the Fan Curve tab to customize cooling.",
                    "BIOS-ul acestui model nu expune limite de putere configurabile. Comută în fila Ventilatoare pentru a personaliza răcirea.",
                )
            } else {
                tr(
                    "Restart as Administrator (UAC), then refresh hardware state.",
                    "Repornește ca Administrator (UAC), apoi reîmprospătează starea hardware.",
                )
            };
            ui.label(RichText::new(hint).size(12.0).color(TEXT_MUTED));
        });
        return;
    }

    let grouped = group_power_limits(&hw.power_limits);
    let two_col =
        !grouped.cpu.is_empty() && !grouped.gpu.is_empty() && ui.available_width() >= 680.0;

    if two_col {
        let gap = 10.0;
        let col_w = ((ui.available_width() - gap) * 0.5).floor();
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            ui.allocate_ui_with_layout(
                Vec2::new(col_w, 0.0),
                egui::Layout::top_down(egui::Align::LEFT),
                |ui| {
                    render_limit_group_card(
                        ui,
                        IconKind::Dashboard,
                        tr("CPU Limits", "Limite CPU"),
                        ACCENT_QUIET,
                        &grouped.cpu,
                        hw,
                        ai_custom_on,
                        ai_tip,
                        temp_full_speed_mode,
                        draft_limits,
                    );
                },
            );
            ui.allocate_ui_with_layout(
                Vec2::new(col_w, 0.0),
                egui::Layout::top_down(egui::Align::LEFT),
                |ui| {
                    render_limit_group_card(
                        ui,
                        IconKind::Bolt,
                        tr("GPU Limits", "Limite GPU"),
                        ACCENT_CUSTOM,
                        &grouped.gpu,
                        hw,
                        ai_custom_on,
                        ai_tip,
                        temp_full_speed_mode,
                        draft_limits,
                    );
                },
            );
        });
    } else {
        if !grouped.cpu.is_empty() {
            render_limit_group_card(
                ui,
                IconKind::Dashboard,
                tr("CPU Limits", "Limite CPU"),
                ACCENT_QUIET,
                &grouped.cpu,
                hw,
                ai_custom_on,
                ai_tip,
                temp_full_speed_mode,
                draft_limits,
            );
            ui.add_space(10.0);
        }
        if !grouped.gpu.is_empty() {
            render_limit_group_card(
                ui,
                IconKind::Bolt,
                tr("GPU Limits", "Limite GPU"),
                ACCENT_CUSTOM,
                &grouped.gpu,
                hw,
                ai_custom_on,
                ai_tip,
                temp_full_speed_mode,
                draft_limits,
            );
        }
    }

    if !grouped.other.is_empty() {
        ui.add_space(10.0);
        render_limit_group_card(
            ui,
            IconKind::Sliders,
            tr("Other BIOS Limits", "Alte Limite BIOS"),
            ACCENT_OK,
            &grouped.other,
            hw,
            ai_custom_on,
            ai_tip,
            temp_full_speed_mode,
            draft_limits,
        );
    }
}

/// Formats the combined status summary line for the shared Custom Mode footer bar.
pub fn format_custom_mode_footer_status(
    ai_custom_on: bool,
    temp_full_speed_mode: Option<PowerMode>,
    dirty_limits_count: usize,
    fan_curve_dirty: bool,
) -> (String, Color32) {
    if let Some(prev) = temp_full_speed_mode {
        let txt = if ai_custom_on {
            if is_ro() {
                format!("{} temporar + Full Speed — AI Mode activ", prev.label())
            } else {
                format!("Temporary {} + Full Speed — AI Mode active", prev.label())
            }
        } else if is_ro() {
            format!(
                "{} temporar + Full Speed — drafturile sunt păstrate",
                prev.label()
            )
        } else {
            format!(
                "Temporary {} + Full Speed — drafts paused",
                prev.label()
            )
        };
        return (txt, mode_color(prev));
    }
    if ai_custom_on {
        let txt = if fan_curve_dirty {
            tr(
                "AI Mode active — fan curve edited",
                "AI Mode activ — curba de ventilatoare a fost modificată",
            )
        } else {
            tr(
                "AI Mode active — only fan curve applies",
                "AI Mode activ — doar curba de ventilatoare se aplică",
            )
        };
        return (txt.to_string(), ACCENT_WARN);
    }
    match (dirty_limits_count > 0, fan_curve_dirty) {
        (true, true) => {
            let word = tr_plural(
                dirty_limits_count,
                "limit",
                "limits",
                "limită",
                "limite",
            );
            let txt = if is_ro() {
                format!("{dirty_limits_count} {word} + curbă ventilatoare modificate")
            } else {
                format!("{dirty_limits_count} {word} + fan curve edited")
            };
            (txt, ACCENT_QUIET)
        }
        (true, false) => {
            let word = tr_plural(
                dirty_limits_count,
                "limit",
                "limits",
                "limită",
                "limite",
            );
            let txt = if is_ro() {
                let adj = if dirty_limits_count == 1 {
                    "modificată"
                } else {
                    "modificate"
                };
                format!("{dirty_limits_count} {word} {adj}")
            } else {
                format!("{dirty_limits_count} {word} edited")
            };
            (txt, ACCENT_QUIET)
        }
        (false, true) => (
            tr("Fan curve edited", "Curbă ventilatoare modificată").to_string(),
            ACCENT_QUIET,
        ),
        (false, false) => (
            tr("All changes active", "Toate modificările sunt active").to_string(),
            TEXT_MUTED,
        ),
    }
}

/// Renders the single shared footer bar beneath both `Limits` and `Fan Curve`:
/// one honest combined status summary + `Discard` + `Apply Changes`.
#[allow(clippy::too_many_arguments)]
pub fn render_custom_mode_footer_bar(
    ui: &mut Ui,
    hw: &FullHardwareSnapshot,
    config: &AppConfig,
    on_ac: bool,
    temp_full_speed_mode: Option<PowerMode>,
    draft_limits: &BTreeMap<u32, u32>,
    dirty_limits_count: usize,
    fan_curve_dirty: bool,
    actions: &mut Vec<PowerLimitUiAction>,
) {
    let ai_custom_on = hw.gamezone_caps.ai_mode_supported && config.ai_engine_custom_mode;
    let is_custom_mode = hw.gamezone_state.power_mode == Some(PowerMode::Custom);
    let can_apply_mode = on_ac && is_custom_mode;
    let effective_dirty_limits = if ai_custom_on { 0 } else { dirty_limits_count };
    let has_changes = effective_dirty_limits > 0 || fan_curve_dirty;
    let apply_enabled = can_apply_mode && has_changes;
    let discard_enabled = has_changes && temp_full_speed_mode.is_none();

    let status_line = format_custom_mode_footer_status(
        ai_custom_on,
        temp_full_speed_mode,
        effective_dirty_limits,
        fan_curve_dirty,
    );

    let build_dirty_limits = || -> Vec<(PowerLimitSpec, u32)> {
        if ai_custom_on {
            return Vec::new();
        }
        hw.power_limits
            .iter()
            .filter_map(|s| {
                let v = draft_limits.get(&s.id).copied().unwrap_or(s.current_value);
                (v != s.current_value).then(|| (s.clone(), v))
            })
            .collect()
    };

    card_frame().show(ui, |ui| {
        let render_action_btns = |ui: &mut Ui, actions: &mut Vec<PowerLimitUiAction>| {
            let discard_tip = if ai_custom_on {
                tr(
                    "Revert unsaved fan curve changes back to the active BIOS curve.",
                    "Revine cu curba de ventilatoare nesalvată la curba activă din BIOS.",
                )
            } else {
                tr(
                    "Revert unsaved limit and fan curve changes back to active BIOS values.",
                    "Revine cu modificările nesalvate de limite și ventilatoare la valorile active din BIOS.",
                )
            };
            let discard_disabled_tip = if temp_full_speed_mode.is_some() {
                tr(
                    "Turn off Full Speed to restore your previous Custom limits before discarding drafts.",
                    "Oprește Full Speed pentru a restaura limitele Custom anterioare înainte de a anula drafturile.",
                )
            } else {
                tr(
                    "No unsaved changes to discard.",
                    "Nu există modificări nesalvate de anulat.",
                )
            };
            if icon_button(
                ui,
                IconKind::Reset,
                tr("Discard", "Renunță"),
                None,
                discard_enabled,
            )
            .on_hover_text(discard_tip)
            .on_disabled_hover_text(discard_disabled_tip)
            .clicked()
            {
                actions.push(PowerLimitUiAction::DiscardDrafts);
            }

            let apply_tip = if let Some(prev) = temp_full_speed_mode {
                if is_ro() {
                    format!(
                        "Scrie în BIOS modificările făcute (limite și/sau curbă) și iese din modul temporar {}.",
                        prev.label()
                    )
                } else {
                    format!(
                        "Write changed limits and/or fan curve to BIOS and exit temporary {} mode.",
                        prev.label()
                    )
                }
            } else if ai_custom_on {
                tr(
                    "Write the edited Custom fan curve to BIOS (AI-managed limits are skipped).",
                    "Scrie curba Custom modificată în BIOS (limitele gestionate de AI sunt omise).",
                )
                .to_string()
            } else {
                tr(
                    "Write edited power/thermal limits and/or fan curve to BIOS in one step.",
                    "Scrie limitele și/sau curba de ventilatoare modificate în BIOS dintr-un singur pas.",
                )
                .to_string()
            };
            let apply_disabled_tip = if !can_apply_mode {
                apply_disabled_tooltip(on_ac, is_custom_mode)
            } else if ai_custom_on {
                tr(
                    "Edit the fan curve to apply (power & thermal limits are managed by AI Mode).",
                    "Editează curba de ventilatoare pentru a aplica (limitele sunt gestionate de AI Mode).",
                )
            } else {
                tr(
                    "No unsaved changes to apply.",
                    "Nu există modificări nesalvate de aplicat.",
                )
            };
            if icon_button(
                ui,
                IconKind::Check,
                tr("Apply Changes", "Aplică Modificările"),
                Some(ACCENT_CUSTOM),
                apply_enabled,
            )
            .on_hover_text(apply_tip)
            .on_disabled_hover_text(apply_disabled_tip)
            .clicked()
            {
                actions.push(PowerLimitUiAction::ApplyChanges {
                    limits: build_dirty_limits(),
                    apply_fans: fan_curve_dirty,
                });
            }
        };

        if ui.available_width() < 560.0 {
            ui.label(strong_text(&status_line.0, 12.0, status_line.1));
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                render_action_btns(ui, actions);
            });
        } else {
            ui.horizontal(|ui| {
                ui.label(strong_text(&status_line.0, 12.0, status_line.1));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    render_action_btns(ui, actions);
                });
            });
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn render_limit_group_card(
    ui: &mut Ui,
    icon: IconKind,
    title: &str,
    accent: Color32,
    specs: &[&PowerLimitSpec],
    hw: &FullHardwareSnapshot,
    ai_custom_on: bool,
    ai_tip: &str,
    temp_full_speed_mode: Option<PowerMode>,
    draft_limits: &mut BTreeMap<u32, u32>,
) {
    card_frame().show(ui, |ui| {
        ui.horizontal(|ui| {
            draw_icon(ui, icon, 14.0, accent);
            ui.label(strong_text(title, 13.5, TEXT_PRIMARY));
            ui.label(
                RichText::new(format!("({})", specs.len()))
                    .size(11.5)
                    .color(TEXT_MUTED),
            );
        });
        ui.add_space(8.0);

        for (idx, spec) in specs.iter().enumerate() {
            let entry = draft_limits
                .entry(spec.id)
                .or_insert(spec.current_value);
            let dirty = *entry != spec.current_value;
            let ai_locked = ai_custom_on && is_ai_managed_power_limit(spec.id);
            let short_lbl = short_limit_label(spec);

            // Row 1: short label (+ badge) on left, crisp tabular readout + range on right
            ui.horizontal(|ui| {
                ui.label(strong_text(
                    &short_lbl,
                    12.5,
                    if ai_locked { TEXT_MUTED } else { TEXT_PRIMARY },
                ))
                .on_hover_text(&spec.name);
                if ai_locked {
                    status_badge(ui, tr("AI", "AI"), ACCENT_WARN);
                } else if let Some(prev) = temp_full_speed_mode.filter(|_| dirty) {
                    let live_badge = if is_ro() {
                        format!("Activ: {}{}", spec.current_value, spec.unit)
                    } else {
                        format!("Live: {}{}", spec.current_value, spec.unit)
                    };
                    let tip = if is_ro() {
                        format!(
                            "Limita hardware activă acum din {} temporar + Full Speed (sliderul păstrează draftul {}{}).",
                            prev.label(),
                            *entry,
                            spec.unit
                        )
                    } else {
                        format!(
                            "Currently active hardware limit from temporary {} + Full Speed (draft slider holds {}{}).",
                            prev.label(),
                            *entry,
                            spec.unit
                        )
                    };
                    status_badge(ui, &live_badge, mode_color(prev)).on_hover_text(tip);
                } else if dirty {
                    status_badge(ui, tr("Edited", "Modificat"), ACCENT_QUIET);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!("[{}–{}]", spec.min, spec.max))
                            .monospace()
                            .size(10.5)
                            .color(TEXT_MUTED),
                    );
                    let readout_col = if ai_locked || temp_full_speed_mode.is_some() {
                        TEXT_MUTED
                    } else if dirty {
                        ACCENT_QUIET
                    } else {
                        TEXT_PRIMARY
                    };
                    ui.label(
                        RichText::new(format!("{}{}", *entry, spec.unit))
                            .monospace()
                            .strong()
                            .size(12.5)
                            .color(readout_col),
                    );
                });
            });

            // Row 2: clean slider (no value box duplication) + compact Q/B/P BIOS reference
            let q_val = hw.bios_mode_presets.quiet.get(&spec.id).copied();
            let b_val = hw.bios_mode_presets.balanced.get(&spec.id).copied();
            let p_val = hw.bios_mode_presets.performance.get(&spec.id).copied();
            let ref_txt = if q_val.is_some() || b_val.is_some() || p_val.is_some() {
                format!(
                    "Q:{} B:{} P:{}",
                    q_val.map(|v| v.to_string()).unwrap_or_else(|| "—".into()),
                    b_val.map(|v| v.to_string()).unwrap_or_else(|| "—".into()),
                    p_val.map(|v| v.to_string()).unwrap_or_else(|| "—".into()),
                )
            } else {
                format!("Def:{}{}", spec.default_value, spec.unit)
            };

            ui.add_space(2.0);
            let avail_w = ui.available_width();
            let show_ref_inline = avail_w >= 290.0;
            let ref_reserve = if show_ref_inline { 98.0 } else { 0.0 };
            ui.horizontal(|ui| {
                ui.spacing_mut().slider_width = (avail_w - ref_reserve - 10.0).clamp(110.0, 260.0);
                let mut val = *entry;
                let slider = egui::Slider::new(&mut val, spec.min..=spec.max)
                    .step_by(spec.step.max(1) as f64)
                    .show_value(false);
                let resp = ui
                    .add_enabled(!ai_locked, slider)
                    .on_hover_text(&spec.name)
                    .on_disabled_hover_text(ai_tip);
                resp.widget_info(|| {
                    egui::WidgetInfo::labeled(
                        egui::WidgetType::Slider,
                        !ai_locked,
                        format!("{} ({}{})", spec.name, *entry, spec.unit),
                    )
                });
                if resp.changed() {
                    *entry = spec.snap_value(val);
                }

                if show_ref_inline {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            RichText::new(&ref_txt)
                                .monospace()
                                .size(10.0)
                                .color(TEXT_MUTED),
                        )
                        .on_hover_text(tr(
                            "Factory BIOS values: Quiet / Balanced / Performance",
                            "Valori BIOS din fabrică: Quiet / Balanced / Performance",
                        ));
                    });
                }
            });
            if !show_ref_inline {
                ui.label(
                    RichText::new(&ref_txt)
                        .monospace()
                        .size(10.0)
                        .color(TEXT_MUTED),
                );
            }

            if idx + 1 < specs.len() {
                ui.add_space(6.0);
                ui.painter().hline(
                    ui.available_rect_before_wrap().x_range(),
                    ui.cursor().top(),
                    Stroke::new(1.0_f32, BORDER_SUBTLE),
                );
                ui.add_space(7.0);
            }
        }
    });
}

/// Renders the dedicated `Profiles` sub-view: Saved Profiles (vertical rows + Save bar)
/// and BIOS Baselines (2×2 mode cards + non-timed Reset BIOS Defaults).
pub fn render_custom_profiles_view(
    ui: &mut Ui,
    hw: &FullHardwareSnapshot,
    config: &AppConfig,
    on_ac: bool,
    new_preset_name: &mut String,
    actions: &mut Vec<PowerLimitUiAction>,
) {
    let ai_custom_on = hw.gamezone_caps.ai_mode_supported && config.ai_engine_custom_mode;
    let is_custom_mode = hw.gamezone_state.power_mode == Some(PowerMode::Custom);
    let can_apply = on_ac && is_custom_mode;
    let apply_disabled_tip = apply_disabled_tooltip(on_ac, is_custom_mode);

    let reset_confirm_id = ui.id().with("custom_profiles_reset_bios_confirm");
    let delete_confirm_id = ui.id().with("custom_profiles_delete_confirm");
    let mut reset_pending = get_pending_confirm::<bool>(ui, reset_confirm_id).unwrap_or(false);
    let mut pending_delete = get_pending_confirm::<String>(ui, delete_confirm_id);
    if !can_apply || ai_custom_on {
        reset_pending = false;
    }
    if (reset_pending || pending_delete.is_some()) && take_escape_cancel(ui) {
        reset_pending = false;
        pending_delete = None;
    }

    // Card 1: Saved Profiles
    card_frame().show(ui, |ui| {
        ui.horizontal(|ui| {
            draw_icon(ui, IconKind::Save, 14.0, ACCENT_QUIET);
            ui.label(strong_text(
                tr("Saved Profiles", "Profiluri Salvate"),
                13.5,
                TEXT_PRIMARY,
            ));
            let n = config.custom_presets.len();
            let word = tr_plural(n, "saved", "saved", "salvat", "salvate");
            status_badge(ui, &format!("{n} {word}"), ACCENT_QUIET);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if icon_button(ui, IconKind::Upload, tr("Import", "Importă"), None, true)
                    .on_hover_text(tr(
                        "Import profiles from a .toml file (merges with existing profiles).",
                        "Importă profiluri dintr-un fișier .toml (le îmbină cu cele existente).",
                    ))
                    .clicked()
                {
                    pending_delete = None;
                    actions.push(PowerLimitUiAction::ImportPresets);
                }
            });
        });

        ui.add_space(8.0);

        if config.custom_presets.is_empty() {
            well_frame().show(ui, |ui| {
                ui.label(
                    RichText::new(tr(
                        "No saved profiles yet. Tune Limits and Fan Curve, then save a profile below.",
                        "Nu ai profiluri salvate încă. Ajustează Limitele și Ventilatoarele, apoi salvează mai jos.",
                    ))
                    .size(12.0)
                    .color(TEXT_MUTED),
                );
            });
        } else {
            for (idx, preset) in config.custom_presets.iter().enumerate() {
                let is_active = config
                    .active_preset
                    .as_deref()
                    .is_some_and(|a| a.eq_ignore_ascii_case(&preset.name));
                let is_confirming = pending_delete
                    .as_deref()
                    .is_some_and(|d| d.eq_ignore_ascii_case(&preset.name));
                let summary = format_preset_summary(preset);

                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(8.0, 4.0);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        ui.horizontal(|ui| {
                            ui.label(strong_text(
                                &preset.name,
                                12.5,
                                if is_active {
                                    ACCENT_CUSTOM
                                } else {
                                    TEXT_PRIMARY
                                },
                            ));
                            if is_active {
                                status_badge(ui, tr("Active", "Activ"), ACCENT_CUSTOM);
                            }
                            if preset.fan_full_speed {
                                status_badge(ui, "Full Speed", ACCENT_PERFORMANCE);
                            }
                        });
                        ui.label(
                            RichText::new(summary)
                                .monospace()
                                .size(10.5)
                                .color(TEXT_MUTED),
                        );
                    });

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if is_confirming {
                            if icon_button(
                                ui,
                                IconKind::Close,
                                tr("Cancel", "Anulează"),
                                None,
                                true,
                            )
                            .clicked()
                            {
                                pending_delete = None;
                            }
                            if icon_button(
                                ui,
                                IconKind::Warning,
                                tr("Delete?", "Șterge?"),
                                Some(ACCENT_PERFORMANCE),
                                true,
                            )
                            .on_hover_text(tr(
                                "Permanently delete this saved profile.",
                                "Șterge definitiv acest profil salvat.",
                            ))
                            .clicked()
                            {
                                pending_delete = None;
                                actions.push(PowerLimitUiAction::DeleteSavedPreset {
                                    name: preset.name.clone(),
                                });
                            }
                        } else {
                            let del_tip = if is_ro() {
                                format!("Șterge profilul '{}' (cere confirmare)", preset.name)
                            } else {
                                format!("Delete profile '{}' (asks for confirmation)", preset.name)
                            };
                            if close_icon_button(ui, &del_tip).clicked() {
                                pending_delete = Some(preset.name.clone());
                            }
                            if icon_button(
                                ui,
                                IconKind::Download,
                                tr("Export", "Exportă"),
                                None,
                                true,
                            )
                            .on_hover_text(tr(
                                "Export this profile to a .toml file.",
                                "Exportă acest profil într-un fișier .toml.",
                            ))
                            .clicked()
                            {
                                pending_delete = None;
                                actions.push(PowerLimitUiAction::ExportSelectedPreset {
                                    name: preset.name.clone(),
                                });
                            }
                            if icon_button(
                                ui,
                                IconKind::Power,
                                tr("Apply", "Aplică"),
                                Some(ACCENT_CUSTOM),
                                can_apply,
                            )
                            .on_hover_text(tr(
                                "Load and apply this profile in Custom Mode (limits + fans).",
                                "Încarcă și aplică acest profil în Custom Mode (limite + ventilatoare).",
                            ))
                            .on_disabled_hover_text(apply_disabled_tip)
                            .clicked()
                            {
                                pending_delete = None;
                                actions.push(PowerLimitUiAction::LoadSavedPreset {
                                    name: preset.name.clone(),
                                    apply_now: true,
                                });
                            }
                            if icon_button(
                                ui,
                                IconKind::Copy,
                                tr("Load", "Încarcă"),
                                Some(ACCENT_QUIET),
                                true,
                            )
                            .on_hover_text(tr(
                                "Load profile values into the editor for review before applying.",
                                "Încarcă valorile profilului în editor pentru revizuire înainte de aplicare.",
                            ))
                            .clicked()
                            {
                                pending_delete = None;
                                actions.push(PowerLimitUiAction::LoadSavedPreset {
                                    name: preset.name.clone(),
                                    apply_now: false,
                                });
                            }
                        }
                    });
                });

                if idx + 1 < config.custom_presets.len() {
                    ui.add_space(6.0);
                    ui.separator();
                    ui.add_space(6.0);
                }
            }
        }

        ui.add_space(10.0);
        ui.separator();
        ui.add_space(8.0);

        // Save current editor configuration strip
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
            ui.label(
                RichText::new(tr("Save current setup:", "Salvează configurația:"))
                    .size(12.0)
                    .color(TEXT_MUTED),
            );
            let resp = ui.add(
                egui::TextEdit::singleline(new_preset_name)
                    .hint_text(tr("e.g. Gaming 45W Cool", "ex. Gaming 45W Rece"))
                    .desired_width(190.0),
            );
            let trimmed = new_preset_name.trim().to_string();
            let can_save = !trimmed.is_empty();
            let enter_pressed =
                can_save && resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if (icon_button(
                ui,
                IconKind::Save,
                tr("Save Profile", "Salvează Profil"),
                Some(ACCENT_QUIET),
                can_save,
            )
            .on_hover_text(tr(
                "Save current limits + fan curve + Full Speed under this name (updates if it already exists).",
                "Salvează limitele + curba de ventilatoare + Full Speed sub acest nume (dacă există, îl actualizează).",
            ))
            .on_disabled_hover_text(tr(
                "Enter a profile name first.",
                "Introdu mai întâi un nume pentru profil.",
            ))
            .clicked()
                || enter_pressed)
                && can_save
            {
                actions.push(PowerLimitUiAction::SaveCurrentPreset { name: trimmed });
                new_preset_name.clear();
            }

            if let Some(ref active_name) = config.active_preset {
                let update_lbl = if is_ro() {
                    format!("Actualizează '{active_name}'")
                } else {
                    format!("Update '{active_name}'")
                };
                if icon_button(ui, IconKind::Check, &update_lbl, Some(ACCENT_CUSTOM), true)
                    .on_hover_text(tr(
                        "Overwrite the active profile with the current draft limits and fan curve.",
                        "Suprascrie profilul activ cu limitele și curba curentă din editor.",
                    ))
                    .clicked()
                {
                    actions.push(PowerLimitUiAction::SaveCurrentPreset {
                        name: active_name.clone(),
                    });
                }
            }
        });
    });

    ui.add_space(10.0);

    // Card 2: BIOS Baselines (2x2 well tiles + Reset BIOS Defaults)
    card_frame().show(ui, |ui| {
        ui.horizontal(|ui| {
            draw_icon(ui, IconKind::Copy, 14.0, ACCENT_CUSTOM);
            ui.label(strong_text(
                tr("BIOS Baselines", "Preseturi BIOS"),
                13.5,
                TEXT_PRIMARY,
            ));
        });
        ui.add_space(2.0);
        ui.label(
            RichText::new(tr(
                "Load real factory power limits and 10-step fan curves into the editor as a starting point.",
                "Încarcă limitele reale din fabrică și curba pe 10 trepte ca punct de pornire în editor.",
            ))
            .size(11.5)
            .color(TEXT_MUTED),
        );
        ui.add_space(8.0);

        let modes = [
            PowerMode::Quiet,
            PowerMode::Balanced,
            PowerMode::Performance,
            PowerMode::Custom,
        ];
        let two_col = ui.available_width() >= 540.0;
        let render_tile = |ui: &mut Ui, mode: PowerMode, actions: &mut Vec<PowerLimitUiAction>| {
            let accent = mode_color(mode);
            let title = if mode == PowerMode::Custom {
                tr("Default Custom", "Custom Implicit").to_string()
            } else {
                format!("{} (BIOS)", mode.label())
            };
            let summary = bios_baseline_short_summary(hw, mode);
            let tip = bios_mode_preset_tooltip(hw, mode);

            well_frame().show(ui, |ui| {
                ui.horizontal(|ui| {
                    let (dot_rect, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                    ui.painter().circle_filled(dot_rect.center(), 3.5, accent);
                    ui.label(strong_text(&title, 12.5, TEXT_PRIMARY))
                        .on_hover_text(&tip);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if icon_button(
                            ui,
                            IconKind::Copy,
                            tr("Load", "Încarcă"),
                            Some(accent),
                            true,
                        )
                        .on_hover_text(&tip)
                        .clicked()
                        {
                            actions.push(PowerLimitUiAction::LoadBiosModePreset(mode));
                        }
                    });
                });
                ui.add_space(2.0);
                ui.label(
                    RichText::new(summary)
                        .monospace()
                        .size(10.5)
                        .color(TEXT_MUTED),
                )
                .on_hover_text(&tip);
            });
        };

        if two_col {
            let gap = 8.0;
            let col_w = ((ui.available_width() - gap) * 0.5).floor();
            for pair in modes.chunks(2) {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    for &mode in pair {
                        ui.allocate_ui_with_layout(
                            Vec2::new(col_w, 0.0),
                            egui::Layout::top_down(egui::Align::LEFT),
                            |ui| render_tile(ui, mode, actions),
                        );
                    }
                });
                ui.add_space(6.0);
            }
        } else {
            for mode in modes {
                render_tile(ui, mode, actions);
                ui.add_space(6.0);
            }
        }

        if !hw.power_limits.is_empty() {
            ui.add_space(4.0);
            ui.separator();
            ui.add_space(8.0);
            let reset_enabled = can_apply && !ai_custom_on;
            let reset_disabled_tip = if ai_custom_on {
                ai_limit_disabled_tip()
            } else {
                apply_disabled_tip
            };
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(tr(
                        "Restore all power & thermal limits to factory BIOS defaults:",
                        "Readuce toate limitele de putere și temperatură la valorile BIOS din fabrică:",
                    ))
                    .size(11.5)
                    .color(TEXT_MUTED),
                );
                if reset_pending {
                    if icon_button(
                        ui,
                        IconKind::Warning,
                        tr("Confirm Reset BIOS?", "Confirmi resetarea BIOS?"),
                        Some(ACCENT_PERFORMANCE),
                        reset_enabled,
                    )
                    .on_disabled_hover_text(reset_disabled_tip)
                    .clicked()
                    {
                        reset_pending = false;
                        actions.push(PowerLimitUiAction::ResetDefaults);
                    }
                    if icon_button(ui, IconKind::Close, tr("Cancel", "Anulează"), None, true)
                        .clicked()
                    {
                        reset_pending = false;
                    }
                } else if icon_button(
                    ui,
                    IconKind::Reset,
                    tr("Reset BIOS", "Resetează BIOS"),
                    None,
                    reset_enabled,
                )
                .on_hover_text(tr(
                    "Ask for confirmation before resetting all BIOS power limits to factory defaults.",
                    "Cere confirmare înainte de a reseta toate limitele BIOS la valorile din fabrică.",
                ))
                .on_disabled_hover_text(reset_disabled_tip)
                .clicked()
                {
                    reset_pending = true;
                }
            });
        }
    });

    set_pending_confirm(ui, reset_confirm_id, reset_pending.then_some(true));
    set_pending_confirm(ui, delete_confirm_id, pending_delete);
}

fn format_preset_summary(preset: &CustomPreset) -> String {
    let min_rpm = preset.fan_rpm.iter().copied().min().unwrap_or(0);
    let max_rpm = preset.fan_rpm.iter().copied().max().unwrap_or(0);
    let n = preset.power_limits.len();
    let lim_word = tr_plural(n, "limit", "limits", "limită", "limite");
    format!("{min_rpm}–{max_rpm} RPM · {n} {lim_word}")
}

fn bios_baseline_short_summary(hw: &FullHardwareSnapshot, mode: PowerMode) -> String {
    let mode_map = hw.bios_mode_presets.for_mode(mode);
    let find_val = |prefix: u32| -> Option<(u32, &'static str)> {
        hw.power_limits
            .iter()
            .find(|s| (s.id >> 16) == prefix)
            .map(|s| {
                let v = mode_map
                    .and_then(|m| m.get(&s.id).copied())
                    .unwrap_or(s.default_value);
                (v, s.unit)
            })
    };
    let mut parts = Vec::new();
    if let Some((v, u)) = find_val(0x0102) {
        parts.push(format!("PL1 {v}{u}"));
    }
    if let Some((v, u)) = find_val(0x0202) {
        parts.push(format!("cTGP {v}{u}"));
    }
    if parts.is_empty() {
        tr("10-step BIOS fan curve", "Curbă ventilatoare BIOS (10 trepte)").to_string()
    } else {
        parts.push(tr("10-step curve", "10 trepte").to_string());
        parts.join(" · ")
    }
}

/// Formats a rich hover preview listing the real BIOS power/thermal limits that will be loaded
/// for `Quiet`, `Balanced`, `Performance`, or `Default Custom`.
pub fn bios_mode_preset_tooltip(hw: &FullHardwareSnapshot, mode: PowerMode) -> String {
    let mut lines = Vec::new();
    let header = if mode == PowerMode::Custom {
        tr(
            "Default BIOS values for Custom Mode:",
            "Valori implicite BIOS pentru Custom Mode:",
        )
    } else {
        match mode {
            PowerMode::Quiet => tr(
                "Actual BIOS values for Quiet Mode:",
                "Valori reale BIOS pentru Quiet Mode:",
            ),
            PowerMode::Balanced => tr(
                "Actual BIOS values for Balanced Mode:",
                "Valori reale BIOS pentru Balanced Mode:",
            ),
            PowerMode::Performance => tr(
                "Actual BIOS values for Performance Mode:",
                "Valori reale BIOS pentru Performance Mode:",
            ),
            PowerMode::Custom => unreachable!(),
        }
    };
    lines.push(header.to_string());

    let mode_map = hw.bios_mode_presets.for_mode(mode);
    for spec in &hw.power_limits {
        let val = mode_map
            .and_then(|m| m.get(&spec.id).copied())
            .unwrap_or(spec.default_value);
        lines.push(format!("• {}: {}{}", spec.name, val, spec.unit));
    }
    lines.push(
        tr(
            "• + Actual 10-step BIOS fan curve",
            "• + Curba reală de ventilatoare BIOS pe 10 trepte",
        )
        .to_string(),
    );
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_spec(id: u32, name: &str, cur: u32) -> PowerLimitSpec {
        PowerLimitSpec {
            id,
            name: name.to_string(),
            unit: "W",
            min: 10,
            max: 120,
            step: 1,
            default_value: 50,
            current_value: cur,
        }
    }

    #[test]
    fn identifies_ai_managed_cpu_and_gpu_limits() {
        assert!(is_ai_managed_power_limit(0x0101_FF00)); // sPPT / PL2
        assert!(is_ai_managed_power_limit(0x0102_FF00)); // SPL / PL1
        assert!(is_ai_managed_power_limit(0x0103_FF00)); // fPPT
        assert!(is_ai_managed_power_limit(0x0104_FF00)); // CPU Temp
        assert!(is_ai_managed_power_limit(0x0106_FF00)); // Cross-loading
        assert!(is_ai_managed_power_limit(0x0201_FF00)); // Dynamic Boost
        assert!(is_ai_managed_power_limit(0x0202_FF00)); // cTGP
        assert!(is_ai_managed_power_limit(0x0203_FF00)); // GPU Temp
        assert!(is_ai_managed_power_limit(0x0204_FF00)); // GPU TPP
        assert!(is_ai_managed_power_limit(0x020B_FF00)); // GPU->CPU Boost
        assert!(!is_ai_managed_power_limit(0x0402_0000)); // Fan Full Speed
        assert!(!is_ai_managed_power_limit(0x0403_0001)); // Fan RPM
    }

    #[test]
    fn groups_and_sorts_cpu_gpu_and_other_limits() {
        let specs = vec![
            mk_spec(0x0104_FF00, "CPU Temp", 100),
            mk_spec(0x0203_FF00, "GPU Temp", 87),
            mk_spec(0x0901_FF00, "Vendor Extra", 1),
            mk_spec(0x0102_FF00, "SPL / PL1", 45),
            mk_spec(0x0202_FF00, "cTGP", 60),
            mk_spec(0x0101_FF00, "sPPT / PL2", 50),
        ];
        let g = group_power_limits(&specs);
        assert_eq!(
            g.cpu.iter().map(|s| s.id).collect::<Vec<_>>(),
            vec![0x0102_FF00, 0x0101_FF00, 0x0104_FF00]
        );
        assert_eq!(
            g.gpu.iter().map(|s| s.id).collect::<Vec<_>>(),
            vec![0x0202_FF00, 0x0203_FF00]
        );
        assert_eq!(
            g.other.iter().map(|s| s.id).collect::<Vec<_>>(),
            vec![0x0901_FF00]
        );
    }

    #[test]
    fn counts_dirty_limits_accurately() {
        let specs = vec![
            mk_spec(0x0101_FF00, "PL2", 50),
            mk_spec(0x0102_FF00, "PL1", 45),
        ];
        let mut draft = BTreeMap::new();
        draft.insert(0x0101_FF00, 50);
        draft.insert(0x0102_FF00, 60);
        assert_eq!(count_dirty_limits(&specs, &draft), 1);
    }

    #[test]
    fn footer_status_covers_combined_ai_and_temp_states() {
        let (clean, _) = format_custom_mode_footer_status(false, None, 0, false);
        assert!(clean.contains("active"));

        let (both, col) = format_custom_mode_footer_status(false, None, 2, true);
        assert!(both.contains("2") && both.contains("fan curve"));
        assert_eq!(col, ACCENT_QUIET);

        let (ai_idle, ai_col) = format_custom_mode_footer_status(true, None, 3, false);
        assert!(ai_idle.contains("AI Mode"));
        assert_eq!(ai_col, ACCENT_WARN);

        let (ai_fan, _) = format_custom_mode_footer_status(true, None, 0, true);
        assert!(ai_fan.contains("fan curve"));

        let (temp, tcol) =
            format_custom_mode_footer_status(false, Some(PowerMode::Balanced), 2, false);
        assert!(temp.contains("Balanced") && temp.contains("Full Speed"));
        assert_eq!(tcol, mode_color(PowerMode::Balanced));
    }
}
