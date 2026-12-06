//! The serial of the user's last click or key press in this program. KWin grants an activation token only with such a
//! serial (newer than the active window's last use, focus stealing prevention), and winit's own token request sends
//! none. The compositor sends input events to every pointer and keyboard object the focused client holds, so the
//! worker's own objects on winit's connection see the same serials as winit.

use std::sync::{Arc, Mutex, PoisonError};

use smithay_client_toolkit::reexports::client::protocol::wl_keyboard::{self, WlKeyboard};
use smithay_client_toolkit::reexports::client::protocol::wl_pointer::{self, WlPointer};
use smithay_client_toolkit::reexports::client::protocol::wl_seat::WlSeat;
use smithay_client_toolkit::reexports::client::{Connection, Dispatch, QueueHandle, WEnum};

use super::state::State;

/// The last interaction: its seat and serial.
pub type LastInput = Arc<Mutex<Option<(WlSeat, u32)>>>;

/// Remembers `serial` of `seat` as the latest interaction.
fn remember(last: &LastInput, seat: &WlSeat, serial: u32) {
    *last.lock().unwrap_or_else(PoisonError::into_inner) = Some((seat.clone(), serial));
}

impl Dispatch<WlPointer, WlSeat> for State {
    fn event(
        state: &mut Self,
        _: &WlPointer,
        event: wl_pointer::Event,
        seat: &WlSeat,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_pointer::Event::Button {
            serial,
            state: WEnum::Value(wl_pointer::ButtonState::Pressed),
            ..
        } = event
        {
            remember(state.last_input(), seat, serial);
        }
    }
}

impl Dispatch<WlKeyboard, WlSeat> for State {
    fn event(
        state: &mut Self,
        _: &WlKeyboard,
        event: wl_keyboard::Event,
        seat: &WlSeat,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        // The keymap's file descriptor in `Keymap` is closed when the event is dropped.
        if let wl_keyboard::Event::Key {
            serial,
            state: WEnum::Value(wl_keyboard::KeyState::Pressed),
            ..
        } = event
        {
            remember(state.last_input(), seat, serial);
        }
    }
}
