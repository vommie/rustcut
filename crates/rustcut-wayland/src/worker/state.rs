//! The event handlers of the worker's queue: seats get a data device each; a drag over a watched surface is accepted
//! when it carries `text/uri-list` (as a copy), its list is read when it enters and again when it is dropped; the
//! tokens the worker requested activate their surface or go to whoever asked; pointer and keyboard objects remember
//! the last interaction's serial for those requests (`input.rs`).

use std::collections::HashMap;
use std::os::fd::OwnedFd;
use std::sync::{Arc, Mutex, PoisonError};

use smithay_client_toolkit::activation::{ActivationHandler, ActivationState, RequestData, RequestDataExt};
use smithay_client_toolkit::data_device_manager::data_device::{DataDevice, DataDeviceData, DataDeviceHandler};
use smithay_client_toolkit::data_device_manager::data_offer::{DataOfferHandler, DragOffer};
use smithay_client_toolkit::data_device_manager::data_source::DataSourceHandler;
use smithay_client_toolkit::data_device_manager::{DataDeviceManagerState, WritePipe};
use smithay_client_toolkit::reexports::client::backend::ObjectId;
use smithay_client_toolkit::reexports::client::protocol::wl_data_device::WlDataDevice;
use smithay_client_toolkit::reexports::client::protocol::wl_data_device_manager::DndAction;
use smithay_client_toolkit::reexports::client::protocol::wl_data_source::WlDataSource;
use smithay_client_toolkit::reexports::client::protocol::wl_keyboard::WlKeyboard;
use smithay_client_toolkit::reexports::client::protocol::wl_pointer::WlPointer;
use smithay_client_toolkit::reexports::client::protocol::wl_seat::WlSeat;
use smithay_client_toolkit::reexports::client::protocol::wl_surface::WlSurface;
use smithay_client_toolkit::reexports::client::{Connection, Proxy, QueueHandle};
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::seat::{Capability, SeatHandler, SeatState};
use smithay_client_toolkit::{
    delegate_activation, delegate_data_device, delegate_registry, delegate_seat, registry_handlers,
};

use super::Watched;
use super::foreign;
use super::input::LastInput;
use super::reader::Reader;
use crate::uri_list::{URI_LIST, parse};
use crate::{DropEvent, DropSink};

/// Receives a requested activation token.
pub type TokenSink = Box<dyn FnOnce(String) + Send>;

/// What a requested token is for.
pub enum TokenUse {
    /// Activate the request's own surface.
    Activate,
    /// Hand it to another program (the sink is taken once).
    Hand(Mutex<Option<TokenSink>>),
}

/// A token request: sctk's data plus what the token is for.
pub struct TokenRequest {
    pub data: RequestData,
    pub then: TokenUse,
}

impl RequestDataExt for TokenRequest {
    fn app_id(&self) -> Option<&str> {
        self.data.app_id()
    }

    fn seat_and_serial(&self) -> Option<(&WlSeat, u32)> {
        self.data.seat_and_serial()
    }

    fn surface(&self) -> Option<&WlSurface> {
        self.data.surface()
    }
}

/// A seat's pointer and keyboard (for the last interaction's serial).
#[derive(Default)]
struct Inputs {
    pointer: Option<WlPointer>,
    keyboard: Option<WlKeyboard>,
}

/// The drag over a watched surface.
struct Drag {
    sink: Arc<DropSink>,
    offer: DragOffer,
    dropped: bool,
}

pub struct State {
    registry: RegistryState,
    seats: SeatState,
    data_devices: Option<DataDeviceManagerState>,
    /// One data device per seat.
    devices: HashMap<ObjectId, DataDevice>,
    activation: Option<Arc<ActivationState>>,
    watched: Watched,
    reader: Reader,
    drag: Option<Drag>,
    inputs: HashMap<ObjectId, Inputs>,
    last_input: LastInput,
}

