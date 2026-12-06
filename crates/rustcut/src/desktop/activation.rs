//! Bringing a window to the front on X11 and on native Wayland.
//!
//! X11: winit's request (`_NET_ACTIVE_WINDOW`, source 1), or the task bar's request for RustSearch's question
//! (`x11_front`, source 2). Wayland: no program may raise itself; it asks through xdg-activation with a token. A token
//! comes from the program that started RustCut or asked it for something (`XDG_ACTIVATION_TOKEN` of a second start, a
//! launcher, RustSearch), else RustCut requests one for its own window, which KWin grants at once while RustCut has the
//! focus and otherwise turns into "demands attention" on the task bar entry (`rustcut_wayland::activate`).

use std::sync::{Mutex, PoisonError};

use slint::winit_030::WinitWindowAccessor as _;
use slint::winit_030::winit::platform::startup_notify::WindowAttributesExtStartupNotify as _;
use slint::winit_030::winit::window::{ActivationToken, WindowAttributes};

/// The variables a launcher passes its token in (Wayland, X11 startup notification).
const TOKEN_VARIABLES: [&str; 2] = ["XDG_ACTIVATION_TOKEN", "DESKTOP_STARTUP_ID"];

/// The token this process was started with (read once, given to the first window).
static STARTUP_TOKEN: Mutex<Option<String>> = Mutex::new(None);

/// The token of this start: `XDG_ACTIVATION_TOKEN` or `DESKTOP_STARTUP_ID` (empty values do not count).
pub fn token_from_env() -> Option<String> {
    TOKEN_VARIABLES
        .iter()
        .filter_map(|name| std::env::var(name).ok())
        .map(|v| v.trim().to_owned())
        .find(|v| !v.is_empty())
}

/// Keeps this start's token for the first window (call before the backend makes it).
pub fn keep_startup_token() {
    let token = token_from_env();
    if token.is_some() {
        tracing::debug!("[Desktop] Started with an activation token");
    }
    *STARTUP_TOKEN.lock().unwrap_or_else(PoisonError::into_inner) = token;
}

/// The window attributes hook's part: the first window shows with the startup token (the launcher's busy cursor
/// ends, and on Wayland the compositor gives the new window the focus).
pub fn with_startup_token(attributes: WindowAttributes) -> WindowAttributes {
    let token = STARTUP_TOKEN.lock().unwrap_or_else(PoisonError::into_inner).take();
    match token {
        Some(token) => attributes.with_activation_token(ActivationToken::from_raw(token)),
        None => attributes,
    }
}

/// How an X11 window asks to come to the front.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum X11Raise {
    /// winit's application request (KWin may only mark the task bar entry while another program has the focus).
    Request,
    /// The task bar's request (RustCut asks about a file the user just clicked in another program).
    Pager,
}

/// Brings `window` to the front and un-minimizes it. `token`: an activation token another program passed.
pub fn raise(window: &slint::Window, token: Option<String>, x11: X11Raise) {
    let handle = window.window_handle();
    // On Wayland the compositor un-minimizes the window it activates (winit ignores `set_minimized(false)` there).
    if rustcut_wayland::is_wayland(&handle) {
        let passed = token.is_some();
        if rustcut_wayland::activate(&handle, token) {
            tracing::debug!(passed, "[Desktop] Window activation requested (Wayland)");
        } else {
            tracing::info!("[Desktop] The compositor cannot activate windows (no xdg-activation)");
        }
        return;
    }
    window.set_minimized(false);
    if x11 == X11Raise::Pager && super::x11_front::to_front(window) {
        return;
    }
    window.with_winit_window(slint::winit_030::winit::window::Window::focus_window);
}
