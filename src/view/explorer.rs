use gpui::Context;

use crate::explorer_integration::{self, Action, Status};

use super::AtlasView;

#[derive(Default)]
pub(crate) struct Integration {
    pub status: Option<Status>,
    pub busy: bool,
    pub error: Option<String>,
}

impl AtlasView {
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
