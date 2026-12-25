use std::collections::HashSet;
use std::f32::consts::FRAC_PI_2;
use std::time::{Duration, Instant};

use egui::{Color32, CornerRadius, CursorIcon, Frame, Margin, Pos2, RichText, Sense, Stroke, Ui, Vec2};

use crate::automation::autostart::AutostartMode;
use crate::config::AppConfig;
use crate::hardware::gamezone::PowerMode;
use crate::hardware::services::{ManagedServiceId, ServiceState, ServiceStatus};
use crate::hardware::FullHardwareSnapshot;
use crate::i18n::{is_ro, tr, tr_plural, Language};
use crate::ui::icons::{draw_icon, IconKind};
use crate::ui::motion::{animate_eased, ease_out_cubic, DUR_NORMAL};
use crate::ui::theme::{
    card_frame, get_pending_confirm, icon_button, meter_bar, page_header, section_heading,
    segmented_button, set_pending_confirm, setting_toggle_row, status_badge, strong_text,
    take_escape_cancel, well_frame, ACCENT_OK, ACCENT_PERFORMANCE, ACCENT_QUIET, ACCENT_WARN,
    BG_WELL, BORDER_STRONG, BORDER_SUBTLE, TEXT_MUTED, TEXT_PRIMARY,
};
use crate::updater::{ReleaseInfo, UpdateState, CURRENT_VERSION};

pub const PENDING_CONFIG_IMPORT_TTL: Duration = Duration::from_secs(8);

#[derive(Debug, Clone)]
pub struct PendingConfigImport {
    pub filename: String,
    pub config: AppConfig,
    pub from_legacy: bool,
    pub created_at: Instant,
}

#[derive(Debug, Clone, Default)]
pub struct ServicesViewState {
    pub loaded: bool,
    pub loading: bool,
    pub error: Option<String>,
    pub items: Vec<ServiceStatus>,
    pub busy: HashSet<ManagedServiceId>,
}

#[derive(Debug, Clone)]
pub enum SettingsUiAction {
    SaveConfig,
    SetLanguage(Language),
    SetAutostartMode(AutostartMode),
    CheckForUpdates,
    StartUpdateDownload(ReleaseInfo),
    CancelUpdateDownload,
    ApplyUpdate,
    OpenReleaseUrl(String),
    ExportFullConfig,
    PickImportFullConfig,
    ConfirmImportFullConfig,
    CancelImportFullConfig,
    ExportAllProfiles,
    ImportProfiles,
    RefreshServices,
    DisableService(ManagedServiceId),
    EnableService(ManagedServiceId),
    RefreshDiagnostic,
    NotifyCopied,
    UninstallApp,
}

pub fn format_mb(bytes: u64) -> String {
    let mb = (bytes as f64) / (1024.0 * 1024.0);
    format!("{mb:.1} MB")
}

/// Renders the `Settings` tab and returns `true` when the collapsible Hardware & BIOS Diagnostics
/// panel is expanded so the caller can lazily trigger a report probe.
#[allow(clippy::too_many_arguments)]
pub fn render_settings_tab(
    ui: &mut Ui,
    config: &mut AppConfig,
    autostart_mode: AutostartMode,
    hw: &FullHardwareSnapshot,
    update_state: &UpdateState,
    pending_import: Option<&PendingConfigImport>,
    services: &ServicesViewState,
    has_uninstaller: bool,
    diagnostic_text: &str,
    diag_expanded: &mut bool,
    actions: &mut Vec<SettingsUiAction>,
) -> bool {
    page_header(
        ui,
        tr("Settings", "Setări"),
        tr(
            "App updates, startup behavior, TOML backups, Lenovo services, and diagnostics",
            "Actualizări, pornire, backup TOML, servicii Lenovo și diagnostic",
        ),
    );

    let mut changed = false;
    let wide = ui.available_width() >= 680.0;

    // 1. App Updates
    render_updates_card(ui, hw.is_elevated, update_state, wide, actions);
    ui.add_space(10.0);

    // 2. Startup & Behavior
    if render_startup_card(
        ui,
        config,
        autostart_mode,
        hw,
        has_uninstaller,
        wide,
        actions,
    ) {
        changed = true;
    }
    if changed {
        actions.push(SettingsUiAction::SaveConfig);
    }
    ui.add_space(10.0);

    // 3. Backup & Profiles (TOML)
    render_backup_card(ui, config, pending_import, wide, actions);
    ui.add_space(10.0);

    // 4. Lenovo Services
    render_services_card(ui, hw.is_elevated, services, wide, actions);
    ui.add_space(10.0);

    // 5. Keyboard Shortcuts Legend
    render_shortcuts_card(ui);
    ui.add_space(10.0);

    // 6. Hardware & BIOS Diagnostics (collapsed by default)
    render_diagnostics_card(ui, hw, diagnostic_text, diag_expanded, actions);

    *diag_expanded
}

fn admin_required_tip() -> &'static str {
    tr(
        "Requires Administrator privileges — use Restart as Admin above.",
        "Necesită drepturi de Administrator — folosește butonul Repornește ca Admin de sus.",
    )
}

