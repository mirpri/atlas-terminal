//! Startup and manual update checks, MSI downloading, and restart management.

use std::time::Duration;

use gpui::*;

use crate::icons;
use crate::motion::Motion;
use crate::theme::Theme;
use crate::ui::animation::OVERLAY_OUT_MS;
use crate::updater;

use super::{AtlasView, UpdateDownloadState};

impl AtlasView {
    pub(crate) fn check_updates_on_startup(&mut self, cx: &mut Context<Self>) {
        let now_epoch = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();

        if self.updater_settings.startup_check_due(now_epoch) {
            self.trigger_update_check(false, cx);
        }
    }

    pub(crate) fn show_update_toast(&mut self, message: String, is_ok: bool, cx: &mut Context<Self>) {
        self.update_toast = Some((message, is_ok, std::time::Instant::now()));
        cx.notify();
        if self.update_status_is_persistent() {
            return;
        }
        cx.spawn(async move |this, cx| {
            smol::Timer::after(Duration::from_millis(4200)).await;
            let _ = this.update(cx, |view, cx| {
                if view.update_status_is_persistent() {
                    return;
                }
                if let Some((_, _, inst)) = view.update_toast {
                    if inst.elapsed() >= Duration::from_millis(4000) {
                        view.update_toast = None;
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    pub(super) fn update_status_is_persistent(&self) -> bool {
        matches!(
            self.update_download_state,
            UpdateDownloadState::Downloading { .. }
                | UpdateDownloadState::ReadyToRestart { .. }
                | UpdateDownloadState::Applying { .. }
        )
    }

    pub(crate) fn render_update_toast(
        &self,
        message: &str,
        is_ok: bool,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let text_color = theme.chrome_fg_active;
        let dismiss_hover = theme.card_hover;
        let is_ready = matches!(self.update_download_state, UpdateDownloadState::ReadyToRestart { .. });
        let is_downloading = matches!(self.update_download_state, UpdateDownloadState::Downloading { .. });
        let is_applying = matches!(self.update_download_state, UpdateDownloadState::Applying { .. });

        let (border_color, icon_path, icon_color) = if is_ready {
            (rgba(0x22C55E66), icons::CHECK, rgb(0x22C55E))
        } else if is_downloading {
            (Rgba { a: 0.65, ..theme.accent }, icons::CLOUD_DOWNLOAD, theme.accent)
        } else if is_applying {
            (theme.elevated_border, icons::REFRESH, theme.accent)
        } else if !is_ok {
            (rgba(0xE6A70088), icons::CLOSE, rgb(0xE6A700))
        } else if self.available_update.is_some() {
            (Rgba { a: 0.45, ..theme.accent }, icons::SPARKLE, theme.accent)
        } else if message.starts_with("Checking") {
            (theme.elevated_border, icons::REFRESH, theme.accent)
        } else {
            (theme.elevated_border, icons::CHECK, theme.accent)
        };

        let zoomed = crate::rounded_corners::is_zoomed();
        let toast_top = if zoomed { px(58.0) } else { px(50.0) };

        let mut pill = div()
            .id(ElementId::named_usize("dynamic-island-updater", 0))
            .flex()
            .flex_row()
            .items_center()
            .min_w(px(0.0))
            .h(px(36.0))
            .gap(px(8.0))
            .px(px(10.0))
            .rounded_full()
            .bg(theme.elevated_bg)
            .border_1()
            .border_color(border_color)
            .shadow_xl()
            .cursor_default()
            .child(
                icons::icon(icon_path)
                    .size(px(14.0))
                    .text_color(icon_color),
            )
            .child(
                div()
                    .min_w(px(0.0))
                    .truncate()
                    .text_size(px(12.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(text_color)
                    .child(message.to_string()),
            );

        if is_ready {
            pill = pill.child(
                div()
                    .id(ElementId::named_usize("island-restart-action", 0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .h(px(24.0))
                    .px(px(10.0))
                    .rounded_full()
                    .bg(rgb(0x107C41))
                    .text_color(rgb(0xFFFFFF))
                    .text_size(px(11.5))
                    .font_weight(FontWeight::BOLD)
                    .cursor_pointer()
                    .hover(|s| s.opacity(0.85))
                    .child(icons::icon(icons::REFRESH).size(px(12.0)).text_color(rgb(0xFFFFFF)))
                    .child("Restart & Apply")
                    .on_click(cx.listener(|view, _: &ClickEvent, _window, cx| {
                        view.apply_update_and_restart(cx);
                    })),
            );
        } else if is_downloading {
            if let UpdateDownloadState::Downloading { percent, .. } = self.update_download_state {
                pill = pill.child(
                    div()
                        .id(ElementId::named_usize("island-download-progress", 0))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .w(px(44.0))
                        .h(px(24.0))
                        .rounded_full()
                        .bg(Rgba { a: 0.20, ..theme.accent })
                        .text_color(theme.accent)
                        .text_size(px(11.5))
                        .font_weight(FontWeight::BOLD)
                        .child(format!("{:.0}%", percent * 100.0)),
                );
            }
        } else if !is_applying && self.available_update.is_some() {
            pill = pill.child(
                div()
                    .id(ElementId::named_usize("island-download-action", 0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .h(px(24.0))
                    .px(px(10.0))
                    .rounded_full()
                    .bg(theme.accent)
                    .text_color(theme.elevated_bg)
                    .text_size(px(11.5))
                    .font_weight(FontWeight::BOLD)
                    .cursor_pointer()
                    .hover(|s| s.opacity(0.85))
                    .child("Download")
                    .on_click(cx.listener(|view, _: &ClickEvent, _window, cx| {
                        view.start_download_update(cx);
                    })),
            );
        }

        pill = pill.child(
            div()
                .id(ElementId::named_usize("island-dismiss-btn", 0))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .size(px(22.0))
                .rounded_full()
                .hover(move |s| s.bg(dismiss_hover))
                .cursor_pointer()
                .on_click(cx.listener(|view, _: &ClickEvent, _window, cx| {
                    view.update_toast = None;
                    cx.notify();
                }))
                .child(icons::icon(icons::CLOSE).size(px(12.0)).text_color(theme.chrome_fg)),
        );

        div()
            .id(ElementId::named_usize("update-toast-container", 0))
            .absolute()
            .top(toast_top)
            .left(px(12.0))
            .right(px(12.0))
            .flex()
            .flex_row()
            .justify_center()
            .items_center()
            .child(pill.pop_in("update-toast-pill-motion"))
            .into_any_element()
    }

    /// Manual update check triggered by button in top bar or Settings.
    pub(crate) fn check_updates_manual(&mut self, cx: &mut Context<Self>) {
        if self.is_checking_updates || matches!(self.update_download_state, UpdateDownloadState::Applying { .. }) {
            return;
        }

        // 2 second cooldown on manual checks to prevent spam
        if let Some(last) = self.last_manual_check {
            if last.elapsed() < Duration::from_secs(2) {
                self.show_update_toast("Checking for updates...".to_string(), true, cx);
                return;
            }
        }

        self.last_manual_check = Some(std::time::Instant::now());
        self.show_update_toast("Checking for updates...".to_string(), true, cx);
        self.trigger_update_check(true, cx);
    }

    /// Spawn unblocked thread to run WinHTTP check against GitHub API.
    pub(crate) fn trigger_update_check(&mut self, is_manual: bool, cx: &mut Context<Self>) {
        if self.is_checking_updates {
            return;
        }
        self.is_checking_updates = true;
        if is_manual {
            self.manual_status_message = Some("Checking for updates...".to_string());
        }
        cx.notify();

        let current_version = env!("CARGO_PKG_VERSION").to_string();
        let etag = if is_manual {
            None
        } else {
            self.updater_settings.up_to_date_cache.as_ref()
                .and_then(|cache| cache.etag_for(&current_version)).map(str::to_owned)
        };

        cx.spawn(async move |this, cx| {
            let result = smol::unblock(move || {
                updater::check_for_updates(&current_version, etag.as_deref())
            })
            .await;

            let _ = this.update(cx, |view, cx| {
                view.handle_update_result(result, is_manual, cx);
            });
        })
        .detach();
    }

    /// Process the result of an update check (auto or manual).
    pub(crate) fn handle_update_result(
        &mut self,
        result: updater::UpdateCheckResult,
        is_manual: bool,
        cx: &mut Context<Self>,
    ) {
        self.is_checking_updates = false;
        if matches!(self.update_download_state, UpdateDownloadState::Applying { .. }) {
            return;
        }
        let now_epoch = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();

        match result {
            updater::UpdateCheckResult::UpdateAvailable(info) => {
                self.updater_settings.last_check_time = Some(now_epoch);
                self.updater_settings.up_to_date_cache = None;

                let is_skipped = self
                    .updater_settings
                    .skipped_version
                    .as_deref()
                    == Some(&info.version);

                if is_skipped {
                    if is_manual {
                        let msg = format!("Atlas v{} is available (skipped)", info.version);
                        self.manual_status_message = Some(msg.clone());
                        self.show_update_toast(msg, true, cx);
                    }
                } else {
                    if self.available_update.as_ref().is_some_and(|current| !current.same_installer(&info)) {
                        self.cancel_download_update(cx);
                    }
                    self.available_update = Some(info.clone());
                    let msg = format!("Atlas Terminal v{} is available!", info.version);
                    self.manual_status_message = Some(msg.clone());
                    self.show_update_toast(msg, true, cx);
                }
                self.sync_and_save_settings();
            }
            updater::UpdateCheckResult::UpToDate { cache } => {
                self.updater_settings.last_check_time = Some(now_epoch);
                self.updater_settings.up_to_date_cache = cache;
                self.cancel_download_update(cx);
                self.available_update = None;
                self.update_panel_open = false;
                self.update_panel_closing = false;
                if is_manual {
                    let msg = format!("Atlas Terminal is up to date (v{})", env!("CARGO_PKG_VERSION"));
                    self.manual_status_message = Some(msg.clone());
                    self.show_update_toast(msg, true, cx);
                }
                self.sync_and_save_settings();
            }
            updater::UpdateCheckResult::RateLimited { reset_epoch } => {
                if is_manual {
                    let time_str = updater::format_epoch_time(reset_epoch);
                    let msg = format!("Rate limited, try again at {time_str}");
                    self.manual_status_message = Some(msg.clone());
                    self.show_update_toast(msg, false, cx);
                }
            }
            updater::UpdateCheckResult::Offline => {
                if is_manual {
                    let msg = "No internet connection".to_string();
                    self.manual_status_message = Some(msg.clone());
                    self.show_update_toast(msg, false, cx);
                }
            }
            updater::UpdateCheckResult::Error(msg) => {
                if is_manual {
                    let text = format!("Check failed: {msg}");
                    self.manual_status_message = Some(text.clone());
                    self.show_update_toast(text, false, cx);
                }
            }
        }
        cx.notify();
    }

    #[allow(dead_code)]
    pub(crate) fn toggle_update_panel(&mut self, cx: &mut Context<Self>) {
        if let Some(ref info) = self.available_update {
            let msg = format!("Atlas Terminal v{} is available!", info.version);
            self.show_update_toast(msg, true, cx);
        } else {
            self.check_updates_manual(cx);
        }
    }

    pub(crate) fn dismiss_update_panel(&mut self, cx: &mut Context<Self>) {
        if self.update_panel_closing || !self.update_panel_open {
            return;
        }
        self.update_panel_closing = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(OVERLAY_OUT_MS))
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.update_panel_closing {
                    view.update_panel_closing = false;
                    view.update_panel_open = false;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(crate) fn skip_current_update(&mut self, cx: &mut Context<Self>) {
        if let Some(update) = self.available_update.take() {
            self.updater_settings.skipped_version = Some(update.version);
            self.sync_and_save_settings();
        }
        self.dismiss_update_panel(cx);
    }

    pub(crate) fn start_download_update(&mut self, cx: &mut Context<Self>) {
        let Some(info) = self.available_update.clone() else {
            return;
        };

        if matches!(self.update_download_state, UpdateDownloadState::Downloading { .. } | UpdateDownloadState::Applying { .. }) {
            return;
        }

        let cancel_token = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.update_cancel_token = Some(cancel_token.clone());
        self.update_download_state = UpdateDownloadState::Downloading {
            version: info.version.clone(),
            received_bytes: 0,
            total_bytes: info.download_size(),
            percent: 0.0,
        };
        self.show_update_toast(format!("Downloading Atlas v{}…", info.version), true, cx);
        cx.notify();

        let (progress_tx, progress_rx) = smol::channel::unbounded::<updater::DownloadProgress>();
        let (result_tx, result_rx) =
            smol::channel::bounded::<Result<updater::PreparedUpdate, String>>(1);
        let result_token = cancel_token.clone();
        let progress_token = cancel_token.clone();
        let version = info.version.clone();

        std::thread::spawn(move || {
            let res = updater::prepare_update(&info, cancel_token, move |prog| {
                let _ = progress_tx.send_blocking(prog);
            });
            let _ = result_tx.send_blocking(res);
        });

        cx.spawn(async move |this, cx| {
            while let Ok(prog) = progress_rx.recv().await {
                let _ = this.update(cx, |view, cx| {
                    let is_current = view
                        .update_cancel_token
                        .as_ref()
                        .is_some_and(|token| std::sync::Arc::ptr_eq(token, &progress_token));
                    if !is_current {
                        return;
                    }
                    if let UpdateDownloadState::Downloading { ref version, .. } = view.update_download_state {
                        let ver = version.clone();
                        view.update_download_state = UpdateDownloadState::Downloading {
                            version: ver,
                            received_bytes: prog.received_bytes,
                            total_bytes: prog.total_bytes,
                            percent: prog.percent,
                        };
                        cx.notify();
                    }
                });
            }

            if let Ok(res) = result_rx.recv().await {
                let _ = this.update(cx, |view, cx| {
                    // Ignore a result from a download the user cancelled or replaced.
                    let is_current = view
                        .update_cancel_token
                        .as_ref()
                        .is_some_and(|token| std::sync::Arc::ptr_eq(token, &result_token));
                    if !is_current {
                        return;
                    }
                    view.update_cancel_token = None;
                    let ver = version;
                    match res {
                        Ok(prepared) => {
                            view.update_download_state = UpdateDownloadState::ReadyToRestart {
                                version: ver.clone(),
                                prepared,
                            };
                            let msg = format!("v{ver} is ready to install");
                            view.show_update_toast(msg, true, cx);
                        }
                        Err(err) => {
                            view.update_download_state = UpdateDownloadState::Failed {
                                version: ver,
                                error: err.clone(),
                            };
                            view.show_update_toast(format!("Update failed: {err}"), false, cx);
                        }
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub(crate) fn cancel_download_update(&mut self, cx: &mut Context<Self>) {
        if let Some(token) = self.update_cancel_token.take() {
            token.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        self.update_download_state = UpdateDownloadState::Idle;
        cx.notify();
    }

    pub(crate) fn apply_update_and_restart(&mut self, cx: &mut Context<Self>) {
        let (prepared, ver) = if let UpdateDownloadState::ReadyToRestart { ref prepared, ref version } = self.update_download_state {
            (prepared.clone(), version.clone())
        } else {
            return;
        };

        self.updater_settings.up_to_date_cache = None;
        self.sync_and_save_settings();
        self.update_download_state = UpdateDownloadState::Applying { version: ver.clone() };
        self.show_update_toast(format!("Preparing to install v{ver}…"), true, cx);

        cx.spawn(async move |this, cx| {
            let result = smol::unblock(move || updater::launch_update_helper(&prepared)).await;
            let _ = this.update(cx, |view, cx| match result {
                Ok(()) => {
                    view.save_session();
                    cx.quit();
                }
                Err(error) => {
                    let message = format!("Update failed: {error}");
                    view.update_download_state = UpdateDownloadState::Failed { version: ver, error };
                    view.show_update_toast(message, false, cx);
                }
            });
        }).detach();
    }
}
