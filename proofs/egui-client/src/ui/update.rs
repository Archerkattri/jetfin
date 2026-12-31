//! Manual update install, release check UI, its status line, and the rollback button (M4-16).
//!
//! Offline envelope installation applies a user-supplied signed envelope and build already on
//! disk. Release checks query GitHub Releases and, when a newer build with a matching `.sha256`
//! sidecar is published, **Update now** downloads, verifies, and launches it.
//! Rollback is offered after a successful offline apply and runs only when the user clicks the
//! button. Nothing here rolls back on its own (ADR 0004 section 11).

use super::{ui_text, ui_text_args};
use kattri_i18n::ids;
use std::io::Read;
use std::path::{Path, PathBuf};

use egui::{Id, RichText, Ui};
use kattri_updater::verify::MAX_ENVELOPE_BYTES;
use kattri_updater::{Channel, Keyring};

use crate::app::KattriApp;
use crate::theme::Palette;
use crate::worker::release_check::ReleaseInstallStage;
use crate::worker::update::{ApplyRequest, ReleaseCheckStatus, ReleaseInstallStatus, UpdateStatus};

fn format_bytes_mb(bytes: u64) -> String {
    const MIB: f64 = 1024.0 * 1024.0;
    const KIB: f64 = 1024.0;
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / MIB)
    } else if bytes >= 1024 {
        format!("{:.0} KB", bytes as f64 / KIB)
    } else {
        format!("{bytes} B")
    }
}

pub(crate) fn format_install_stage(
    version: &str,
    stage: &ReleaseInstallStage,
) -> (String, Option<f32>) {
    match stage {
        ReleaseInstallStage::CheckingChecksum => (
            format!("Checking update checksum for Jetfin {version}…"),
            None,
        ),
        ReleaseInstallStage::Downloading {
            downloaded_bytes,
            total_bytes: Some(total),
        } if *total > 0 => {
            let fraction = (*downloaded_bytes as f64 / *total as f64).clamp(0.0, 1.0) as f32;
            let percent = (fraction * 100.0).round() as u32;
            (
                format!(
                    "Downloading Jetfin {version} — {} / {} ({percent}%)",
                    format_bytes_mb(*downloaded_bytes),
                    format_bytes_mb(*total),
                ),
                // Reserve the last few percent for verification and handoff.
                Some(fraction.min(0.95)),
            )
        }
        ReleaseInstallStage::Downloading {
            downloaded_bytes, ..
        } => (
            format!(
                "Downloading Jetfin {version} — {}",
                format_bytes_mb(*downloaded_bytes)
            ),
            None,
        ),
        ReleaseInstallStage::Verifying => (
            format!("Verifying SHA-256 checksum for Jetfin {version}…"),
            Some(0.96),
        ),
        ReleaseInstallStage::Installing => (
            format!("Installing Jetfin {version} and restarting…"),
            Some(1.0),
        ),
    }
}

pub(crate) fn paint_update_progress_bar(
    ui: &mut Ui,
    colors: Palette,
    fraction: Option<f32>,
    width: f32,
    height: f32,
) {
    let desired = egui::vec2(width.max(48.0), height.max(4.0));
    let (rect, _) = ui.allocate_exact_size(desired, egui::Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let radius = (rect.height() * 0.5).min(6.0);
    let painter = ui.painter();
    painter.rect_filled(rect, radius, colors.raised);
    match fraction {
        Some(f) => {
            let clamped = f.clamp(0.0, 1.0);
            if clamped > 0.0 {
                let fill_w = (rect.width() * clamped).max(rect.height().min(rect.width()));
                let fill_rect =
                    egui::Rect::from_min_size(rect.min, egui::vec2(fill_w, rect.height()));
                painter.rect_filled(fill_rect, radius, colors.accent);
            }
        }
        None => {
            let t = ui.ctx().input(|i| i.time) as f32;
            let bar_w = (rect.width() * 0.30).max(rect.height() * 2.0);
            let travel = rect.width() + bar_w;
            let phase = (t * 0.85).fract();
            let left = (rect.left() - bar_w + travel * phase).max(rect.left());
            let right = (rect.left() - bar_w + travel * phase + bar_w).min(rect.right());
            if right > left {
                let fill_rect = egui::Rect::from_min_max(
                    egui::pos2(left, rect.top()),
                    egui::pos2(right, rect.bottom()),
                );
                painter.rect_filled(fill_rect, radius, colors.accent);
            }
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(33));
        }
    }
}

