//! The window system RustCut runs on, chosen once before the first window exists: native Wayland in a Wayland session,
//! X11 otherwise (an X11 session, or XWayland when asked for). winit alone would take Wayland whenever
//! `WAYLAND_DISPLAY` is set; RustCut forces its choice through winit's event loop builder, so the programs it starts
//! still see the session as it is.
//!
//! The order: the variable `RUSTCUT_WINDOW_SYSTEM` (`auto`, `wayland`, `x11`; for a test or a terminal start), then
//! Settings > Desktop Integration > Window system, then the session.

use std::sync::OnceLock;

use rustcut_core::settings::WindowSystemChoice;
use slint::winit_030::SlintEvent;
use slint::winit_030::winit::event_loop::EventLoop;
use slint::winit_030::winit::platform::wayland::EventLoopBuilderExtWayland as _;
use slint::winit_030::winit::platform::x11::EventLoopBuilderExtX11 as _;

/// The variable that overrides the setting.
pub const VARIABLE: &str = "RUSTCUT_WINDOW_SYSTEM";

/// What the windows are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowSystem {
    Wayland,
    X11,
}

impl WindowSystem {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Wayland => "Wayland",
            Self::X11 => "X11",
        }
    }
}

/// What the choice reads from the environment.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionEnv {
    /// `WAYLAND_DISPLAY` or `WAYLAND_SOCKET` is set.
    pub wayland: bool,
    /// `DISPLAY` is set (an X11 session, or XWayland in a Wayland session).
    pub x11: bool,
    /// The value of [`VARIABLE`].
    pub request: Option<String>,
}

impl SessionEnv {
    pub fn read() -> Self {
        let set = |name: &str| std::env::var_os(name).is_some_and(|v| !v.is_empty());
        Self {
            wayland: set("WAYLAND_DISPLAY") || set("WAYLAND_SOCKET"),
            x11: set("DISPLAY"),
            request: std::env::var(VARIABLE).ok(),
        }
    }
}

/// The result and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    pub system: WindowSystem,
    /// What asked for it: "session", "setting" or the variable.
    pub source: &'static str,
    /// A request that could not be followed (unknown value, no such display), for the log.
    pub ignored: Option<String>,
}

/// Picks the window system (pure; [`decide`] reads the environment).
pub fn choose(env: &SessionEnv, setting: WindowSystemChoice) -> Decision {
    let session = if env.wayland || !env.x11 {
        WindowSystem::Wayland
    } else {
        WindowSystem::X11
    };
    let available = |s: WindowSystem| match s {
        WindowSystem::Wayland => env.wayland,
        WindowSystem::X11 => env.x11,
    };
    let mut ignored = None;
    let from_variable = match env
        .request
        .as_deref()
        .map(str::trim)
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        None | Some("" | "auto") => None,
        Some("wayland") => Some(WindowSystem::Wayland),
        Some("x11" | "xwayland") => Some(WindowSystem::X11),
        Some(other) => {
            ignored = Some(format!("{VARIABLE}={other} is unknown (known: auto, wayland, x11)"));
            None
        }
    };
    let (wanted, source) = match (from_variable, setting) {
        (Some(s), _) => (Some(s), VARIABLE),
        (None, WindowSystemChoice::Wayland) => (Some(WindowSystem::Wayland), "setting"),
        (None, WindowSystemChoice::X11) => (Some(WindowSystem::X11), "setting"),
        (None, WindowSystemChoice::Auto) => (None, "session"),
    };
    match wanted {
        Some(s) if available(s) => Decision {
            system: s,
            source,
            ignored,
        },
        Some(s) => Decision {
            system: session,
            source: "session",
            ignored: Some(format!(
                "{} was asked for ({source}), but the session has no {} display",
                s.label(),
                s.label()
            )),
        },
        None => Decision {
            system: session,
            source: "session",
            ignored,
        },
    }
}

static CHOSEN: OnceLock<WindowSystem> = OnceLock::new();

/// Chooses once (logged) and keeps the result for [`current`].
pub fn decide(setting: WindowSystemChoice) -> WindowSystem {
    *CHOSEN.get_or_init(|| {
        let decision = choose(&SessionEnv::read(), setting);
        if let Some(note) = &decision.ignored {
            tracing::warn!(note = %note, "[App] Window system request ignored");
        }
        tracing::info!(
            window_system = decision.system.label(),
            source = decision.source,
            "[App] Window system chosen"
        );
        decision.system
    })
}

/// The window system chosen at startup (before that: the session's own answer).
pub fn current() -> WindowSystem {
    CHOSEN
        .get()
        .copied()
        .unwrap_or_else(|| choose(&SessionEnv::read(), WindowSystemChoice::Auto).system)
}

/// Makes Slint's winit backend open the chosen window system.
pub fn apply(selector: slint::BackendSelector, system: WindowSystem) -> slint::BackendSelector {
    let mut event_loop = EventLoop::<SlintEvent>::with_user_event();
    match system {
        WindowSystem::Wayland => {
            event_loop.with_wayland();
        }
        WindowSystem::X11 => {
            event_loop.with_x11();
        }
    }
    selector.with_winit_event_loop_builder(event_loop)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(wayland: bool, x11: bool, request: Option<&str>) -> SessionEnv {
        SessionEnv {
            wayland,
            x11,
            request: request.map(str::to_owned),
        }
    }

    #[test]
    fn the_session_decides_by_default() {
        let auto = WindowSystemChoice::Auto;
        assert_eq!(choose(&env(true, true, None), auto).system, WindowSystem::Wayland);
        assert_eq!(choose(&env(false, true, None), auto).system, WindowSystem::X11);
        assert_eq!(choose(&env(true, false, None), auto).system, WindowSystem::Wayland);
    }

    #[test]
    fn the_setting_asks_for_xwayland_in_a_wayland_session() {
        let d = choose(&env(true, true, None), WindowSystemChoice::X11);
        assert_eq!((d.system, d.source, d.ignored), (WindowSystem::X11, "setting", None));
    }

    #[test]
    fn the_variable_wins_over_the_setting() {
        let d = choose(&env(true, true, Some(" X11 ")), WindowSystemChoice::Wayland);
        assert_eq!((d.system, d.source), (WindowSystem::X11, VARIABLE));
        let d = choose(&env(true, true, Some("wayland")), WindowSystemChoice::X11);
        assert_eq!(d.system, WindowSystem::Wayland);
        let d = choose(&env(true, true, Some("auto")), WindowSystemChoice::X11);
        assert_eq!((d.system, d.source), (WindowSystem::X11, "setting"));
    }

    #[test]
    fn requests_the_session_cannot_serve_fall_back() {
        let d = choose(&env(false, true, Some("wayland")), WindowSystemChoice::Auto);
        assert_eq!(d.system, WindowSystem::X11);
        assert!(d.ignored.is_some());
        let d = choose(&env(true, false, None), WindowSystemChoice::X11);
        assert_eq!(d.system, WindowSystem::Wayland);
        assert!(d.ignored.is_some());
    }

    #[test]
    fn unknown_values_are_reported_and_ignored() {
        let d = choose(&env(true, true, Some("mir")), WindowSystemChoice::Auto);
        assert_eq!(d.system, WindowSystem::Wayland);
        assert!(d.ignored.as_deref().is_some_and(|n| n.contains("mir")));
    }
}
