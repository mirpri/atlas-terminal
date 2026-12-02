use gpui::Context;

use crate::explorer_integration::{self, Action, Status};
use crate::explorer_menu::{self, Choice, Preferences, Target};

use super::AtlasView;

#[derive(Default)]
pub(crate) struct Integration {
    pub status: Option<Status>,
    pub busy: bool,
    pub error: Option<String>,
    pub profiles: Preferences,
    pub editing_profiles: Option<Target>,
}

impl AtlasView {
    pub(crate) fn toggle_explorer_profile(
        &mut self,
        target: Target,
        choice: &Choice,
        cx: &mut Context<Self>,
    ) {
        let result = (|| -> anyhow::Result<Preferences> {
            use std::io::Write;

            let path = explorer_menu::path()
                .ok_or_else(|| anyhow::anyhow!("The roaming app data folder is unavailable."))?;
            let directory = path
                .parent()
                .ok_or_else(|| anyhow::anyhow!("The profile settings folder is unavailable."))?;
            std::fs::create_dir_all(directory)?;
            let lock = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(directory.join("explorer-menu.lock"))?;
            lock.lock()?;
            let mut preferences = explorer_menu::load(&path)?;
            let choices = preferences.choices_mut(target);
            if choices.iter().any(|item| item.id == choice.id) {
                choices.retain(|item| item.id != choice.id);
            } else {
                choices.push(choice.clone());
            }
            let mut temporary = tempfile::NamedTempFile::new_in(directory)?;
            serde_json::to_writer_pretty(&mut temporary, &preferences)?;
            temporary.flush()?;
            temporary.persist(&path)?;
            Ok(preferences)
        })();
        match result {
            Ok(preferences) => {
                self.explorer_integration.profiles = preferences;
                explorer_integration::notify_shell_menu();
            }
            Err(error) => self.show_update_toast(
                format!("Could not save Explorer profiles. {error}"),
                false,
                cx,
            ),
        }
        cx.notify();
    }

    pub(crate) fn manage_explorer_integration(&mut self, action: Action, cx: &mut Context<Self>) {
        if self.explorer_integration.busy {
            return;
        }
        self.explorer_integration.busy = true;
        if !matches!(action, Action::Status) {
            self.explorer_integration.error = None;
        }
        cx.notify();
        cx.spawn(async move |this, cx| {
            let (status, error) = smol::unblock(move || match explorer_integration::run(action) {
                Ok(status) if !matches!(action, Action::Refresh) => (Some(status), None),
                Ok(_) => match explorer_integration::run(Action::Status) {
                    Ok(status) => (Some(status), None),
                    Err(error) => (None, Some(error)),
                },
                Err(error) => (explorer_integration::run(Action::Status).ok(), Some(error)),
            })
            .await;
            let _ = this.update(cx, |view, cx| {
                let integration = &mut view.explorer_integration;
                integration.busy = false;
                integration.status = status.or(integration.status);
                if let Some(error) = error {
                    integration.error = Some(error);
                }
                cx.notify();
            });
        })
        .detach();
    }
}
