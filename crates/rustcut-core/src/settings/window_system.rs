//! Settings > Desktop Integration > Window System (0.0.130): native Wayland in a Wayland session, or X11 through
//! XWayland there. Read once at startup; `RUSTCUT_WINDOW_SYSTEM` (`auto`, `wayland`, `x11`) wins over it.

use serde::{Deserialize, Serialize};

/// `desktop.window_system` in `config.toml`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowSystemChoice {
    /// What the session is: native Wayland in a Wayland session, X11 in an X11 session.
    #[default]
    Auto,
    /// Native Wayland (falls back to X11 without a Wayland display).
    Wayland,
    /// X11, through XWayland in a Wayland session.
    X11,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Settings;

    #[test]
    fn a_file_without_it_follows_the_session() {
        let old = "version = 1\n[desktop]\ninhibit_sleep = false\n";
        let s: Settings = toml::from_str(old).expect("old file loads");
        assert_eq!(s.desktop.window_system, WindowSystemChoice::Auto);
        assert!(!s.desktop.inhibit_sleep);
    }

    #[test]
    fn the_stored_names_and_a_typo() {
        let s: Settings = toml::from_str("[desktop]\nwindow_system = \"x11\"\n").expect("loads");
        assert_eq!(s.desktop.window_system, WindowSystemChoice::X11);
        let s: Settings = toml::from_str("[desktop]\nwindow_system = \"mir\"\ninhibit_sleep = false\n").expect("loads");
        assert_eq!(s.desktop.window_system, WindowSystemChoice::Auto);
        assert!(!s.desktop.inhibit_sleep);
    }
}