impl State {
    pub fn new(
        registry: RegistryState,
        seats: SeatState,
        data_devices: Option<DataDeviceManagerState>,
        activation: Option<Arc<ActivationState>>,
        watched: Watched,
        reader: Reader,
        last_input: LastInput,
    ) -> Self {
        Self {
            registry,
            seats,
            data_devices,
            devices: HashMap::new(),
            activation,
            watched,
            reader,
            drag: None,
            inputs: HashMap::new(),
            last_input,
        }
    }

    pub(super) const fn last_input(&self) -> &LastInput {
        &self.last_input
    }

    /// Gives every seat known so far its data device (later seats get theirs in `new_seat`).
    pub fn attach_seats(&mut self, qh: &QueueHandle<Self>) {
        let seats: Vec<WlSeat> = self.seats.seats().collect();
        for seat in seats {
            self.attach_seat(qh, &seat);
        }
    }

    fn attach_seat(&mut self, qh: &QueueHandle<Self>, seat: &WlSeat) {
        let Some(manager) = &self.data_devices else { return };
        self.devices
            .entry(seat.id())
            .or_insert_with(|| manager.get_data_device(qh, seat));
    }

    fn sink_for(&self, surface: &WlSurface) -> Option<Arc<DropSink>> {
        let watched = self.watched.lock().unwrap_or_else(PoisonError::into_inner);
        watched.get(&foreign::key_of(surface)).cloned()
    }

    /// Reads the offer's file list on the reader thread and hands the paths to `then`.
    fn read_list(
        &self,
        conn: &Connection,
        offer: &DragOffer,
        then: impl FnOnce(Vec<std::path::PathBuf>) + Send + 'static,
    ) {
        let pipe = match offer.receive(URI_LIST.to_owned()) {
            Ok(pipe) => pipe,
            Err(e) => {
                tracing::warn!(error = %e, "[Wayland] The dragged file list could not be requested");
                then(Vec::new());
                return;
            }
        };
        // The source only learns of the request once it is sent.
        if let Err(e) = conn.flush() {
            tracing::warn!(error = %e, "[Wayland] The request for the dragged files could not be sent");
        }
        self.reader.read(OwnedFd::from(pipe), move |text| {
            then(text.as_deref().map(parse).unwrap_or_default());
        });
    }
}

impl DataDeviceHandler for State {
    fn enter(
        &mut self,
        conn: &Connection,
        _: &QueueHandle<Self>,
        device: &WlDataDevice,
        _: f64,
        _: f64,
        surface: &WlSurface,
    ) {
        if let Some(old) = self.drag.take()
            && !old.dropped
        {
            (old.sink)(DropEvent::Left);
        }
        let Some(sink) = self.sink_for(surface) else { return };
        let Some(offer) = device.data::<DataDeviceData>().and_then(DataDeviceData::drag_offer) else {
            // A drag inside RustCut's own window (no offer), nothing to accept.
            return;
        };
        let files = offer.with_mime_types(|types| types.iter().any(|t| t == URI_LIST));
        if !files {
            tracing::debug!("[Wayland] A drag without files entered the window");
            offer.accept_mime_type(offer.serial, None);
            offer.set_actions(DndAction::empty(), DndAction::empty());
            return;
        }
        offer.accept_mime_type(offer.serial, Some(URI_LIST.to_owned()));
        offer.set_actions(DndAction::Copy, DndAction::Copy);
        tracing::debug!("[Wayland] Files are dragged over the window");
        let entered = Arc::clone(&sink);
        self.read_list(conn, &offer, move |paths| entered(DropEvent::Entered { paths }));
        self.drag = Some(Drag {
            sink,
            offer,
            dropped: false,
        });
    }

    fn leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {
        if let Some(drag) = self.drag.take_if(|d| !d.dropped) {
            tracing::debug!("[Wayland] The drag left the window");
            (drag.sink)(DropEvent::Left);
        }
    }

    fn motion(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice, _: f64, _: f64) {}

