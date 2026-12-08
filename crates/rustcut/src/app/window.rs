//! The main window's platform side: the Slint backend (winit + OpenGL), the window class, the geometry that is restored
//! at startup and captured at quit, and the window title.

use std::path::Path;

use az::CheckedAs as _;
use rustcut_core::app_identity::{APP_ID, APP_NAME};
use rustcut_core::settings::WindowState;
use slint::ComponentHandle as _;
use slint::winit_030::WinitWindowAccessor as _;
use slint::winit_030::winit::window::WindowAttributes;

use crate::MainWindow;
use crate::desktop::{activation, window_system};
use rustcut_core::settings::WindowSystemChoice;

/// Selects winit with an OpenGL renderer: the player draws libmpv's frames into a GL texture on Slint's context (ADR-2).
/// Without OpenGL the default backend is used, so the window still opens (the player then reports that it cannot render).
/// winit opens the window system `desktop::window_system` chose (native Wayland or X11, 0.0.130).
pub fn select_backend(setting: WindowSystemChoice) -> Result<(), slint::PlatformError> {
    let system = window_system::decide(setting);
    activation::keep_startup_token();
    let selector = slint::BackendSelector::new()
        .backend_name("winit".into())
        .require_opengl()
        .with_winit_window_attributes_hook(window_attributes);
    match window_system::apply(selector, system).select() {
        Ok(()) => {
            tracing::info!(
                window_system = system.label(),
                "[App] Backend winit with OpenGL selected"
            );
        }
        Err(e) => {
            tracing::warn!(error = %e, "[App] OpenGL is not available; falling back to the default backend");
            window_system::apply(
                slint::BackendSelector::new().with_winit_window_attributes_hook(window_attributes),
                system,
            )
            .select()?;
        }
    }
    // The app id for every window Slint makes, also when it makes the main window again after it was hidden in the tray
    // (through the hook alone, that window got the executable's name as its Wayland app id, so KWin's rule and the
    // desktop file no longer matched it). Slint writes it like `with_window_class`: X11 instance "".
    if let Err(e) = slint::set_xdg_app_id(APP_ID) {
        tracing::debug!(error = %e, "[App] App id for Slint's windows not set");
    }
    Ok(())
}

/// Every window's attributes: the class, and for the first one the launcher's activation token.
fn window_attributes(attributes: WindowAttributes) -> WindowAttributes {
    activation::with_startup_token(with_window_class(attributes))
}

/// The window class: Wayland app id = app id, X11 `WM_CLASS` = ("", app id). The desktop file and the task manager match
/// on the app id. The X11 instance stays empty so KWin's rule for the native Wayland main window (complete class
/// "<executable> <app id>", `desktop::kwin`) never matches RustCut's X11 window, which places itself. One call sets
/// both: winit's X11 and Wayland `with_name` write the same fields.
fn with_window_class(attributes: WindowAttributes) -> WindowAttributes {
    use slint::winit_030::winit::platform::x11::WindowAttributesExtX11;
    WindowAttributesExtX11::with_name(attributes, APP_ID, "")
}

/// Size, position (X11; native Wayland: [`place`] once shown) and maximized state before the first frame. The window
/// manager may still place the window elsewhere.
pub fn restore(window: &MainWindow, state: &WindowState) {
    let w = window.window();
    tracing::debug!(
        width = state.width,
        height = state.height,
        x = ?state.x,
        y = ?state.y,
        maximized = state.maximized,
        "[App] Window restored"
    );
    w.set_size(slint::LogicalSize::new(state.width as f32, state.height as f32));
    if positions_work()
        && let (Some(x), Some(y)) = (state.x, state.y)
    {
        w.set_position(slint::PhysicalPosition::new(x, y));
    }
    if state.maximized {
        w.set_maximized(true);
    }
}

/// Native Wayland: KWin follows the window, shown right now, and keeps its place for the next one (`desktop::kwin`); a
/// window restored maximized gets its first restore at the saved place. Keep the returned helper until quit.
pub fn place(state: &WindowState, runtime: &tokio::runtime::Handle) -> Option<crate::desktop::kwin::MainPlace> {
    crate::desktop::kwin::place_main(runtime, state.x.zip(state.y))
}

/// Before `show()` of the window hidden in the tray. Slint's `hide()` destroys the winit window on native Wayland, and
/// `show()` builds it anew from the stored attributes: the last size (the maximized one, when it was hidden maximized)
/// and no maximized state, so it would come back unmaximized at the maximized size. It gets its normal size and place
/// again and its maximized state (Slint passes on only a change: `false` first).
pub fn before_reshow(window: &MainWindow, state: &WindowState) {
    window.window().set_maximized(false);
    restore(window, state);
}

/// After `show()` of the window hidden in the tray: the X11 place once more (X11 places a re-created window like a new
/// one) and the maximized state until the window has it. Keep the returned timer.
pub fn after_reshow(window: &MainWindow, state: &WindowState) -> Option<std::rc::Rc<slint::Timer>> {
    if positions_work()
        && !state.maximized
        && let (Some(x), Some(y)) = (state.x, state.y)
    {
        let weak = window.as_weak();
        slint::Timer::single_shot(MAXIMIZE_RETRY, move || {
            if let Some(main) = weak.upgrade() {
                main.window().set_position(slint::PhysicalPosition::new(x, y));
            }
        });
    }
    keep_maximized(window, state)
}

