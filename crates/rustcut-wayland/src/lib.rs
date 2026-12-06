//! RustCut on native Wayland: what winit 0.30 (Slint's backend) leaves out there.
//!
//! - **File drops.** winit's Wayland backend has no drag and drop, so a file dragged from Dolphin never reached a
//!   native Wayland window. [`watch_drops`] listens on `wl_data_device` for the window and hands the dragged
//!   `text/uri-list` to a sink as [`DropEvent`]s.
//! - **Activation.** winit's `focus_window` does nothing on Wayland. [`activate`] asks the compositor through
//!   `xdg-activation-v1`, with a token another program passed (a second start, a launcher) or one requested for the
//!   window itself.
//!
//! - **Dialogs.** winit has no parent window for a dialog. [`set_parent`] sends `xdg_toplevel.set_parent`, so the
//!   compositor keeps the dialog above its parent window, places it there and leaves it out of the task bar.
//!
//! All of them run on the `wl_display` winit already holds (a surface only exists on its own connection), with an event
//! queue and a thread of their own, through smithay-client-toolkit. On X11 every function returns `false` and does
//! nothing: winit's own XDND and `_NET_ACTIVE_WINDOW` serve there.

mod uri_list;
mod worker;

use std::ffi::c_void;
use std::path::PathBuf;
use std::ptr::NonNull;

use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};

pub use uri_list::{URI_LIST, parse as parse_uri_list};

/// What a drag of files over a watched window does. Events of one window arrive in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DropEvent {
    /// Files are dragged over the window. `paths` is empty when the source did not hand the list out before the drop.
    Entered { paths: Vec<PathBuf> },
    /// The drag left the window or was canceled.
    Left,
    /// The files were dropped on the window (folders included, in the source's order).
    Dropped { paths: Vec<PathBuf> },
}

/// Receives a window's drop events, on the Wayland thread (hand them to the UI thread yourself).
pub type DropSink = Box<dyn Fn(DropEvent) + Send + Sync>;

/// The raw pointers of a native Wayland window, `None` for X11 and anything else.
fn wayland_handles(window: &(impl HasWindowHandle + HasDisplayHandle)) -> Option<worker::Handles> {
    let surface = match window.window_handle().ok()?.as_raw() {
        RawWindowHandle::Wayland(h) => h.surface,
        _ => return None,
    };
    let display = match window.display_handle().ok()?.as_raw() {
        RawDisplayHandle::Wayland(h) => h.display,
        _ => return None,
    };
    Some(worker::Handles { display, surface })
}

/// Whether the window is a native Wayland window (not X11, not XWayland).
pub fn is_wayland(window: &impl HasWindowHandle) -> bool {
    window
        .window_handle()
        .is_ok_and(|h| matches!(h.as_raw(), RawWindowHandle::Wayland(_)))
}

/// The key [`watch_drops`] knows the window's current surface by (`None` on X11). A window that is hidden and shown
/// again gets a new surface on Wayland, so the key changes and the window must be watched again.
pub fn surface_key(window: &impl HasWindowHandle) -> Option<usize> {
    match window.window_handle().ok()?.as_raw() {
        RawWindowHandle::Wayland(h) => Some(h.surface.as_ptr().addr()),
        _ => None,
    }
}

/// Starts handing file drags over `window` to `sink` (a second call for the same window replaces the sink). `false`
/// when the window is no native Wayland window or the connection lacks drag and drop.
pub fn watch_drops(window: &(impl HasWindowHandle + HasDisplayHandle), sink: DropSink) -> bool {
    let Some(handles) = wayland_handles(window) else {
        return false;
    };
    worker::get(handles.display).is_some_and(|w| {
        w.watch(handles.surface, sink);
        true
    })
}

/// Stops handing file drags over `window` (before its surface goes away).
pub fn unwatch_drops(window: &(impl HasWindowHandle + HasDisplayHandle)) {
    if let Some(handles) = wayland_handles(window)
        && let Some(w) = worker::get(handles.display)
    {
        w.unwatch(handles.surface);
    }
}

pub use worker::TokenSink;

/// Sets up the Wayland helpers for `window` now (cheap after the first call). Call it as soon as the window shows:
/// a token request needs the serial of a click or key press the helpers have seen. `false` on X11.
pub fn prepare(window: &(impl HasWindowHandle + HasDisplayHandle)) -> bool {
    wayland_handles(window).is_some_and(|handles| worker::get(handles.display).is_some())
}

/// Requests an xdg-activation token for `window` to hand to another program (which activates its own window with
/// it, e.g. through a socket); `done` gets the token on the Wayland thread. The request carries the serial of the
/// user's last click or key press in this program, as KWin wants. `false` when the window is no native Wayland window
/// or the compositor lacks `xdg-activation-v1` (then `done` is never called).
pub fn request_token(window: &(impl HasWindowHandle + HasDisplayHandle), done: TokenSink) -> bool {
    let Some(handles) = wayland_handles(window) else {
        return false;
    };
    worker::get(handles.display).is_some_and(|w| w.request_token(handles.surface, done))
}

/// Asks the compositor to raise and focus `window`. With `token` (an `XDG_ACTIVATION_TOKEN` another program passed)
/// the compositor usually obeys; without one RustCut requests a token for itself, and a compositor that prevents
/// focus stealing may only mark the window as wanting attention. `false` when the window is no native Wayland window
/// or the compositor lacks `xdg-activation-v1`.
pub fn activate(window: &(impl HasWindowHandle + HasDisplayHandle), token: Option<String>) -> bool {
    let Some(handles) = wayland_handles(window) else {
        return false;
    };
    worker::get(handles.display).is_some_and(|w| w.activate(handles.surface, token))
}

/// Makes `dialog` a dialog of `parent` (`xdg_toplevel.set_parent`; `None`: of no window). The toplevels are the raw
/// `xdg_toplevel` pointers winit's `WindowExtWayland::xdg_toplevel` gives; `display` is a window on the same
/// connection. Sent before the dialog's first frame, it also lets the compositor place the dialog over its parent.
/// `false` when `display` is no native Wayland window or a pointer is no live toplevel.
pub fn set_parent(display: &impl HasDisplayHandle, dialog: NonNull<c_void>, parent: Option<NonNull<c_void>>) -> bool {
    let Some(raw) = display.display_handle().ok().and_then(|h| match h.as_raw() {
        RawDisplayHandle::Wayland(h) => Some(h.display),
        _ => None,
    }) else {
        return false;
    };
    worker::get(raw).is_some_and(|w| w.set_parent(dialog, parent))
}