const INSTALL_FORM_ID: &str = "kattri_update_install_form";

/// The paths the install form keeps between frames.
#[derive(Clone, Default)]
struct InstallForm {
    envelope_path: String,
    staged_path: String,
    store_dir: String,
}

/// The sentence the panel shows for `status`, or `None` when there is nothing to report.
pub(crate) fn status_line(status: &UpdateStatus) -> Option<String> {
    let line = match status {
        UpdateStatus::Idle => return None,
        UpdateStatus::Deferred { version } => ui_text_args(
            ids::UPDATE_STATUS_DEFERRED,
            &[("version", version.as_str())],
        ),
        UpdateStatus::Refused {
            version: Some(version),
            reason,
        } => ui_text_args(
            ids::UPDATE_STATUS_REFUSED_VERSION,
            &[("version", version.as_str()), ("reason", reason.as_str())],
        ),
        UpdateStatus::Refused {
            version: None,
            reason,
        } => ui_text_args(ids::UPDATE_STATUS_REFUSED, &[("reason", reason.as_str())]),
        UpdateStatus::Applying { version, .. } => ui_text_args(
            ids::UPDATE_STATUS_APPLYING,
            &[("version", version.as_str())],
        ),
        UpdateStatus::Staged { version, .. } => {
            ui_text_args(ids::UPDATE_STATUS_APPLIED, &[("version", version.as_str())])
        }
        UpdateStatus::Failed {
            version: Some(version),
            reason,
        } => ui_text_args(
            ids::UPDATE_STATUS_FAILED_VERSION,
            &[("version", version.as_str()), ("reason", reason.as_str())],
        ),
        UpdateStatus::Failed {
            version: None,
            reason,
        } => ui_text_args(ids::UPDATE_STATUS_FAILED, &[("reason", reason.as_str())]),
        UpdateStatus::RollingBack { version, .. } => ui_text_args(
            ids::UPDATE_STATUS_ROLLING_BACK,
            &[("version", version.as_str())],
        ),
        UpdateStatus::RollbackOffered {
            version,
            restore_to,
            ..
        } => ui_text_args(
            ids::UPDATE_STATUS_ROLLBACK_OFFERED,
            &[
                ("version", version.as_str()),
                ("restore_to", restore_to.as_str()),
            ],
        ),
        UpdateStatus::RolledBack { version } => ui_text_args(
            ids::UPDATE_STATUS_ROLLED_BACK,
            &[("version", version.as_str())],
        ),
        UpdateStatus::RollbackFailed { reason } => ui_text_args(
            ids::UPDATE_STATUS_ROLLBACK_FAILED,
            &[("reason", reason.as_str())],
        ),
    };
    Some(line)
}

/// Windows Installer rejects a lower ProductVersion. Keep the download link
/// available without closing the app for an install that cannot succeed.
pub(super) fn install_action(version: &str, running: &str, url: &str) -> Option<&'static str> {
    if url.ends_with(".zip") {
        Some("Download and open ZIP")
    } else if cfg!(windows) && crate::worker::release_check::is_channel_switch(version, running) {
        None
    } else {
        Some("Update now")
    }
}

/// Draw the GitHub Releases check/install controls, last update result, and rollback button.
pub(crate) fn show(ui: &mut Ui, app: &mut KattriApp, colors: Palette) {
    show_for_version(ui, app, colors, env!("CARGO_PKG_VERSION"));
}