/// How often and how long a restored maximized state is asked for again after the window is shown.
const MAXIMIZE_RETRY: std::time::Duration = std::time::Duration::from_millis(40);
const MAXIMIZE_TRIES: u32 = 35;

/// A maximized state asked for before the window exists does not survive on X11 (KWin maps the window at its
/// restored size; checked 2026-10-27, the user's question): after `show` it is asked for again until the window
/// reports it (RustView does the same). The returned timer must be kept; it stops itself.
pub fn keep_maximized(window: &MainWindow, state: &WindowState) -> Option<std::rc::Rc<slint::Timer>> {
    if !state.maximized {
        return None;
    }
    let timer = std::rc::Rc::new(slint::Timer::default());
    let own = std::rc::Rc::downgrade(&timer);
    let weak = window.as_weak();
    let tries = std::cell::Cell::new(0_u32);
    timer.start(slint::TimerMode::Repeated, MAXIMIZE_RETRY, move || {
        let stop = || {
            if let Some(t) = own.upgrade() {
                t.stop();
            }
        };
        let Some(main) = weak.upgrade() else {
            stop();
            return;
        };
        let n = tries.get().saturating_add(1);
        tries.set(n);
        // Slint's own `is_maximized` is the state it was asked for, and it forwards a request only once: ask winit.
        let maximized = main
            .window()
            .with_winit_window(|w| {
                let now = w.is_maximized();
                if !now && n <= MAXIMIZE_TRIES {
                    w.set_maximized(true);
                }
                now
            })
            .unwrap_or(false);
        if maximized {
            tracing::info!(tries = n, "[App] Window maximized as restored");
            stop();
        } else if n > MAXIMIZE_TRIES {
            tracing::warn!("[App] The window manager did not maximize the restored window");
            stop();
        }
    });
    Some(timer)
}

/// The window's geometry while it is still shown (at quit, before the event loop ends; when it goes to the tray). A
/// maximized or minimized window keeps its last normal size; its position is the normal place KWin reported last
/// (native Wayland), also when it was moved to another output while maximized.
pub fn capture(window: &MainWindow, state: &mut WindowState, runtime: &tokio::runtime::Handle) {
    let w = window.window();
    let maximized = w.is_maximized();
    state.maximized = maximized;
    let reported = crate::desktop::kwin::reported();
    if maximized || w.is_minimized() || w.is_fullscreen() {
        if let Some((x, y)) = reported {
            state.x = Some(x);
            state.y = Some(y);
        }
        return;
    }
    let size = w.size().to_logical(w.scale_factor());
    state.width = to_dimension(size.width, state.width);
    state.height = to_dimension(size.height, state.height);
    // Native Wayland: KWin says it (winit reads 0,0 there); without KWin the stored one stays.
    if let Some((x, y)) = reported.or_else(|| crate::desktop::kwin::position_of(w, runtime)) {
        state.x = Some(x);
        state.y = Some(y);
    }
}

/// Whether winit can place windows and read their position (X11, also XWayland; not native Wayland, where KWin helps).
pub fn positions_work() -> bool {
    window_system::current() == window_system::WindowSystem::X11
}

/// A logical size as whole pixels; `fallback` for values that are not a sensible size.
pub fn to_dimension(value: f32, fallback: u32) -> u32 {
    value
        .round()
        .checked_as::<u32>()
        .filter(|px| (1..=65_535).contains(px))
        .unwrap_or(fallback)
}

/// "<file> (<folder>) - RustCut", or the app name without a file (PyCutRv's title).
pub fn title(file: Option<&Path>) -> String {
    let Some(file) = file else {
        return APP_NAME.to_owned();
    };
    let name = file
        .file_name()
        .map_or_else(|| file.to_string_lossy(), |n| n.to_string_lossy());
    match file.parent().filter(|p| !p.as_os_str().is_empty()) {
        Some(folder) => format!("{name} ({}) - {APP_NAME}", folder.display()),
        None => format!("{name} - {APP_NAME}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_title_names_the_file_and_its_folder() {
        assert_eq!(title(None), "RustCut");
        assert_eq!(
            title(Some(Path::new("/media/Ärger über Größe [test] (1).mp4"))),
            "Ärger über Größe [test] (1).mp4 (/media) - RustCut"
        );
        assert_eq!(title(Some(Path::new("clip.mkv"))), "clip.mkv - RustCut");
        assert_eq!(title(Some(Path::new("/clip.mkv"))), "clip.mkv (/) - RustCut");
    }

    #[test]
    fn odd_sizes_fall_back() {
        assert_eq!(to_dimension(1279.6, 5), 1280);
        assert_eq!(to_dimension(-3.0, 5), 5);
        assert_eq!(to_dimension(f32::NAN, 5), 5);
        assert_eq!(to_dimension(1e9, 5), 5);
    }
}