fn render_updates_card(
    ui: &mut Ui,
    is_elevated: bool,
    update_state: &UpdateState,
    wide: bool,
    actions: &mut Vec<SettingsUiAction>,
) {
    card_frame().show(ui, |ui| {
        let (badge_lbl, badge_col) = match update_state {
            UpdateState::Idle => (None, TEXT_MUTED),
            UpdateState::Checking => (Some(tr("Checking", "Se verifică")), ACCENT_QUIET),
            UpdateState::UpToDate => (Some(tr("Up to date", "La zi")), ACCENT_OK),
            UpdateState::Available(_) => {
                (Some(tr("Update available", "Actualizare nouă")), ACCENT_OK)
            }
            UpdateState::Downloading { .. } => {
                (Some(tr("Downloading", "Se descarcă")), ACCENT_QUIET)
            }
            UpdateState::Verifying(_) => (Some(tr("Verifying", "Se verifică")), ACCENT_QUIET),
            UpdateState::ReadyToInstall { .. } => {
                (Some(tr("Ready to install", "Gata de instalat")), ACCENT_OK)
            }
            UpdateState::Applying => (Some(tr("Applying", "Se aplică")), ACCENT_OK),
            UpdateState::Error { .. } => (Some(tr("Error", "Eroare")), ACCENT_WARN),
        };

        ui.horizontal_wrapped(|ui| {
            draw_icon(ui, IconKind::Download, 15.0, ACCENT_QUIET);
            ui.label(strong_text(
                tr("App Updates", "Actualizări Aplicație"),
                13.5,
                TEXT_PRIMARY,
            ));
            if let Some(lbl) = badge_lbl {
                status_badge(ui, lbl, badge_col);
            }
        });
        ui.add_space(6.0);

        let (summary, summary_col) = match update_state {
            UpdateState::Idle => (
                if is_ro() {
                    format!("Versiune curentă: v{CURRENT_VERSION}")
                } else {
                    format!("Current version: v{CURRENT_VERSION}")
                },
                TEXT_MUTED,
            ),
            UpdateState::Checking => (
                tr(
                    "Checking GitHub Releases for a newer version...",
                    "Se verifică GitHub Releases pentru o versiune mai nouă...",
                )
                .to_string(),
                TEXT_MUTED,
            ),
            UpdateState::UpToDate => (
                if is_ro() {
                    format!("Ai cea mai recentă versiune (v{CURRENT_VERSION}).")
                } else {
                    format!("You are running the latest version (v{CURRENT_VERSION}).")
                },
                TEXT_MUTED,
            ),
            UpdateState::Available(info) => (
                if is_ro() {
                    format!(
                        "Versiunea {} este disponibilă (ai v{CURRENT_VERSION}). Verificată automat cu SHA-256.",
                        info.tag_name
                    )
                } else {
                    format!(
                        "Version {} is available (current: v{CURRENT_VERSION}). Verified with SHA-256 before installing.",
                        info.tag_name
                    )
                },
                ACCENT_OK,
            ),
            UpdateState::Downloading {
                info,
                downloaded,
                total,
            } => {
                let detail = if let Some(tot) = total.filter(|&t| t > 0) {
                    let pct = ((*downloaded as f64 / tot as f64) * 100.0).clamp(0.0, 100.0);
                    format!("{} / {} ({pct:.0}%)", format_mb(*downloaded), format_mb(tot))
                } else {
                    format_mb(*downloaded)
                };
                (
                    if is_ro() {
                        format!("Se descarcă {} — {detail}", info.tag_name)
                    } else {
                        format!("Downloading {} — {detail}", info.tag_name)
                    },
                    TEXT_PRIMARY,
                )
            }
            UpdateState::Verifying(info) => (
                if is_ro() {
                    format!("Se verifică integritatea SHA-256 pentru {}...", info.tag_name)
                } else {
                    format!("Verifying SHA-256 checksum for {}...", info.tag_name)
                },
                ACCENT_QUIET,
            ),
            UpdateState::ReadyToInstall { info, .. } => (
                if is_ro() {
                    format!(
                        "{} a fost descărcată și verificată. Apasă Repornește & Actualizează când ești gata.",
                        info.tag_name
                    )
                } else {
                    format!(
                        "{} downloaded and verified. Click Restart & Update when you are ready.",
                        info.tag_name
                    )
                },
                ACCENT_OK,
            ),
            UpdateState::Applying => (
                tr(
                    "Applying update and restarting LenovoControl...",
                    "Se aplică actualizarea și se repornește LenovoControl...",
                )
                .to_string(),
                ACCENT_OK,
            ),
            UpdateState::Error { message, .. } => (message.clone(), ACCENT_WARN),
        };

        let render_buttons = |ui: &mut Ui, actions: &mut Vec<SettingsUiAction>| match update_state {
            UpdateState::Idle | UpdateState::UpToDate | UpdateState::Checking => {
                let checking = matches!(update_state, UpdateState::Checking);
                if icon_button(
                    ui,
                    IconKind::Refresh,
                    if checking {
                        tr("Checking...", "Se verifică...")
                    } else {
                        tr("Check for Updates", "Verifică actualizări")
                    },
                    Some(ACCENT_QUIET),
                    !checking,
                )
                .on_disabled_hover_text(tr(
                    "Already checking GitHub Releases for updates.",
                    "Se verifică deja GitHub Releases pentru actualizări.",
                ))
                .clicked()
                {
                    actions.push(SettingsUiAction::CheckForUpdates);
                }
            }
            UpdateState::Available(info) => {
                let dl_btn = icon_button(
                    ui,
                    IconKind::Download,
                    tr("Download & Verify", "Descarcă & Verifică"),
                    Some(ACCENT_OK),
                    is_elevated,
                )
                .on_disabled_hover_text(admin_required_tip());
                if is_elevated && dl_btn.clicked() {
                    actions.push(SettingsUiAction::StartUpdateDownload(info.clone()));
                }
                if icon_button(
                    ui,
                    IconKind::Info,
                    tr("Open Release Page", "Deschide pagina Release"),
                    None,
                    true,
                )
                .on_hover_text(&info.html_url)
                .clicked()
                {
                    actions.push(SettingsUiAction::OpenReleaseUrl(info.html_url.clone()));
                }
            }
            UpdateState::Downloading { .. } => {
                if icon_button(
                    ui,
                    IconKind::Close,
                    tr("Cancel", "Anulează"),
                    Some(ACCENT_WARN),
                    true,
                )
                .clicked()
                {
                    actions.push(SettingsUiAction::CancelUpdateDownload);
                }
            }
            UpdateState::Verifying(_) | UpdateState::Applying => {
                let _ = icon_button(
                    ui,
                    IconKind::Refresh,
                    if matches!(update_state, UpdateState::Applying) {
                        tr("Restarting...", "Se repornește...")
                    } else {
                        tr("Verifying...", "Se verifică...")
                    },
                    None,
                    false,
                )
                .on_disabled_hover_text(tr(
                    "Update operation in progress — please wait.",
                    "Operațiune de actualizare în curs — așteaptă.",
                ));
            }
            UpdateState::ReadyToInstall { info, .. } => {
                let apply_btn = icon_button(
                    ui,
                    IconKind::Bolt,
                    tr("Restart & Update", "Repornește & Actualizează"),
                    Some(ACCENT_OK),
                    is_elevated,
                )
                .on_disabled_hover_text(admin_required_tip());
                if is_elevated && apply_btn.clicked() {
                    actions.push(SettingsUiAction::ApplyUpdate);
                }
                if icon_button(
                    ui,
                    IconKind::Info,
                    tr("Release Notes", "Note versiune"),
                    None,
                    true,
                )
                .on_hover_text(&info.html_url)
                .clicked()
                {
                    actions.push(SettingsUiAction::OpenReleaseUrl(info.html_url.clone()));
                }
            }
            UpdateState::Error { fallback_url, .. } => {
                if icon_button(
                    ui,
                    IconKind::Refresh,
                    tr("Retry Check", "Reîncearcă"),
                    Some(ACCENT_QUIET),
                    true,
                )
                .clicked()
                {
                    actions.push(SettingsUiAction::CheckForUpdates);
                }
                if let Some(url) = fallback_url {
                    if icon_button(
                        ui,
                        IconKind::Info,
                        tr("Open Release Page", "Deschide pagina Release"),
                        None,
                        true,
                    )
                    .on_hover_text(url)
                    .clicked()
                    {
                        actions.push(SettingsUiAction::OpenReleaseUrl(url.clone()));
                    }
                }
            }
        };

        if wide {
            let right_w = match update_state {
                UpdateState::Available(_)
                | UpdateState::ReadyToInstall { .. }
                | UpdateState::Error {
                    fallback_url: Some(_),
                    ..
                } => 330.0_f32,
                _ => 185.0_f32,
            };
            let label_w = (ui.available_width() - right_w - 14.0).max(160.0);
            ui.horizontal(|ui| {
                ui.allocate_ui_with_layout(
                    Vec2::new(label_w, 0.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_max_width(label_w);
                        ui.add(
                            egui::Label::new(
                                RichText::new(&summary).size(12.0).color(summary_col),
                            )
                            .wrap(),
                        );
                    },
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    render_buttons(ui, actions);
                });
            });
        } else {
            ui.add(egui::Label::new(RichText::new(&summary).size(12.0).color(summary_col)).wrap());
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                render_buttons(ui, actions);
            });
        }

        // Smooth animated progress bar during download / verification / ready
        match update_state {
            UpdateState::Downloading {
                downloaded, total, ..
            } => {
                ui.add_space(8.0);
                let frac = match total.filter(|&t| t > 0) {
                    Some(tot) => (*downloaded as f32 / tot as f32).clamp(0.02, 1.0),
                    None => 0.35,
                };
                meter_bar(ui, frac, ACCENT_QUIET);
            }
            UpdateState::Verifying(_) => {
                ui.add_space(8.0);
                meter_bar(ui, 0.96, ACCENT_QUIET);
            }
            UpdateState::ReadyToInstall { .. } | UpdateState::Applying => {
                ui.add_space(8.0);
                meter_bar(ui, 1.0, ACCENT_OK);
            }
            _ => {}
        }
    });
}