fn show_for_version(ui: &mut Ui, app: &mut KattriApp, colors: Palette, running: &str) {
    let installing = matches!(
        app.update.release_install,
        ReleaseInstallStatus::Installing { .. }
    );
    if ui
        .add_enabled(
            !installing,
            egui::Button::new(ui_text(ids::RELEASE_CHECK_BUTTON)),
        )
        .clicked()
    {
        app.check_releases();
    }
    let mut install_clicked = false;
    match &app.update.release_check {
        ReleaseCheckStatus::Idle => {}
        ReleaseCheckStatus::Checking => {
            ui.add_space(4.0);
            ui.label(RichText::new(ui_text(ids::RELEASE_CHECK_CHECKING)).color(colors.muted));
        }
        ReleaseCheckStatus::Current { version } => {
            ui.add_space(4.0);
            let text = if running != version.as_str() {
                format!(
                    "Running {running} (latest {} release: {version}).",
                    match app.settings.settings().updates.channel {
                        kattri_settings::UpdateChannel::Stable => "stable",
                        kattri_settings::UpdateChannel::Nightly => "nightly",
                    }
                )
            } else {
                ui_text_args(ids::RELEASE_CHECK_CURRENT, &[("version", version)])
            };
            ui.label(RichText::new(text).color(colors.text));
            ui.hyperlink_to(
                ui_text(ids::RELEASE_CHECK_OFFICIAL_LINK),
                crate::worker::release_check::RELEASE_PAGE_URL,
            );
        }
        ReleaseCheckStatus::Newer {
            version,
            download_url,
            sha256_url,
        } => {
            ui.add_space(4.0);
            let switching = crate::worker::release_check::is_channel_switch(version, running);
            let action = install_action(
                version,
                running,
                download_url.as_deref().unwrap_or_default(),
            );
            let message = if action.is_none() {
                format!(
                    "Stable {version} is older than this nightly. Download the installer first, then uninstall the nightly in Windows Settings before installing Stable. Back up your profiles before switching."
                )
            } else if switching {
                format!(
                    "Stable {version} is older than this nightly. Back up your profiles before switching."
                )
            } else {
                let message_id = if crate::worker::release_check::is_prerelease_version(version) {
                    ids::RELEASE_CHECK_NEWER_PRERELEASE
                } else {
                    ids::RELEASE_CHECK_NEWER
                };
                ui_text_args(message_id, &[("version", version)]).to_owned()
            };
            ui.label(RichText::new(message).color(colors.text));
            ui.horizontal(|ui| {
                if let Some(action) = action
                    && download_url.is_some()
                    && sha256_url.is_some()
                    && !installing
                    && ui.button(action).clicked()
                {
                    install_clicked = true;
                }
                if let Some(url) = download_url {
                    ui.hyperlink_to(ui_text(ids::RELEASE_CHECK_DOWNLOAD_LINK), url);
                }
                ui.hyperlink_to(
                    ui_text(ids::RELEASE_CHECK_OFFICIAL_LINK),
                    crate::worker::release_check::RELEASE_PAGE_URL,
                );
            });
            match &app.update.release_install {
                ReleaseInstallStatus::Idle => {}
                ReleaseInstallStatus::Installing { version, stage } => {
                    let (label, fraction) = format_install_stage(version, stage);
                    ui.add_space(6.0);
                    egui::Frame::new()
                        .fill(colors.surface())
                        .stroke(egui::Stroke::new(1.0, colors.divider))
                        .corner_radius(egui::CornerRadius::same(8))
                        .inner_margin(egui::Margin::symmetric(12, 10))
                        .show(ui, |ui| {
                            ui.label(RichText::new(label).color(colors.text));
                            ui.add_space(6.0);
                            let bar_width = ui.available_width().clamp(160.0, 420.0);
                            paint_update_progress_bar(ui, colors, fraction, bar_width, 8.0);
                        });
                }
                ReleaseInstallStatus::Launched { version } => {
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(format!(
                            "Installing Jetfin {version} — Jetfin will restart automatically."
                        ))
                        .color(colors.text),
                    );
                    ui.add_space(4.0);
                    let bar_width = ui.available_width().clamp(160.0, 420.0);
                    paint_update_progress_bar(ui, colors, Some(1.0), bar_width, 8.0);
                }
                ReleaseInstallStatus::Opened { version } => {
                    ui.label(
                        RichText::new(format!("Opened the downloaded file for Jetfin {version}."))
                            .color(colors.text),
                    );
                }
                ReleaseInstallStatus::Failed { reason, .. } => {
                    ui.label(RichText::new(reason).color(colors.danger));
                }
            }
        }
        ReleaseCheckStatus::Failed { error } => {
            let reason = match error {
                crate::worker::release_check::ReleaseCheckError::Network => {
                    ui_text(ids::RELEASE_CHECK_ERROR_NETWORK)
                }
                crate::worker::release_check::ReleaseCheckError::HttpStatus => {
                    ui_text(ids::RELEASE_CHECK_ERROR_HTTP)
                }
                crate::worker::release_check::ReleaseCheckError::TooLarge => {
                    ui_text(ids::RELEASE_CHECK_ERROR_TOO_LARGE)
                }
                crate::worker::release_check::ReleaseCheckError::InvalidResponse => {
                    ui_text(ids::RELEASE_CHECK_ERROR_INVALID)
                }
            };
            ui.add_space(4.0);
            ui.label(
                RichText::new(ui_text_args(
                    ids::RELEASE_CHECK_ERROR,
                    &[("reason", reason)],
                ))
                .color(colors.danger),
            );
        }
    }
    if install_clicked {
        app.install_release();
    }
    let Some(line) = status_line(&app.update.status) else {
        return;
    };
    ui.add_space(4.0);
    let status_color = match &app.update.status {
        UpdateStatus::Refused { .. }
        | UpdateStatus::Failed { .. }
        | UpdateStatus::RollbackFailed { .. } => colors.danger,
        _ => colors.text,
    };
    ui.label(RichText::new(line).color(status_color));
    if matches!(
        app.update.status,
        UpdateStatus::Staged { .. } | UpdateStatus::RollbackOffered { .. }
    ) && ui.button(ui_text(ids::UPDATE_BUTTON_ROLL_BACK)).clicked()
    {
        app.rollback_update();
    }
}

