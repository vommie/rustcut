//! The places where RustCut takes Wayland objects winit created: its `wl_display`, a window's `wl_surface` and its
//! `xdg_toplevel`.
#![allow(
    unsafe_code,
    reason = "adopts the wl_display, wl_surface and xdg_toplevel pointers winit hands out"
)]

use std::ffi::c_void;
use std::ptr::NonNull;

use smithay_client_toolkit::reexports::client::backend::{Backend, ObjectId};
use smithay_client_toolkit::reexports::client::protocol::wl_surface::WlSurface;
use smithay_client_toolkit::reexports::client::{Connection, Proxy};
use smithay_client_toolkit::reexports::protocols::xdg::shell::client::xdg_toplevel::XdgToplevel;

/// A connection object on winit's `wl_display` (libwayland: the same socket, an event queue of our own).
pub fn connection(display: NonNull<c_void>) -> Connection {
    // SAFETY: `display` is the `wl_display` of winit's event loop, taken from a live window's display handle. Slint
    // keeps that event loop until the process exits and never disconnects the display before, and the connection made
    // here lives in a process-wide static that is never dropped earlier, so the pointer stays valid as long as it.
    let backend = unsafe { Backend::from_foreign_display(display.as_ptr().cast()) };
    Connection::from_backend(backend)
}

/// A proxy for a window's `wl_surface`. `None` when the pointer is no surface.
pub fn surface(conn: &Connection, ptr: NonNull<c_void>) -> Option<WlSurface> {
    // SAFETY: `ptr` is the `wl_surface` of a window whose handle the caller borrows right now, so the proxy is alive.
    // winit creates it through wayland-client (the same wayland-backend), so the id carries its "alive" flag: once
    // winit destroys the surface, requests through this proxy are refused instead of touching freed memory.
    let id = unsafe { ObjectId::from_ptr(WlSurface::interface(), ptr.as_ptr().cast()) }.ok()?;
    WlSurface::from_id(conn, id).ok()
}

/// A proxy for a window's `xdg_toplevel` (winit's `WindowExtWayland::xdg_toplevel`). `None` when the pointer is no
/// toplevel.
pub fn toplevel(conn: &Connection, ptr: NonNull<c_void>) -> Option<XdgToplevel> {
    // SAFETY: `ptr` is the `xdg_toplevel` of a window the caller borrows right now, so the proxy is alive. winit
    // creates it through wayland-client (the same wayland-backend), so the id carries its "alive" flag: once winit
    // destroys the toplevel, requests through this proxy are refused instead of touching freed memory.
    let id = unsafe { ObjectId::from_ptr(XdgToplevel::interface(), ptr.as_ptr().cast()) }.ok()?;
    XdgToplevel::from_id(conn, id).ok()
}

/// The key a surface is known by: its proxy's address (what raw-window-handle gives and an event's `id()` points to).
pub fn key_of_ptr(ptr: NonNull<c_void>) -> usize {
    ptr.as_ptr().addr()
}

/// The key of a surface an event names.
pub fn key_of(surface: &WlSurface) -> usize {
    surface.id().as_ptr().addr()
}