fn render_startup_card(
    ui: &mut Ui,
    config: &mut AppConfig,
    autostart_mode: AutostartMode,
    hw: &FullHardwareSnapshot,
    has_uninstaller: bool,
    wide: bool,
    actions: &mut Vec<SettingsUiAction>,
) -> bool {
    let mut changed = false;
    card_frame().show(ui, |ui| {
        section_heading(
            ui,
            tr("Startup & Behavior", "Pornire & Comportament"),
        );
        ui.add_space(6.0);

        // Language selector
        let lang_right_w = 180.0_f32;
        let lang_label_w = (ui.available_width() - lang_right_w - 16.0).max(160.0);
        ui.horizontal(|ui| {
            ui.allocate_ui_with_layout(
                Vec2::new(lang_label_w, 0.0),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_max_width(lang_label_w);
                    ui.spacing_mut().item_spacing.y = 1.0;
                    ui.label(
                        RichText::new(tr("Language", "Limbă"))
                            .size(12.5)
                            .color(TEXT_PRIMARY),
                    );
                    ui.label(
                        RichText::new(tr(
                            "Interface language (applied immediately)",
                            "Limba interfeței (se aplică imediat)",
                        ))
                        .size(11.0)
                        .color(TEXT_MUTED),
                    );
                },
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                well_frame().show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 3.0;
                        for lang in Language::ALL {
                            let selected = config.ui.language == lang;
                            if segmented_button(ui, lang.label(), selected, ACCENT_QUIET).clicked()
                                && !selected
                            {
                                config.ui.language = lang;
                                changed = true;
                                actions.push(SettingsUiAction::SetLanguage(lang));
                            }
                        }
                    });
                });
            });
        });

        ui.add_space(8.0);
        ui.separator();
        ui.add_space(6.0);

        // Unified Startup Mode (stacked cleanly beneath description so it never collides at 860px)
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.label(
                RichText::new(tr(
                    "Start automatically with Windows",
                    "Pornire automată cu Windows",
                ))
                .size(12.5)
                .color(TEXT_PRIMARY),
            );
            ui.label(
                RichText::new(tr(
                    "Elevated Task Scheduler (no UAC prompt) — choose Disabled, Normal Window, or Minimized to Tray",
                    "Task Scheduler elevat (fără UAC pop-up) — poți alege Dezactivat, Fereastră Normală sau Minimizat în Tray",
                ))
                .size(11.0)
                .color(TEXT_MUTED),
            );
            ui.add_space(4.0);
            ui.add_enabled_ui(hw.is_elevated, |ui| {
                well_frame().show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 3.0;
                        for mode in [
                            AutostartMode::Disabled,
                            AutostartMode::Normal,
                            AutostartMode::Minimized,
                        ] {
                            let selected = autostart_mode == mode;
                            let accent = if mode == AutostartMode::Disabled {
                                ACCENT_WARN
                            } else {
                                ACCENT_QUIET
                            };
                            let resp = segmented_button(ui, mode.label(), selected, accent)
                                .on_disabled_hover_text(admin_required_tip());
                            if hw.is_elevated && resp.clicked() && !selected {
                                config.ui.start_minimized = mode == AutostartMode::Minimized;
                                changed = true;
                                actions.push(SettingsUiAction::SetAutostartMode(mode));
                            }
                        }
                    });
                });
            });
            if !hw.is_elevated {
                ui.add_space(3.0);
                ui.label(
                    RichText::new(tr(
                        "Requires Administrator privileges to modify Task Scheduler.",
                        "Necesită drepturi de Administrator pentru a modifica Task Scheduler.",
                    ))
                    .size(11.0)
                    .color(TEXT_MUTED),
                );
            }
        });

        ui.add_space(8.0);
        ui.separator();
        ui.add_space(6.0);

        // Startup Power Mode
        let combo_w = 195.0_f32;
        let render_pm_combo = |ui: &mut Ui, config: &mut AppConfig, changed: &mut bool| {
            ui.add_enabled_ui(hw.gamezone_caps.smart_fan_supported, |ui| {
                let disabled_bios_lbl = tr("Disabled (keep BIOS)", "Dezactivat (păstrează BIOS)");
                let startup_pm_lbl = if !hw.gamezone_caps.smart_fan_supported {
                    tr("Unavailable", "Indisponibil")
                } else {
                    config
                        .ui
                        .startup_power_mode
                        .map(PowerMode::label)
                        .unwrap_or(disabled_bios_lbl)
                };
                egui::ComboBox::from_id_salt("startup_power_mode_combo")
                    .width(combo_w)
                    .selected_text(startup_pm_lbl)
                    .show_ui(ui, |ui| {
                        if ui
                            .selectable_value(
                                &mut config.ui.startup_power_mode,
                                None,
                                disabled_bios_lbl,
                            )
                            .changed()
                        {
                            *changed = true;
                        }
                        for mode in [
                            PowerMode::Quiet,
                            PowerMode::Balanced,
                            PowerMode::Performance,
                            PowerMode::Custom,
                        ] {
                            if ui
                                .selectable_value(
                                    &mut config.ui.startup_power_mode,
                                    Some(mode),
                                    mode.label(),
                                )
                                .changed()
                            {
                                *changed = true;
                            }
                        }
                    })
                    .response
                    .on_disabled_hover_text(tr(
                        "Power Mode control is not reported as supported by BIOS.",
                        "Controlul modului de putere nu este raportat ca suportat de BIOS.",
                    ));
            });
        };

        if wide {
            let label_w = (ui.available_width() - combo_w - 32.0).max(160.0);
            ui.horizontal(|ui| {
                ui.allocate_ui_with_layout(
                    Vec2::new(label_w, 0.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_max_width(label_w);
                        ui.spacing_mut().item_spacing.y = 1.0;
                        ui.label(
                            RichText::new(tr(
                                "Power Mode on app startup",
                                "Mod de Putere la pornirea aplicației",
                            ))
                            .size(12.5)
                            .color(TEXT_PRIMARY),
                        );
                        ui.label(
                            RichText::new(tr(
                                "Automatically apply a power profile on startup, or leave Disabled to keep the current BIOS mode",
                                "Aplică automat un profil de putere la pornire, sau lasă Dezactivat pentru a păstra modul BIOS curent",
                            ))
                            .size(11.0)
                            .color(TEXT_MUTED),
                        );
                    },
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    render_pm_combo(ui, config, &mut changed);
                });
            });
        } else {
            ui.label(
                RichText::new(tr(
                    "Power Mode on app startup",
                    "Mod de Putere la pornirea aplicației",
                ))
                .size(12.5)
                .color(TEXT_PRIMARY),
            );
            ui.label(
                RichText::new(tr(
                    "Automatically apply a power profile on startup, or leave Disabled to keep the current BIOS mode",
                    "Aplică automat un profil de putere la pornire, sau lasă Dezactivat pentru a păstra modul BIOS curent",
                ))
                .size(11.0)
                .color(TEXT_MUTED),
            );
            ui.add_space(4.0);
            render_pm_combo(ui, config, &mut changed);
        }

        if config.ui.startup_power_mode.is_some()
            && config.automation.enabled
            && config.automation.run_on_startup
        {
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                draw_icon(ui, IconKind::Warning, 13.0, ACCENT_WARN);
                ui.label(
                    RichText::new(tr(
                        "Note: the fixed startup power mode takes priority over the AC / Battery rule when the app opens.",
                        "Notă: modul de putere fix la pornire are prioritate față de regula AC / Baterie la deschiderea aplicației.",
                    ))
                    .size(11.0)
                    .color(ACCENT_WARN),
                );
            });
        }

        ui.add_space(6.0);
        ui.separator();
        ui.add_space(4.0);

        if setting_toggle_row(
            ui,
            tr(
                "Minimize to System Tray on close (X)",
                "Minimizează în System Tray la închiderea ferestrei (X)",
            ),
            tr(
                "Keeps telemetry, Fn+Q, and AC/DC rules active in the background",
                "Păstrează telemetria, Fn+Q și regulile AC/DC active în fundal",
            ),
            config.ui.close_to_tray,
            true,
            None,
        ) {
            config.ui.close_to_tray = !config.ui.close_to_tray;
            changed = true;
        }

        if has_uninstaller {
            ui.add_space(6.0);
            ui.separator();
            ui.add_space(6.0);

            let confirm_id = ui.id().with("settings_uninstall_confirm");
            let mut pending = get_pending_confirm::<bool>(ui, confirm_id).unwrap_or(false);
            if !hw.is_elevated {
                pending = false;
            }
            if pending && take_escape_cancel(ui) {
                pending = false;
            }

            let uninstall_title = tr("Uninstall LenovoControl", "Dezinstalează LenovoControl");
            let uninstall_sub = tr(
                "Launches the uninstaller (removes autostart and asks before deleting saved settings)",
                "Pornește dezinstalatorul (elimină pornirea automată și întreabă înainte de a șterge setările)",
            );
            let render_uninstall_btns =
                |ui: &mut Ui, pending: &mut bool, actions: &mut Vec<SettingsUiAction>| {
                    if *pending {
                        let resp = icon_button(
                            ui,
                            IconKind::Warning,
                            tr("Confirm Uninstall?", "Confirmi dezinstalarea?"),
                            Some(ACCENT_PERFORMANCE),
                            hw.is_elevated,
                        )
                        .on_disabled_hover_text(admin_required_tip());
                        if hw.is_elevated && resp.clicked() {
                            *pending = false;
                            actions.push(SettingsUiAction::UninstallApp);
                        }
                        if icon_button(ui, IconKind::Close, tr("Cancel", "Anulează"), None, true)
                            .clicked()
                        {
                            *pending = false;
                        }
                    } else {
                        let resp = icon_button(
                            ui,
                            IconKind::Close,
                            tr("Uninstall", "Dezinstalează"),
                            Some(ACCENT_PERFORMANCE),
                            hw.is_elevated,
                        )
                        .on_disabled_hover_text(admin_required_tip());
                        if hw.is_elevated && resp.clicked() {
                            *pending = true;
                        }
                    }
                };

            if wide {
                let right_w = if pending { 310.0_f32 } else { 185.0_f32 };
                let label_w = (ui.available_width() - right_w - 16.0).max(160.0);
                ui.horizontal(|ui| {
                    ui.allocate_ui_with_layout(
                        Vec2::new(label_w, 0.0),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.set_max_width(label_w);
                            ui.spacing_mut().item_spacing.y = 1.0;
                            ui.label(
                                RichText::new(uninstall_title)
                                    .size(12.5)
                                    .color(TEXT_PRIMARY),
                            );
                            ui.label(RichText::new(uninstall_sub).size(11.0).color(TEXT_MUTED));
                        },
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.horizontal_wrapped(|ui| {
                            render_uninstall_btns(ui, &mut pending, actions);
                        });
                    });
                });
            } else {
                ui.label(
                    RichText::new(uninstall_title)
                        .size(12.5)
                        .color(TEXT_PRIMARY),
                );
                ui.label(RichText::new(uninstall_sub).size(11.0).color(TEXT_MUTED));
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    render_uninstall_btns(ui, &mut pending, actions);
                });
            }

            set_pending_confirm(ui, confirm_id, pending.then_some(true));
        }
    });
    changed
}