/// The manual install form (M4-16): a signed envelope file, a staged build, and the update
/// folder. Paths are typed; no file dialog is in the crate set. The caller renders the card
/// heading so Settings pages do not repeat "Updates".
pub(crate) fn show_install(ui: &mut Ui, app: &mut KattriApp, colors: Palette) {
    let id = Id::unique(INSTALL_FORM_ID);
    if !Keyring::release().is_ok_and(|keyring| !keyring.is_empty()) {
        return;
    }
    ui.add_space(8.0);
    let mut form: InstallForm = ui.data(|data| data.get_temp(id)).unwrap_or_default();
    ui.label(
        RichText::new(ui_text(ids::UPDATE_HELP_NO_DOWNLOAD))
            .size(12.0)
            .color(colors.muted),
    );
    let folder_hint = default_store_dir()
        .map(|dir| dir.display().to_string())
        .unwrap_or_default();
    path_field(
        ui,
        ui_text(ids::UPDATE_FIELD_ENVELOPE),
        &mut form.envelope_path,
        "",
    );
    path_field(
        ui,
        ui_text(ids::UPDATE_FIELD_STAGED),
        &mut form.staged_path,
        "",
    );
    path_field(
        ui,
        ui_text(ids::UPDATE_FIELD_STORE_DIR),
        &mut form.store_dir,
        &folder_hint,
    );
    if ui
        .button(ui_text(ids::UPDATE_BUTTON_INSTALL_FILE))
        .clicked()
    {
        install_from_form(app, &form);
    }
    ui.data_mut(|data| data.insert_temp(id, form));
}

fn path_field(ui: &mut Ui, label: &str, value: &mut String, hint: &str) {
    ui.label(RichText::new(label).size(14.0));
    ui.add(
        egui::TextEdit::singleline(value)
            .id(egui::Id::unique(("update-path-field", label)))
            .hint_text(hint)
            .desired_width(f32::INFINITY),
    );
}

