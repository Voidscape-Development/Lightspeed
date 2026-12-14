//! Lightspeed's core: the program state, its deltas, and the settings.

pub mod countries;
pub mod diff;
pub mod json;
pub mod placement;
pub mod settings;
pub mod socials;
pub mod state;
pub mod terms;

pub use settings::Settings;
pub use state::{StateEvent, StateManager};

use std::path::PathBuf;

/// Where HyperDrive's folders are: the working directory, like HyperDrive.
pub struct Paths {
    pub root: PathBuf,
}

impl Paths {
    pub fn from_cwd() -> Self {
        Paths {
            root: std::env::current_dir().unwrap_or_default(),
        }
    }
    pub fn user_data(&self) -> PathBuf {
        self.root.join("user_data")
    }
    pub fn settings(&self) -> PathBuf {
        self.user_data().join("settings.json")
    }
    pub fn players_db(&self) -> PathBuf {
        self.user_data().join("players.db")
    }
    pub fn out(&self) -> PathBuf {
        self.root.join("out")
    }
    pub fn layout(&self) -> PathBuf {
        self.root.join("layout")
    }
    pub fn assets(&self) -> PathBuf {
        self.root.join("assets")
    }
}