fn render_backup_card(
    ui: &mut Ui,
    config: &AppConfig,
    pending_import: Option<&PendingConfigImport>,
    wide: bool,
    actions: &mut Vec<SettingsUiAction>,
) {
    card_frame().show(ui, |ui| {
        ui.horizontal(|ui| {
            draw_icon(ui, IconKind::Save, 15.0, ACCENT_QUIET);
            ui.label(strong_text(
                tr("Backup & Profiles (TOML)", "Backup & Profiluri (TOML)"),
                13.5,
                TEXT_PRIMARY,
            ));
        });
        ui.add_space(6.0);

        // Full configuration row
        let full_title = tr("Full Configuration", "Configurație Completă");
        let full_sub = tr(
            "All UI settings, automation rules, and custom profiles. Importing replaces your current config (does not change Windows autostart).",
            "Toate setările UI, regulile de automatizare și profilurile custom. Importul înlocuiește configurația curentă (nu modifică autostart-ul Windows).",
        );
        let render_full_btns = |ui: &mut Ui, actions: &mut Vec<SettingsUiAction>| {
            if icon_button(ui, IconKind::Upload, tr("Import", "Importă"), None, true).clicked() {
                actions.push(SettingsUiAction::PickImportFullConfig);
            }
            if icon_button(
                ui,
                IconKind::Download,
                tr("Export", "Exportă"),
                Some(ACCENT_QUIET),
                true,
            )
            .clicked()
            {
                actions.push(SettingsUiAction::ExportFullConfig);
            }
        };
        if wide {
            let label_w = (ui.available_width() - 220.0).max(160.0);
            ui.horizontal(|ui| {
                ui.allocate_ui_with_layout(
                    Vec2::new(label_w, 0.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_max_width(label_w);
                        ui.spacing_mut().item_spacing.y = 1.0;
                        ui.label(RichText::new(full_title).size(12.5).color(TEXT_PRIMARY));
                        ui.label(RichText::new(full_sub).size(11.0).color(TEXT_MUTED));
                    },
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    render_full_btns(ui, actions);
                });
            });
        } else {
            ui.label(RichText::new(full_title).size(12.5).color(TEXT_PRIMARY));
            ui.label(RichText::new(full_sub).size(11.0).color(TEXT_MUTED));
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| render_full_btns(ui, actions));
        }

        if let Some(pending) = pending_import {
            if take_escape_cancel(ui) {
                actions.push(SettingsUiAction::CancelImportFullConfig);
            }
            ui.add_space(6.0);
            let n = pending.config.custom_presets.len();
            let prof_word = tr_plural(n, "profile", "profiles", "profil", "profiluri");
            let prompt = if is_ro() {
                let legacy_note = if pending.from_legacy { " (format vechi)" } else { "" };
                format!(
                    "Înlocuiești configurația curentă cu „{}” ({n} {prof_word}{legacy_note})?",
                    pending.filename
                )
            } else {
                let legacy_note = if pending.from_legacy { " (legacy config)" } else { "" };
                format!(
                    "Replace current config with \"{}\" ({n} {prof_word}{legacy_note})?",
                    pending.filename
                )
            };
            Frame::new()
                .fill(Color32::from_rgba_unmultiplied(
                    ACCENT_WARN.r(),
                    ACCENT_WARN.g(),
                    ACCENT_WARN.b(),
                    22,
                ))
                .stroke(Stroke::new(
                    1.0_f32,
                    Color32::from_rgba_unmultiplied(
                        ACCENT_WARN.r(),
                        ACCENT_WARN.g(),
                        ACCENT_WARN.b(),
                        140,
                    ),
                ))
                .corner_radius(CornerRadius::same(7))
                .inner_margin(Margin::symmetric(10, 7))
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        draw_icon(ui, IconKind::Warning, 14.0, ACCENT_WARN);
                        ui.label(RichText::new(prompt).size(12.0).color(TEXT_PRIMARY));
                        if icon_button(
                            ui,
                            IconKind::Check,
                            tr("Confirm Replace", "Confirmă înlocuirea"),
                            Some(ACCENT_WARN),
                            true,
                        )
                        .clicked()
                        {
                            actions.push(SettingsUiAction::ConfirmImportFullConfig);
                        }
                        if icon_button(
                            ui,
                            IconKind::Close,
                            tr("Cancel", "Anulează"),
                            None,
                            true,
                        )
                        .clicked()
                        {
                            actions.push(SettingsUiAction::CancelImportFullConfig);
                        }
                    });
                });
        }

        ui.add_space(8.0);
        ui.separator();
        ui.add_space(6.0);

        // Custom Profiles row
        let has_presets = !config.custom_presets.is_empty();
        let prof_title = if is_ro() {
            format!("Profiluri Custom ({})", config.custom_presets.len())
        } else {
            format!("Custom Profiles ({})", config.custom_presets.len())
        };
        let prof_sub = tr(
            "Share or back up fan curves and power limits. Importing merges into your existing profiles.",
            "Distribuie sau salvează curbele de ventilatoare și limitele de putere. Importul se îmbină cu profilurile existente.",
        );
        let render_prof_btns = |ui: &mut Ui, actions: &mut Vec<SettingsUiAction>| {
            if icon_button(ui, IconKind::Upload, tr("Import", "Importă"), None, true).clicked() {
                actions.push(SettingsUiAction::ImportProfiles);
            }
            if icon_button(
                ui,
                IconKind::Download,
                tr("Export All", "Exportă tot"),
                Some(ACCENT_QUIET),
                has_presets,
            )
            .on_disabled_hover_text(tr(
                "No custom profiles saved yet.",
                "Nu există încă profiluri custom salvate.",
            ))
            .clicked()
            {
                actions.push(SettingsUiAction::ExportAllProfiles);
            }
        };
        if wide {
            let label_w = (ui.available_width() - 240.0).max(160.0);
            ui.horizontal(|ui| {
                ui.allocate_ui_with_layout(
                    Vec2::new(label_w, 0.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_max_width(label_w);
                        ui.spacing_mut().item_spacing.y = 1.0;
                        ui.label(RichText::new(&prof_title).size(12.5).color(TEXT_PRIMARY));
                        ui.label(RichText::new(prof_sub).size(11.0).color(TEXT_MUTED));
                    },
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    render_prof_btns(ui, actions);
                });
            });
        } else {
            ui.label(RichText::new(&prof_title).size(12.5).color(TEXT_PRIMARY));
            ui.label(RichText::new(prof_sub).size(11.0).color(TEXT_MUTED));
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| render_prof_btns(ui, actions));
        }
    });
}

