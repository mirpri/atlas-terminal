//! Menu configuration shared by Atlas and the Explorer command DLL.

use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const PROFILE_ARGUMENT: &str = "--explorer-profile";
pub const DEFAULT_PROFILE_ID: &str = ":default";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Files,
    Folders,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
    pub id: String,
    pub title: String,
}

impl Default for Choice {
    fn default() -> Self {
        Self {
            id: DEFAULT_PROFILE_ID.into(),
            title: "Atlas+".into(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    pub files: Vec<Choice>,
    pub folders: Vec<Choice>,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            files: Vec::new(),
            folders: vec![Choice::default()],
        }
    }
}

impl Preferences {
    pub fn choices(&self, target: Target) -> &[Choice] {
        match target {
            Target::Files => &self.files,
            Target::Folders => &self.folders,
        }
    }

    #[allow(dead_code)] // The Explorer DLL only reads the configuration.
    pub fn choices_mut(&mut self, target: Target) -> &mut Vec<Choice> {
        match target {
            Target::Files => &mut self.files,
            Target::Folders => &mut self.folders,
        }
    }
}

pub fn path() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|root| {
        PathBuf::from(root)
            .join("AtlasTerminal")
            .join("explorer-menu.json")
    })
}

pub fn load(path: &Path) -> io::Result<Preferences> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Preferences::default()),
        Err(error) => Err(error),
    }
}
