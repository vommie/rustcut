//! A dialog window belongs to the window it was opened from: the window manager then keeps the dialog above its parent
//! (and only above it, not above other programs), places it on the parent and leaves it out of the task bar. winit
//! 0.30 has no such hint, so it is given here:
//!
//! - **X11** (taken over from RustView's `viewer/x11/dialog_hints.rs` with the color picker, P8): ICCCM
//!   `WM_TRANSIENT_FOR` names the parent and EWMH `_NET_WM_WINDOW_TYPE_DIALOG` says what the window is (`x11rb`).
//! - **Native Wayland** (0.0.131): `xdg_toplevel.set_parent` through `rustcut-wayland`; the compositor places the
//!   dialog over its parent itself (no program places windows there).

use std::ffi::c_void;
use std::ptr::NonNull;

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use slint::winit_030::WinitWindowAccessor as _;
use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _, PropMode};
use x11rb::wrapper::ConnectionExt as _;

/// A window as the window system knows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Native {
    /// The X11 window id.
    X11(u32),
    /// The window's `xdg_toplevel` (valid while the window is shown; a hidden window gets a new one when shown again).
    Wayland(NonNull<c_void>),
}

/// The window system's handle of a Slint window (`None` before the window exists).
pub fn native(window: &slint::Window) -> Option<Native> {
    if let Some(xid) = xid(window) {
        return Some(Native::X11(xid));
    }
    window
        .with_winit_window(slint::winit_030::winit::platform::wayland::WindowExtWayland::xdg_toplevel)
        .flatten()
        .map(Native::Wayland)
}

/// Makes `dialog` a dialog of `parent`, before it is mapped (see [`set_x11_parent`]). Returns whether it was set.
pub fn set_parent(dialog: &slint::Window, parent: Native) -> bool {
    match (native(dialog), parent) {
        (Some(Native::X11(dialog)), Native::X11(parent)) => set_x11_parent(dialog, parent),
        (Some(Native::Wayland(toplevel)), Native::Wayland(parent)) => {
            let set = rustcut_wayland::set_parent(&dialog.window_handle(), toplevel, Some(parent));
            tracing::debug!(set, "[Desktop] Dialog parent set (Wayland)");
            set
        }
        _ => false,
    }
}

/// The X11 window of a Slint window (`None` on Wayland or before the window exists).
pub fn xid(window: &slint::Window) -> Option<u32> {
    let handle = window.window_handle();
    let raw = handle.window_handle().ok()?.as_raw();
    let xid = match raw {
        RawWindowHandle::Xlib(h) => u32::try_from(h.window).ok()?,
        RawWindowHandle::Xcb(h) => h.window.get(),
        _ => return None,
    };
    (xid != 0).then_some(xid)
}

/// Makes `dialog` a dialog of `parent`. The window manager reads these properties when the dialog is mapped, so they are
/// written before it is shown (a hidden dialog is managed anew when it is shown again). Waits until the X server has
/// them, so winit's map request on its own connection cannot overtake them. Returns whether they were written.
fn set_x11_parent(dialog: u32, parent: u32) -> bool {
    let Ok((conn, _screen)) = x11rb::connect(None) else {
        tracing::debug!("[Desktop] No X11 connection; the dialog has no parent window");
        return false;
    };
    let atom = |name: &str| {
        conn.intern_atom(false, name.as_bytes())
            .ok()?
            .reply()
            .ok()
            .map(|r| r.atom)
    };
    let (Some(window_type), Some(dialog_type)) = (atom("_NET_WM_WINDOW_TYPE"), atom("_NET_WM_WINDOW_TYPE_DIALOG"))
    else {
        return false;
    };
    let written = conn
        .change_property32(
            PropMode::REPLACE,
            dialog,
            AtomEnum::WM_TRANSIENT_FOR,
            AtomEnum::WINDOW,
            &[parent],
        )
        .is_ok()
        && conn
            .change_property32(PropMode::REPLACE, dialog, window_type, AtomEnum::ATOM, &[dialog_type])
            .is_ok();
    // A round trip: the properties are there before this returns.
    let synced = conn.get_input_focus().ok().and_then(|c| c.reply().ok()).is_some();
    let _ = conn.flush();
    tracing::debug!(
        dialog,
        parent,
        written,
        synced,
        "[Desktop] Dialog parent written before the dialog is mapped"
    );
    written && synced
}

/// Makes `dialog` a dialog of `parent` as soon as Slint has made its window, before it is mapped the first time (a
/// rendering notifier; later showings find the properties in place). For a dialog whose parent never changes (the tag
/// filter window); the color picker, opened from several windows, writes its parent per opening.
pub fn parent_when_set_up<D, P>(dialog: &D, parent: &P)
where
    D: slint::ComponentHandle + 'static,
    P: slint::ComponentHandle + 'static,
{
    let (dialog_weak, parent_weak) = (dialog.as_weak(), parent.as_weak());
    let installed = dialog.window().set_rendering_notifier(move |state, _| {
        if matches!(state, slint::RenderingState::RenderingSetup)
            && let (Some(dialog), Some(parent)) = (dialog_weak.upgrade(), parent_weak.upgrade())
            && let Some(parent) = native(parent.window())
        {
            set_parent(dialog.window(), parent);
        }
    });
    if let Err(e) = installed {
        tracing::warn!(error = ?e, "[Desktop] No rendering notifier: the dialog has no parent window");
    }
}

/// Puts `window` in the middle of `parent` (physical pixels, as both report them). Only on X11: a Wayland compositor
/// places a dialog over its parent itself.
pub fn center_over(window: &slint::Window, parent: &slint::Window) {
    use az::SaturatingAs as _;
    if !crate::app::window::positions_work() {
        return;
    }
    let (parent_pos, parent_size) = (parent.position(), parent.size());
    let size = window.size();
    let x = parent_pos.x + (parent_size.width.saturating_as::<i32>() - size.width.saturating_as::<i32>()) / 2;
    let y = parent_pos.y + (parent_size.height.saturating_as::<i32>() - size.height.saturating_as::<i32>()) / 2;
    window.set_position(slint::PhysicalPosition::new(x, y));
}