fn render_services_card(
    ui: &mut Ui,
    is_elevated: bool,
    services: &ServicesViewState,
    wide: bool,
    actions: &mut Vec<SettingsUiAction>,
) {
    card_frame().show(ui, |ui| {
        ui.horizontal(|ui| {
            draw_icon(ui, IconKind::Sliders, 15.0, ACCENT_QUIET);
            ui.label(strong_text(
                tr("Lenovo Services", "Servicii Lenovo"),
                13.5,
                TEXT_PRIMARY,
            ));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if icon_button(
                    ui,
                    IconKind::Refresh,
                    if services.loading {
                        tr("Checking...", "Se verifică...")
                    } else {
                        tr("Refresh", "Reîmprospătează")
                    },
                    None,
                    !services.loading,
                )
                .on_disabled_hover_text(tr(
                    "Already querying Lenovo services.",
                    "Se verifică deja serviciile Lenovo.",
                ))
                .clicked()
                {
                    actions.push(SettingsUiAction::RefreshServices);
                }
            });
        });
        ui.add_space(2.0);
        ui.label(
            RichText::new(tr(
                "Disabling a service does not uninstall it and never touches the Lenovo Power driver (EnergyDrv).",
                "Dezactivarea unui serviciu nu îl dezinstalează și nu atinge niciodată driverul Lenovo Power (EnergyDrv).",
            ))
            .size(11.0)
            .color(TEXT_MUTED),
        );

        if let Some(ref err) = services.error {
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                draw_icon(ui, IconKind::Warning, 13.0, ACCENT_WARN);
                ui.label(RichText::new(err).size(11.5).color(ACCENT_WARN));
            });
        }

        if services.loading && !services.loaded {
            ui.add_space(8.0);
            ui.label(
                RichText::new(tr(
                    "Checking installed Lenovo services...",
                    "Se verifică serviciile Lenovo instalate...",
                ))
                .size(11.5)
                .color(TEXT_MUTED),
            );
            return;
        }

        if services.items.is_empty() {
            return;
        }

        let (not_installed_items, primary_items): (Vec<&ServiceStatus>, Vec<&ServiceStatus>) =
            services
                .items
                .iter()
                .partition(|s| s.state == ServiceState::NotInstalled);

        let render_service_row = |ui: &mut Ui, item: &ServiceStatus, actions: &mut Vec<SettingsUiAction>| {
            let is_busy = services.busy.contains(&item.id);
            let badge_col = match item.state {
                ServiceState::Running => ACCENT_OK,
                ServiceState::Stopped => ACCENT_QUIET,
                ServiceState::Disabled => ACCENT_WARN,
                ServiceState::NotInstalled | ServiceState::Unavailable => TEXT_MUTED,
            };

            let render_controls = |ui: &mut Ui, actions: &mut Vec<SettingsUiAction>| {
                if is_busy {
                    let _ = icon_button(
                        ui,
                        IconKind::Refresh,
                        tr("Working...", "Se aplică..."),
                        None,
                        false,
                    )
                    .on_disabled_hover_text(tr(
                        "Service state change in progress.",
                        "Schimbarea stării serviciului este în curs.",
                    ));
                } else {
                    match item.state {
                        ServiceState::Running => {
                            let resp = icon_button(
                                ui,
                                IconKind::Close,
                                tr("Disable & Stop", "Dezactivează & Oprește"),
                                Some(ACCENT_WARN),
                                is_elevated,
                            )
                            .on_disabled_hover_text(admin_required_tip());
                            if is_elevated && resp.clicked() {
                                actions.push(SettingsUiAction::DisableService(item.id));
                            }
                        }
                        ServiceState::Stopped => {
                            let resp = icon_button(
                                ui,
                                IconKind::Lock,
                                tr("Disable", "Dezactivează"),
                                Some(ACCENT_WARN),
                                is_elevated,
                            )
                            .on_disabled_hover_text(admin_required_tip());
                            if is_elevated && resp.clicked() {
                                actions.push(SettingsUiAction::DisableService(item.id));
                            }
                        }
                        ServiceState::Disabled => {
                            let resp = icon_button(
                                ui,
                                IconKind::Check,
                                tr("Enable", "Activează"),
                                Some(ACCENT_OK),
                                is_elevated,
                            )
                            .on_disabled_hover_text(admin_required_tip());
                            if is_elevated && resp.clicked() {
                                actions.push(SettingsUiAction::EnableService(item.id));
                            }
                        }
                        ServiceState::NotInstalled | ServiceState::Unavailable => {}
                    }
                }
                let badge_resp = ui
                    .horizontal(|ui| {
                        status_badge(ui, item.state.label(), badge_col);
                    })
                    .response;
                if let Some(ref detail) = item.detail {
                    badge_resp.on_hover_text(detail);
                }
            };

            if wide {
                let label_w = (ui.available_width() - 310.0).max(160.0);
                ui.horizontal(|ui| {
                    ui.allocate_ui_with_layout(
                        Vec2::new(label_w, 0.0),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.set_max_width(label_w);
                            ui.spacing_mut().item_spacing.y = 1.0;
                            ui.label(
                                RichText::new(item.id.display_name())
                                    .size(12.5)
                                    .color(TEXT_PRIMARY),
                            );
                            ui.label(
                                RichText::new(item.id.hint()).size(11.0).color(TEXT_MUTED),
                            );
                            if item.state == ServiceState::Unavailable {
                                if let Some(ref detail) = item.detail {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(detail).size(10.5).color(TEXT_MUTED),
                                        )
                                        .wrap(),
                                    );
                                }
                            }
                        },
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        render_controls(ui, actions);
                    });
                });
            } else {
                ui.label(
                    RichText::new(item.id.display_name())
                        .size(12.5)
                        .color(TEXT_PRIMARY),
                );
                ui.label(RichText::new(item.id.hint()).size(11.0).color(TEXT_MUTED));
                if item.state == ServiceState::Unavailable {
                    if let Some(ref detail) = item.detail {
                        ui.add(
                            egui::Label::new(RichText::new(detail).size(10.5).color(TEXT_MUTED))
                                .wrap(),
                        );
                    }
                }
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    let badge_resp = ui
                        .horizontal(|ui| {
                            status_badge(ui, item.state.label(), badge_col);
                        })
                        .response;
                    if let Some(ref detail) = item.detail {
                        badge_resp.on_hover_text(detail);
                    }
                    if is_busy {
                        let _ = icon_button(
                            ui,
                            IconKind::Refresh,
                            tr("Working...", "Se aplică..."),
                            None,
                            false,
                        )
                        .on_disabled_hover_text(tr(
                            "Service state change in progress.",
                            "Schimbarea stării serviciului este în curs.",
                        ));
                    } else {
                        match item.state {
                            ServiceState::Running => {
                                let resp = icon_button(
                                    ui,
                                    IconKind::Close,
                                    tr("Disable & Stop", "Dezactivează & Oprește"),
                                    Some(ACCENT_WARN),
                                    is_elevated,
                                )
                                .on_disabled_hover_text(admin_required_tip());
                                if is_elevated && resp.clicked() {
                                    actions.push(SettingsUiAction::DisableService(item.id));
                                }
                            }
                            ServiceState::Stopped => {
                                let resp = icon_button(
                                    ui,
                                    IconKind::Lock,
                                    tr("Disable", "Dezactivează"),
                                    Some(ACCENT_WARN),
                                    is_elevated,
                                )
                                .on_disabled_hover_text(admin_required_tip());
                                if is_elevated && resp.clicked() {
                                    actions.push(SettingsUiAction::DisableService(item.id));
                                }
                            }
                            ServiceState::Disabled => {
                                let resp = icon_button(
                                    ui,
                                    IconKind::Check,
                                    tr("Enable", "Activează"),
                                    Some(ACCENT_OK),
                                    is_elevated,
                                )
                                .on_disabled_hover_text(admin_required_tip());
                                if is_elevated && resp.clicked() {
                                    actions.push(SettingsUiAction::EnableService(item.id));
                                }
                            }
                            ServiceState::NotInstalled | ServiceState::Unavailable => {}
                        }
                    }
                });
            }
        };

        ui.add_space(8.0);
        for (idx, item) in primary_items.iter().enumerate() {
            if idx > 0 {
                ui.add_space(5.0);
                ui.separator();
                ui.add_space(5.0);
            }
            render_service_row(ui, item, actions);
        }

        if !not_installed_items.is_empty() {
            if !primary_items.is_empty() {
                ui.add_space(6.0);
                ui.separator();
                ui.add_space(5.0);
            }
            let expand_id = ui.id().with("settings_not_installed_services_expanded");
            let mut expanded: bool = ui.data(|d| d.get_temp(expand_id)).unwrap_or(false);
            let n = not_installed_items.len();
            let unit = tr_plural(
                n,
                "OEM service not installed",
                "OEM services not installed",
                "serviciu OEM neinstalat",
                "servicii OEM neinstalate",
            );
            let summary_lbl = format!("{n} {unit}");
            let header_row = ui.horizontal(|ui| {
                paint_rotating_chevron(
                    ui,
                    ui.id().with("settings_not_installed_chevron"),
                    expanded,
                    TEXT_MUTED,
                );
                ui.label(RichText::new(&summary_lbl).size(11.5).color(TEXT_MUTED));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        RichText::new(if expanded {
                            tr("Hide", "Ascunde")
                        } else {
                            tr("Show", "Arată")
                        })
                        .size(11.0)
                        .color(TEXT_MUTED),
                    );
                });
            });
            let click = ui
                .interact(header_row.response.rect, expand_id.with("btn"), Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand);
            click.widget_info(|| {
                egui::WidgetInfo::selected(
                    egui::WidgetType::CollapsingHeader,
                    true,
                    expanded,
                    summary_lbl.clone(),
                )
            });
            if click.has_focus() {
                ui.painter().rect_stroke(
                    header_row.response.rect.expand(2.0),
                    CornerRadius::same(5),
                    Stroke::new(1.5_f32, ACCENT_QUIET),
                    egui::StrokeKind::Outside,
                );
            }
            if click.clicked() {
                expanded = !expanded;
            }
            ui.data_mut(|d| d.insert_temp(expand_id, expanded));

            if expanded {
                ui.add_space(6.0);
                for (idx, item) in not_installed_items.iter().enumerate() {
                    if idx > 0 {
                        ui.add_space(4.0);
                    }
                    render_service_row(ui, item, actions);
                }
            }
        }
    });
}