    fn selection(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {}

    fn drop_performed(&mut self, conn: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {
        let Some(drag) = self.drag.as_mut() else { return };
        drag.dropped = true;
        let (offer, sink) = (drag.offer.clone(), Arc::clone(&drag.sink));
        let conn2 = conn.clone();
        let finish = offer.clone();
        self.read_list(conn, &offer, move |paths| {
            tracing::info!(files = paths.len(), "[Wayland] Files dropped on the window");
            // The source may delete moved files after `finish`; RustCut only ever copies.
            finish.finish();
            finish.destroy();
            if let Err(e) = conn2.flush() {
                tracing::debug!(error = %e, "[Wayland] The end of the drop could not be sent");
            }
            sink(DropEvent::Dropped { paths });
        });
        self.drag = None;
    }
}

impl DataOfferHandler for State {
    fn source_actions(&mut self, _: &Connection, _: &QueueHandle<Self>, offer: &mut DragOffer, actions: DndAction) {
        // Dolphin offers copy, move and link: RustCut always takes a copy (the file stays where it is).
        if actions.contains(DndAction::Copy) {
            offer.set_actions(DndAction::Copy, DndAction::Copy);
        }
    }

    fn selected_action(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &mut DragOffer, _: DndAction) {}
}

/// RustCut never starts a drag on this queue; sources only exist because the data device protocol has them.
impl DataSourceHandler for State {
    fn accept_mime(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource, _: Option<String>) {}
    fn send_request(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource, _: String, _: WritePipe) {}
    fn cancelled(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource) {}
    fn dnd_dropped(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource) {}
    fn dnd_finished(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource) {}
    fn action(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource, _: DndAction) {}
}

impl SeatHandler for State {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seats
    }

    fn new_seat(&mut self, _: &Connection, qh: &QueueHandle<Self>, seat: WlSeat) {
        self.attach_seat(qh, &seat);
    }

    fn new_capability(&mut self, _: &Connection, qh: &QueueHandle<Self>, seat: WlSeat, capability: Capability) {
        let inputs = self.inputs.entry(seat.id()).or_default();
        match capability {
            Capability::Pointer if inputs.pointer.is_none() => {
                inputs.pointer = Some(seat.get_pointer(qh, seat.clone()));
            }
            Capability::Keyboard if inputs.keyboard.is_none() => {
                inputs.keyboard = Some(seat.get_keyboard(qh, seat.clone()));
            }
            _ => {}
        }
    }

    fn remove_capability(&mut self, _: &Connection, _: &QueueHandle<Self>, seat: WlSeat, capability: Capability) {
        let Some(inputs) = self.inputs.get_mut(&seat.id()) else {
            return;
        };
        match capability {
            Capability::Pointer => release_pointer(inputs.pointer.take()),
            Capability::Keyboard => release_keyboard(inputs.keyboard.take()),
            _ => {}
        }
    }

    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, seat: WlSeat) {
        self.devices.remove(&seat.id());
        if let Some(inputs) = self.inputs.remove(&seat.id()) {
            release_pointer(inputs.pointer);
            release_keyboard(inputs.keyboard);
        }
    }
}

fn release_pointer(pointer: Option<WlPointer>) {
    if let Some(p) = pointer.filter(|p| p.version() >= 3) {
        p.release();
    }
}

fn release_keyboard(keyboard: Option<WlKeyboard>) {
    if let Some(k) = keyboard.filter(|k| k.version() >= 3) {
        k.release();
    }
}

impl ActivationHandler for State {
    type RequestData = TokenRequest;

    fn new_token(&mut self, token: String, request: &TokenRequest) {
        match &request.then {
            TokenUse::Activate => {
                if let (Some(activation), Some(surface)) = (&self.activation, request.surface()) {
                    tracing::debug!("[Wayland] Activating the window with its own token");
                    activation.activate::<Self>(surface, token);
                }
            }
            TokenUse::Hand(sink) => {
                let sink = sink.lock().unwrap_or_else(PoisonError::into_inner).take();
                if let Some(sink) = sink {
                    sink(token);
                }
            }
        }
    }
}

impl ProvidesRegistryState for State {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }

    registry_handlers![SeatState];
}

delegate_registry!(State);
delegate_seat!(State);
delegate_data_device!(State);
delegate_activation!(State, TokenRequest);
