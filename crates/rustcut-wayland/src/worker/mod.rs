//! One worker per process: a connection object on winit's display, an event queue dispatched by a thread of its own,
//! the windows watched for drops and the activation requests.

mod foreign;
mod input;
mod reader;
mod state;

use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use smithay_client_toolkit::activation::{ActivationState, RequestData};
use smithay_client_toolkit::data_device_manager::DataDeviceManagerState;
use smithay_client_toolkit::reexports::client::globals::registry_queue_init;
use smithay_client_toolkit::reexports::client::protocol::wl_surface::WlSurface;
use smithay_client_toolkit::reexports::client::{Connection, QueueHandle};
use smithay_client_toolkit::registry::RegistryState;
use smithay_client_toolkit::seat::SeatState;

use crate::{DropEvent, DropSink};
use input::LastInput;
use state::{State, TokenRequest, TokenUse};

pub use state::TokenSink;

/// The raw pointers of a native Wayland window.
pub struct Handles {
    pub display: NonNull<c_void>,
    pub surface: NonNull<c_void>,
}

/// Watched windows: surface key -> sink.
pub(crate) type Watched = Arc<Mutex<HashMap<usize, Arc<DropSink>>>>;

pub struct Worker {
    display: usize,
    conn: Connection,
    qh: QueueHandle<State>,
    watched: Watched,
    activation: Option<Arc<ActivationState>>,
    last_input: LastInput,
}

/// The worker, made on the first call with winit's display (`None` when the connection could not be set up).
static WORKER: OnceLock<Option<Worker>> = OnceLock::new();

/// The worker for `display`. The first call sets it up: one registry roundtrip on the calling thread (well under a
/// millisecond on a local compositor), the rest happens on the worker's thread.
pub fn get(display: NonNull<c_void>) -> Option<&'static Worker> {
    let worker = WORKER
        .get_or_init(|| match Worker::start(display) {
            Ok(w) => Some(w),
            Err(e) => {
                tracing::warn!(error = %e, "[Wayland] Drag and drop and activation are not available");
                None
            }
        })
        .as_ref()?;
    if worker.display == foreign::key_of_ptr(display) {
        Some(worker)
    } else {
        tracing::warn!("[Wayland] A window on a second Wayland display is not supported");
        None
    }
}

impl Worker {
    fn start(display: NonNull<c_void>) -> Result<Self, String> {
        let conn = foreign::connection(display);
        let (globals, mut queue) = registry_queue_init::<State>(&conn).map_err(|e| e.to_string())?;
        let qh = queue.handle();
        let data_devices = DataDeviceManagerState::bind(&globals, &qh)
            .map_err(|e| tracing::info!(error = %e, "[Wayland] The compositor offers no drag and drop"))
            .ok();
        let activation = ActivationState::bind(&globals, &qh)
            .map_err(|e| tracing::info!(error = %e, "[Wayland] The compositor offers no xdg-activation"))
            .ok()
            .map(Arc::new);
        let drops = data_devices.is_some();
        let watched: Watched = Arc::default();
        let reader = reader::Reader::spawn().map_err(|e| e.to_string())?;
        let last_input = LastInput::default();
        let mut state = State::new(
            RegistryState::new(&globals),
            SeatState::new(&globals, &qh),
            data_devices,
            activation.clone(),
            Arc::clone(&watched),
            reader,
            Arc::clone(&last_input),
        );
        state.attach_seats(&qh);
        std::thread::Builder::new()
            .name("rustcut-wayland".into())
            .spawn(move || {
                loop {
                    if let Err(e) = queue.blocking_dispatch(&mut state) {
                        tracing::warn!(error = %e, "[Wayland] The event queue stopped");
                        break;
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        tracing::info!(
            drops,
            activation = activation.is_some(),
            "[Wayland] Native Wayland helpers ready"
        );
        Ok(Self {
            display: foreign::key_of_ptr(display),
            conn,
            qh,
            watched,
            activation,
            last_input,
        })
    }

    /// Makes the toplevel `dialog` a dialog of the toplevel `parent` (`None`: of no window).
    pub fn set_parent(&self, dialog: NonNull<c_void>, parent: Option<NonNull<c_void>>) -> bool {
        let Some(dialog) = foreign::toplevel(&self.conn, dialog) else {
            return false;
        };
        let parent = match parent {
            Some(ptr) => match foreign::toplevel(&self.conn, ptr) {
                Some(p) => Some(p),
                None => return false,
            },
            None => None,
        };
        dialog.set_parent(parent.as_ref());
        self.flush()
    }

    pub fn watch(&self, surface: NonNull<c_void>, sink: DropSink) {
        self.lock().insert(foreign::key_of_ptr(surface), Arc::new(sink));
    }

    pub fn unwatch(&self, surface: NonNull<c_void>) {
        let removed = self.lock().remove(&foreign::key_of_ptr(surface));
        if let Some(sink) = removed {
            // A drag that was over the window ends with it.
            sink(DropEvent::Left);
        }
    }

    pub fn activate(&self, surface: NonNull<c_void>, token: Option<String>) -> bool {
        let Some(activation) = &self.activation else {
            return false;
        };
        let Some(surface) = foreign::surface(&self.conn, surface) else {
            return false;
        };
        if let Some(token) = token {
            tracing::debug!("[Wayland] Activating the window with a passed token");
            activation.activate::<State>(&surface, token);
        } else {
            tracing::debug!("[Wayland] Requesting an activation token for the window");
            self.request(activation, surface, TokenUse::Activate);
        }
        self.flush()
    }

    /// Requests a token for another program to activate its window with; `done` gets it on the worker's thread.
    pub fn request_token(&self, surface: NonNull<c_void>, done: TokenSink) -> bool {
        let Some(activation) = &self.activation else {
            return false;
        };
        let Some(surface) = foreign::surface(&self.conn, surface) else {
            return false;
        };
        tracing::debug!("[Wayland] Requesting an activation token for another program");
        self.request(activation, surface, TokenUse::Hand(Mutex::new(Some(done))));
        self.flush()
    }

    /// A token request for `surface` with the last interaction's serial (KWin grants none without one).
    fn request(&self, activation: &ActivationState, surface: WlSurface, then: TokenUse) {
        let seat_and_serial = self.last_input.lock().unwrap_or_else(PoisonError::into_inner).clone();
        if seat_and_serial.is_none() {
            tracing::debug!("[Wayland] No click or key press seen yet; the token may not be granted");
        }
        let data = RequestData {
            app_id: None,
            seat_and_serial,
            surface: Some(surface),
        };
        activation.request_token_with_data::<State, TokenRequest>(&self.qh, TokenRequest { data, then });
    }

    fn flush(&self) -> bool {
        if let Err(e) = self.conn.flush() {
            tracing::warn!(error = %e, "[Wayland] The activation request could not be sent");
            return false;
        }
        true
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<usize, Arc<DropSink>>> {
        self.watched.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