fn render_shortcuts_card(ui: &mut Ui) {
    card_frame().show(ui, |ui| {
        ui.horizontal(|ui| {
            draw_icon(ui, IconKind::Keyboard, 15.0, ACCENT_QUIET);
            ui.label(strong_text(
                tr("Keyboard Shortcuts", "Scurtături Tastatură"),
                13.5,
                TEXT_PRIMARY,
            ));
        });
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(14.0, 6.0);
            for (key, desc) in [
                ("Ctrl+1..6", tr("Switch tabs", "Schimbă taburile")),
                ("F5", tr("Refresh hardware", "Reîmprospătează")),
                (
                    "Esc",
                    tr("Close modal / cancel confirm", "Închide modal / anulează"),
                ),
                ("Fn+Q", tr("Cycle Power Mode", "Schimbă Power Mode")),
                (
                    tr("Arrows", "Săgeți"),
                    tr("Edit focused fan curve", "Editează curba focusată"),
                ),
            ] {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    Frame::new()
                        .fill(BG_WELL)
                        .stroke(Stroke::new(1.0_f32, BORDER_STRONG))
                        .corner_radius(CornerRadius::same(4))
                        .inner_margin(Margin::symmetric(6, 2))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new(key)
                                    .monospace()
                                    .size(11.0)
                                    .color(TEXT_PRIMARY),
                            );
                        });
                    ui.label(RichText::new(desc).size(11.5).color(TEXT_MUTED));
                });
            }
        });
    });
}

