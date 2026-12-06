//! Files dragged onto a window from a file manager. On X11 winit reports them itself (`HoveredFile`,
//! `HoveredFileCancelled`, `DroppedFile`); on native Wayland winit 0.30 has no drag and drop, so
//! `rustcut_wayland::watch_drops` receives them and [`WaylandDrops`] hands them to the same handler as the very events
//! winit sends on X11. Every drop target keeps one code path for both window systems.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::{Rc, Weak};

use rustcut_wayland::DropEvent;
use slint::winit_030::winit::event::WindowEvent;

type Handler = dyn Fn(&WindowEvent);

thread_local! {
    /// The UI thread's handlers by watch key (the Wayland thread only knows the key).
    static HANDLERS: RefCell<HashMap<usize, Weak<Handler>>> = RefCell::new(HashMap::new());
}

/// Forwards one window's Wayland file drags to `handler` (UI thread).
pub struct WaylandDrops {
    handler: Rc<Handler>,
    /// The surface watched now (a window hidden to the tray gets a new one on Wayland).
    watched: Cell<Option<usize>>,
}

impl WaylandDrops {
    pub fn new(handler: impl Fn(&WindowEvent) + 'static) -> Self {
        Self {
            handler: Rc::new(handler),
            watched: Cell::new(None),
        }
    }

    /// Call from the window's winit event hook: watches the window's surface once it exists, again after it was made
    /// anew, and stops when the window is destroyed. Does nothing on X11.
    pub fn on_event(&self, window: &slint::Window, event: &WindowEvent) {
        match event {
            WindowEvent::Resized(_) | WindowEvent::Focused(_) | WindowEvent::ScaleFactorChanged { .. } => {
                self.watch(window);
            }
            WindowEvent::Destroyed => self.stop(window),
            _ => {}
        }
    }

    fn watch(&self, window: &slint::Window) {
        let handle = window.window_handle();
        let key = rustcut_wayland::surface_key(&handle);
        if key == self.watched.get() {
            return;
        }
        self.watched.set(key);
        let Some(key) = key else { return };
        HANDLERS.with(|h| h.borrow_mut().insert(key, Rc::downgrade(&self.handler)));
        let sink = Box::new(move |event: DropEvent| {
            if let Err(e) = slint::invoke_from_event_loop(move || deliver(key, &event)) {
                tracing::debug!(error = %e, "[Open] A drop event arrived after the event loop ended");
            }
        });
        if rustcut_wayland::watch_drops(&handle, sink) {
            tracing::debug!("[Open] The window takes file drops (Wayland)");
        }
    }

    fn stop(&self, window: &slint::Window) {
        if let Some(key) = self.watched.take() {
            rustcut_wayland::unwatch_drops(&window.window_handle());
            HANDLERS.with(|h| h.borrow_mut().remove(&key));
        }
    }
}

/// winit's events for one Wayland drop event, in the order winit sends them on X11.
pub fn winit_events(event: DropEvent) -> Vec<WindowEvent> {
    match event {
        // No list before the drop: one hovered file, so the window still shows that it takes the drop.
        DropEvent::Entered { paths } if paths.is_empty() => vec![WindowEvent::HoveredFile(PathBuf::new())],
        DropEvent::Entered { paths } => paths.into_iter().map(WindowEvent::HoveredFile).collect(),
        DropEvent::Left => vec![WindowEvent::HoveredFileCancelled],
        // Nothing usable dropped (another host, no local files): the hint goes.
        DropEvent::Dropped { paths } if paths.is_empty() => vec![WindowEvent::HoveredFileCancelled],
        DropEvent::Dropped { paths } => paths.into_iter().map(WindowEvent::DroppedFile).collect(),
    }
}

fn deliver(key: usize, event: &DropEvent) {
    let handler = HANDLERS.with(|h| h.borrow().get(&key).and_then(Weak::upgrade));
    let Some(handler) = handler else { return };
    for e in winit_events(event.clone()) {
        handler(&e);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(events: &[WindowEvent]) -> Vec<(&'static str, PathBuf)> {
        events
            .iter()
            .map(|e| match e {
                WindowEvent::HoveredFile(p) => ("hovered", p.clone()),
                WindowEvent::DroppedFile(p) => ("dropped", p.clone()),
                WindowEvent::HoveredFileCancelled => ("canceled", PathBuf::new()),
                _ => ("other", PathBuf::new()),
            })
            .collect()
    }

    #[test]
    fn a_drop_of_several_files_becomes_winits_events() {
        let files = vec![PathBuf::from("/v/a b.mkv"), PathBuf::from("/v/Käse")];
        assert_eq!(
            paths(&winit_events(DropEvent::Entered { paths: files.clone() })),
            vec![("hovered", files[0].clone()), ("hovered", files[1].clone())]
        );
        assert_eq!(
            paths(&winit_events(DropEvent::Dropped { paths: files.clone() })),
            vec![("dropped", files[0].clone()), ("dropped", files[1].clone())]
        );
    }

    #[test]
    fn empty_lists_and_leaving() {
        assert_eq!(
            paths(&winit_events(DropEvent::Entered { paths: vec![] })),
            vec![("hovered", PathBuf::new())]
        );
        assert_eq!(
            paths(&winit_events(DropEvent::Dropped { paths: vec![] })),
            vec![("canceled", PathBuf::new())]
        );
        assert_eq!(
            paths(&winit_events(DropEvent::Left)),
            vec![("canceled", PathBuf::new())]
        );
    }
}
