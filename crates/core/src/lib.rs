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
    /// The working directory, or the program's folder when it has no assets (a release opened
    /// from a file manager starts elsewhere). The program then works from there.
    pub fn from_cwd() -> Self {
        let cwd = std::env::current_dir().unwrap_or_default();
        let exe = std::env::current_exe().ok().and_then(|e| e.parent().map(PathBuf::from));
        let root = match exe {
            Some(dir) if !cwd.join("assets").is_dir() && dir.join("assets").is_dir() => dir,
            _ => cwd,
        };
        let _ = std::env::set_current_dir(&root);
        Paths { root }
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