fn paint_rotating_chevron(ui: &mut Ui, id: egui::Id, expanded: bool, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let t = animate_eased(
        ui.ctx(),
        id,
        if expanded { 1.0 } else { 0.0 },
        DUR_NORMAL,
        ease_out_cubic,
    );
    let angle = t * FRAC_PI_2;
    let (sin_a, cos_a) = angle.sin_cos();
    let c = rect.center();
    let r = rect.width() * 0.36;
    let rot = |dx: f32, dy: f32| Pos2::new(c.x + dx * cos_a - dy * sin_a, c.y + dx * sin_a + dy * cos_a);
    let pts = vec![rot(-r * 0.35, -r * 0.8), rot(r * 0.45, 0.0), rot(-r * 0.35, r * 0.8)];
    ui.painter().add(egui::Shape::line(pts, Stroke::new(1.5_f32, color)));
}

fn render_diagnostics_card(
    ui: &mut Ui,
    hw: &FullHardwareSnapshot,
    diagnostic_text: &str,
    diag_expanded: &mut bool,
    actions: &mut Vec<SettingsUiAction>,
) {
    card_frame().show(ui, |ui| {
        let diag_wide = ui.available_width() >= 660.0;
        let n_limits = hw.power_limits.len();
        let limit_word = tr_plural(
            n_limits,
            "BIOS limit",
            "BIOS limits",
            "limită BIOS",
            "limite BIOS",
        );
        let limits_badge = format!("{n_limits} {limit_word}");

        let header_row = ui.horizontal(|ui| {
            let toggle_resp = ui
                .horizontal(|ui| {
                    paint_rotating_chevron(
                        ui,
                        ui.id().with("settings_diag_chevron"),
                        *diag_expanded,
                        TEXT_MUTED,
                    );
                    draw_icon(ui, IconKind::Hardware, 15.0, ACCENT_QUIET);
                    ui.label(strong_text(
                        tr("Hardware & BIOS Diagnostics", "Diagnostic Hardware & BIOS"),
                        13.5,
                        TEXT_PRIMARY,
                    ));
                })
                .response;
            if *diag_expanded {
                let click = ui
                    .interact(
                        toggle_resp.rect,
                        ui.id().with("settings_diag_toggle"),
                        Sense::click(),
                    )
                    .on_hover_cursor(CursorIcon::PointingHand);
                click.widget_info(|| {
                    egui::WidgetInfo::selected(
                        egui::WidgetType::CollapsingHeader,
                        true,
                        true,
                        tr("Hardware & BIOS Diagnostics", "Diagnostic Hardware & BIOS"),
                    )
                });
                if click.has_focus() {
                    ui.painter().rect_stroke(
                        toggle_resp.rect.expand(2.0),
                        CornerRadius::same(5),
                        Stroke::new(1.5_f32, ACCENT_QUIET),
                        egui::StrokeKind::Outside,
                    );
                }
                if click.clicked() {
                    *diag_expanded = false;
                }
            }

            if diag_wide && *diag_expanded {
                if hw.is_elevated {
                    status_badge(ui, "Administrator", ACCENT_OK);
                } else {
                    status_badge(ui, tr("Not Admin", "Fără Admin"), ACCENT_WARN);
                }
                status_badge(ui, &limits_badge, ACCENT_QUIET);
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if *diag_expanded {
                    if icon_button(
                        ui,
                        IconKind::Refresh,
                        tr("Reload", "Reîncarcă"),
                        None,
                        true,
                    )
                    .clicked()
                    {
                        actions.push(SettingsUiAction::RefreshDiagnostic);
                    }
                    if icon_button(
                        ui,
                        IconKind::Copy,
                        tr("Copy Report", "Copiază Raport"),
                        None,
                        true,
                    )
                    .clicked()
                    {
                        ui.ctx().copy_text(diagnostic_text.to_string());
                        actions.push(SettingsUiAction::NotifyCopied);
                    }
                } else {
                    ui.label(
                        RichText::new(tr("Click to expand", "Click pentru a extinde"))
                            .size(11.0)
                            .color(TEXT_MUTED),
                    );
                }
            });
        });
        if !*diag_expanded {
            let full_click = ui
                .interact(
                    header_row.response.rect,
                    ui.id().with("settings_diag_toggle_full"),
                    Sense::click(),
                )
                .on_hover_cursor(CursorIcon::PointingHand);
            full_click.widget_info(|| {
                egui::WidgetInfo::selected(
                    egui::WidgetType::CollapsingHeader,
                    true,
                    false,
                    tr("Hardware & BIOS Diagnostics", "Diagnostic Hardware & BIOS"),
                )
            });
            if full_click.has_focus() {
                ui.painter().rect_stroke(
                    header_row.response.rect.expand(2.0),
                    CornerRadius::same(5),
                    Stroke::new(1.5_f32, ACCENT_QUIET),
                    egui::StrokeKind::Outside,
                );
            }
            if full_click.clicked() {
                *diag_expanded = true;
            }
        }

        if !*diag_expanded {
            return;
        }

        if !diag_wide {
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                if hw.is_elevated {
                    status_badge(ui, "Administrator", ACCENT_OK);
                } else {
                    status_badge(ui, tr("Not Admin", "Fără Admin"), ACCENT_WARN);
                }
                status_badge(ui, &limits_badge, ACCENT_QUIET);
            });
        }

        ui.add_space(8.0);
        Frame::new()
            .fill(BG_WELL)
            .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
            .corner_radius(CornerRadius::same(7))
            .inner_margin(Margin::same(8))
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("diag_scroll")
                    .max_height(210.0)
                    .show(ui, |ui| {
                        let mut text = diagnostic_text.to_string();
                        ui.add(
                            egui::TextEdit::multiline(&mut text)
                                .font(egui::TextStyle::Monospace)
                                .frame(false)
                                .desired_width(f32::INFINITY)
                                .interactive(false),
                        );
                    });
            });
    });
}