/// Verify and start the apply from the form's paths. Nothing is written here. The envelope is
/// read with a cap one byte over the verifier's limit, so an oversized file is refused by the
/// verifier and never read whole.
fn install_from_form(app: &mut KattriApp, form: &InstallForm) {
    let staged = form.staged_path.trim();
    if staged.is_empty() {
        return refuse(app, ui_text(ids::UPDATE_ERROR_CHOOSE_STAGED).to_owned());
    }
    let envelope = match read_envelope(Path::new(form.envelope_path.trim())) {
        Ok(text) => text,
        Err(reason) => return refuse(app, reason),
    };
    let keyring = match Keyring::release() {
        Ok(keyring) => keyring,
        Err(error) => {
            return refuse(
                app,
                ui_text_args(
                    ids::UPDATE_ERROR_KEYS_LOAD,
                    &[("error", &error.to_string())],
                ),
            );
        }
    };
    let typed_folder = form.store_dir.trim();
    let store_dir = if typed_folder.is_empty() {
        default_store_dir()
    } else {
        Some(PathBuf::from(typed_folder))
    };
    let Some(store_dir) = store_dir else {
        return refuse(app, ui_text(ids::UPDATE_ERROR_NO_FOLDER).to_owned());
    };
    let playback = app.update_playback_state();
    app.apply_update(ApplyRequest {
        envelope: &envelope,
        keyring: &keyring,
        channel: Channel::Stable,
        installed_version: env!("CARGO_PKG_VERSION"),
        staged_path: PathBuf::from(staged),
        store_dir,
        playback,
    });
}

fn refuse(app: &mut KattriApp, reason: String) {
    app.update.status = UpdateStatus::Refused {
        version: None,
        reason,
    };
}

fn read_envelope(path: &Path) -> Result<String, String> {
    let file = std::fs::File::open(path)
        .map_err(|_| ui_text(ids::UPDATE_ERROR_ENVELOPE_OPEN).to_owned())?;
    let limit = u64::try_from(MAX_ENVELOPE_BYTES)
        .unwrap_or(u64::MAX)
        .saturating_add(1);
    let mut text = String::new();
    file.take(limit)
        .read_to_string(&mut text)
        .map_err(|_| ui_text(ids::UPDATE_ERROR_ENVELOPE_TEXT).to_owned())?;
    Ok(text)
}

