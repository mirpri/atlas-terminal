use std::fs::File;
use std::io::Write;
use std::path::PathBuf;

use gpui::Global;
use serde::{Deserialize, Serialize};

use crate::theme::ThemeRegistry;
use crate::workspace::SplitAxis;

use super::{Command, PaletteAction, PaletteItem};

const HISTORY_LIMIT: usize = 50;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum HistoryKey {
    Command(Command),
    LaunchProfile(String),
    SplitProfile(SplitAxis, String),
    RescanEnvironment,
    ManageProfiles,
    SelectTheme(String),
}

impl HistoryKey {
    pub(super) fn for_action(action: &PaletteAction, registry: &ThemeRegistry) -> Option<Self> {
        Some(match action {
            PaletteAction::Command(command) => Self::Command(*command),
            PaletteAction::LaunchProfile(profile) => {
                Self::LaunchProfile(profile.to_serialized_id())
            }
            PaletteAction::SplitProfile(axis, profile) => {
                Self::SplitProfile(*axis, profile.to_serialized_id())
            }
            PaletteAction::RescanEnvironment => Self::RescanEnvironment,
            PaletteAction::ManageProfiles => Self::ManageProfiles,
            PaletteAction::SelectTheme(index) => {
                Self::SelectTheme(registry.presets().get(*index)?.id.clone())
            }
            PaletteAction::OpenUrl(_) | PaletteAction::OpenRecentDirectory(_) => return None,
        })
    }
}

pub(super) struct PaletteHistory(Vec<HistoryKey>);

impl Global for PaletteHistory {}

impl Default for PaletteHistory {
    fn default() -> Self {
        let mut entries: Vec<_> = File::open(Self::path())
            .ok()
            .and_then(|file| serde_json::from_reader(file).ok())
            .unwrap_or_default();
        entries.truncate(HISTORY_LIMIT);
        Self(entries)
    }
}

impl PaletteHistory {
    fn path() -> PathBuf {
        crate::user_data_dir().join("palette-history.json")
    }

    pub(super) fn entries(&self) -> &[HistoryKey] {
        &self.0
    }

    fn promote(&mut self, key: HistoryKey) -> bool {
        if self.0.first() == Some(&key) {
            return false;
        }
        self.0.retain(|entry| entry != &key);
        self.0.insert(0, key);
        self.0.truncate(HISTORY_LIMIT);
        true
    }

    pub(super) fn record(&mut self, key: HistoryKey) {
        if !self.promote(key) {
            return;
        }
        let result = (|| -> anyhow::Result<()> {
            let path = Self::path();
            let directory = path
                .parent()
                .expect("palette history lives under the user data directory");
            std::fs::create_dir_all(directory)?;
            let mut temporary = tempfile::NamedTempFile::new_in(directory)?;
            serde_json::to_writer(&mut temporary, &self.0)?;
            temporary.flush()?;
            temporary.persist(path)?;
            Ok(())
        })();
        if let Err(error) = result {
            crate::log_line(&format!("palette history: {error:#}"));
        }
    }
}

pub(super) fn sort_by_recency(
    items: &mut [PaletteItem],
    history: &[HistoryKey],
    registry: &ThemeRegistry,
) {
    if history.is_empty() {
        return;
    }
    items.sort_by_cached_key(|item| {
        HistoryKey::for_action(&item.action, registry)
            .and_then(|key| history.iter().position(|recent| *recent == key))
            .unwrap_or(usize::MAX)
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::palette::PaletteCategory;

    #[test]
    fn repeated_commands_move_to_the_front_and_keep_unused_catalog_order() {
        let first = Command::NewWindow;
        let second = Command::OpenSettings;
        let mut history = PaletteHistory(Vec::new());
        history.promote(HistoryKey::Command(first));
        history.promote(HistoryKey::Command(second));
        history.promote(HistoryKey::Command(first));
        assert_eq!(
            history.entries(),
            [HistoryKey::Command(first), HistoryKey::Command(second)]
        );

        let mut items =
            [Command::NextTab, second, Command::NewTabWsl, first].map(|command| PaletteItem {
                action: PaletteAction::Command(command),
                category: PaletteCategory::Commands,
                icon: "",
                title: String::new(),
                subtitle: String::new(),
                shortcut_or_badge: String::new(),
            });
        sort_by_recency(&mut items, history.entries(), &ThemeRegistry::standard());
        assert_eq!(
            items.map(|item| item.action),
            [first, second, Command::NextTab, Command::NewTabWsl].map(PaletteAction::Command)
        );
    }
}