/// The per-user update folder, next to the app's other local data.
fn default_store_dir() -> Option<PathBuf> {
    crate::worker::update::default_update_store_dir()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{format_install_stage, show, status_line};
    use crate::app::KattriApp;
    use crate::theme::palette_for;
    use crate::worker::release_check::ReleaseInstallStage;
    use crate::worker::update::{ReleaseCheckStatus, ReleaseInstallStatus, UpdateStatus};
    use kattri_settings::ThemePreset;

    fn render_update_panel(context: &egui::Context, app: &mut KattriApp) -> egui::FullOutput {
        render_with_events(context, app, Vec::new())
    }

    fn render_with_events(
        context: &egui::Context,
        app: &mut KattriApp,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        context.enable_accesskit();
        let colors = palette_for(ThemePreset::JellyfinDark);
        let mut output = context.run_ui(
            egui::RawInput {
                events,
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 400.0),
                )),
                ..Default::default()
            },
            |ui| show(ui, app, colors),
        );
        output.textures_delta.clear();
        output
    }

    fn has_button(output: &egui::FullOutput, label: &str) -> bool {
        output
            .platform_output
            .accesskit_update
            .as_ref()
            .is_some_and(|tree| {
                tree.nodes.iter().any(|(_, node)| {
                    node.role() == egui::accesskit::Role::Button && node.label() == Some(label)
                })
            })
    }

    #[test]
    fn update_buttons_dispatch_and_preserve_an_active_install() {
        let ctx = egui::Context::default();
        let mut app = KattriApp::new_for_test(ctx.clone());
        let click = |app: &mut KattriApp, label: &str| {
            let output = render_update_panel(&ctx, app);
            let tree = output.platform_output.accesskit_update.unwrap();
            let bounds = tree
                .nodes
                .iter()
                .find_map(|(_, n)| (n.label() == Some(label)).then(|| n.bounds()).flatten())
                .expect("visible button");
            let pos = egui::pos2(
                (bounds.x0 + bounds.x1) as f32 / 2.,
                (bounds.y0 + bounds.y1) as f32 / 2.,
            );
            for pressed in [true, false] {
                render_with_events(
                    &ctx,
                    app,
                    vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: Default::default(),
                        },
                    ],
                );
            }
        };
        click(&mut app, "Check for updates");
        assert_eq!(app.update.release_request_id, 1);
        let version = "2.0.0".to_owned();
        let url = "https://github.com/Archerkattri/jetfin/releases/download/v2.0.0/Jetfin.msi";
        app.update.release_check = ReleaseCheckStatus::Newer {
            version: version.clone(),
            download_url: Some(url.to_owned()),
            sha256_url: Some(format!("{url}.sha256")),
        };
        click(&mut app, "Update now");
        assert_eq!(app.update.release_install_request_id, 1);
        app.update.release_install = ReleaseInstallStatus::Installing {
            version,
            stage: ReleaseInstallStage::CheckingChecksum,
        };
        click(&mut app, "Check for updates");
        app.check_releases();
        assert_eq!(app.update.release_request_id, 1);
        assert!(matches!(
            app.update.release_check,
            ReleaseCheckStatus::Newer { .. }
        ));
    }

    #[test]
    fn idle_panel_shows_nothing() {
        assert_eq!(status_line(&UpdateStatus::Idle), None);
    }

    #[test]
    fn deferred_line_names_the_version_and_playback() {
        let line = status_line(&UpdateStatus::Deferred {
            version: "1.1.0".to_owned(),
        })
        .expect("line");
        assert!(line.contains("1.1.0"));
        assert!(line.contains("media is open"));
    }

    #[test]
    fn refusal_and_failure_lines_carry_the_reason() {
        let refused = status_line(&UpdateStatus::Refused {
            version: Some("1.1.0".to_owned()),
            reason: "Free disk space could not be checked.".to_owned(),
        })
        .expect("line");
        assert!(refused.contains("refused") && refused.contains("1.1.0"));

        let failed = status_line(&UpdateStatus::Failed {
            version: None,
            reason: "store is busy".to_owned(),
        })
        .expect("line");
        assert!(failed.contains("store is busy"));
    }

    #[test]
    fn applied_line_does_not_claim_the_app_was_replaced() {
        let line = status_line(&UpdateStatus::Staged {
            version: "1.1.0".to_owned(),
            store_dir: PathBuf::from("store"),
        })
        .expect("line");
        assert!(line.contains("update store"));
        assert!(line.contains("not been activated or confirmed healthy"));
    }

    #[test]
    fn install_with_a_missing_envelope_is_refused_before_any_write() {
        use super::{InstallForm, install_from_form};

        let mut app = KattriApp::new_for_test(egui::Context::default());
        let form = InstallForm {
            envelope_path: "no-such-envelope-for-test.json".to_owned(),
            staged_path: "no-such-build-for-test.exe".to_owned(),
            store_dir: String::new(),
        };
        install_from_form(&mut app, &form);
        assert!(matches!(
            &app.update.status,
            UpdateStatus::Refused { version: None, reason }
                if reason == "The envelope file could not be opened."
        ));
    }

    #[test]
    fn install_without_a_staged_build_is_refused() {
        use super::{InstallForm, install_from_form};

        let mut app = KattriApp::new_for_test(egui::Context::default());
        let form = InstallForm {
            envelope_path: "anything.json".to_owned(),
            staged_path: "   ".to_owned(),
            store_dir: String::new(),
        };
        install_from_form(&mut app, &form);
        assert!(matches!(
            &app.update.status,
            UpdateStatus::Refused { version: None, reason }
                if reason == "Choose the staged build file first."
        ));
    }

    #[test]
    fn nightly_switch_respects_msi_downgrade_guard_and_labels_portable_downloads() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut app = KattriApp::new_for_test(ctx.clone());
        for (version, extension, update_now) in [
            ("1.0.15", "msi", !cfg!(windows)),
            ("1.0.16", "msi", true),
            ("1.0.17", "zip", false),
        ] {
            let url = format!("https://example.org/Jetfin-{version}.{extension}");
            app.update.release_check = ReleaseCheckStatus::Newer {
                version: version.into(),
                sha256_url: Some(format!("{url}.sha256")),
                download_url: Some(url),
            };
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                super::show_for_version(
                    ui,
                    &mut app,
                    palette_for(ThemePreset::JellyfinDark),
                    "1.0.16-dev.4",
                );
            });
            output.textures_delta.clear();
            assert_eq!(has_button(&output, "Update now"), update_now);
            assert_eq!(
                has_button(&output, "Download and open ZIP"),
                extension == "zip"
            );
        }
    }

    #[test]
    fn show_renders_check_button_and_gates_update_now_while_installing() {
        let context = egui::Context::default();
        let mut app = KattriApp::new_for_test(context.clone());
        app.update.release_check = ReleaseCheckStatus::Newer {
            version: "2.0.0".to_owned(),
            download_url: Some(
                "https://github.com/Archerkattri/jetfin/releases/download/v2.0.0/Jetfin.msi"
                    .to_owned(),
            ),
            sha256_url: Some(
                "https://github.com/Archerkattri/jetfin/releases/download/v2.0.0/Jetfin.msi.sha256"
                    .to_owned(),
            ),
        };
        let idle_out = render_update_panel(&context, &mut app);
        assert!(has_button(&idle_out, "Check for updates"));
        assert!(has_button(&idle_out, "Update now"));

        app.update.release_install = ReleaseInstallStatus::Installing {
            version: "2.0.0".to_owned(),
            stage: ReleaseInstallStage::Downloading {
                downloaded_bytes: 24 * 1024 * 1024,
                total_bytes: Some(48 * 1024 * 1024),
            },
        };
        let installing_out = render_update_panel(&context, &mut app);
        assert!(has_button(&installing_out, "Check for updates"));
        assert!(!has_button(&installing_out, "Update now"));
    }

    #[test]
    fn formats_all_release_install_stages_and_updates_progress_by_request_id() {
        let (label, frac) = format_install_stage("1.0.16", &ReleaseInstallStage::CheckingChecksum);
        assert!(label.contains("checksum"));
        assert_eq!(frac, None);

        let (label, frac) = format_install_stage(
            "1.0.16",
            &ReleaseInstallStage::Downloading {
                downloaded_bytes: 24 * 1024 * 1024,
                total_bytes: Some(48 * 1024 * 1024),
            },
        );
        assert!(label.contains("24.0 MB / 48.0 MB (50%)"));
        assert_eq!(frac, Some(0.5));

        let (label, frac) = format_install_stage("1.0.16", &ReleaseInstallStage::Verifying);
        assert!(label.contains("SHA-256"));
        assert!(frac.is_some_and(|v| v > 0.9 && v < 1.0));

        let (label, frac) = format_install_stage("1.0.16", &ReleaseInstallStage::Installing);
        assert!(label.contains("restarting"));
        assert_eq!(frac, Some(1.0));

        let mut app = KattriApp::new_for_test(egui::Context::default());
        let id = app.update.begin_release_install("1.0.16".to_owned());
        app.update.update_release_install_progress(
            id + 99,
            "1.0.16".to_owned(),
            ReleaseInstallStage::Verifying,
        );
        assert_eq!(
            app.update.release_install,
            ReleaseInstallStatus::Installing {
                version: "1.0.16".to_owned(),
                stage: ReleaseInstallStage::CheckingChecksum,
            }
        );
        app.update.update_release_install_progress(
            id,
            "1.0.16".to_owned(),
            ReleaseInstallStage::Downloading {
                downloaded_bytes: 1024,
                total_bytes: Some(2048),
            },
        );
        assert_eq!(
            app.update.release_install,
            ReleaseInstallStatus::Installing {
                version: "1.0.16".to_owned(),
                stage: ReleaseInstallStage::Downloading {
                    downloaded_bytes: 1024,
                    total_bytes: Some(2048),
                },
            }
        );
    }

    #[test]
    fn show_hides_update_now_without_matching_checksum_url() {
        let context = egui::Context::default();
        let mut app = KattriApp::new_for_test(context.clone());
        app.update.release_check = ReleaseCheckStatus::Newer {
            version: "1.0.15".to_owned(),
            download_url: Some(
                "https://github.com/Archerkattri/jetfin/releases/download/v1.0.15/Jetfin.msi"
                    .to_owned(),
            ),
            sha256_url: None,
        };
        let out = render_update_panel(&context, &mut app);
        assert!(has_button(&out, "Check for updates"));
        assert!(!has_button(&out, "Update now"));
    }
}
