//! Connection state "PIN verification" (SHIP TS 13.4.4.3).
//!
//! Two branches run in parallel:
//!
//! - SME_PIN_STATE_CHECK (this node's PIN): this node has no PIN, so it reports
//!   `pinState` "none" and discards every received PIN.
//! - SME_PIN_STATE_ASK (the peer's PIN): wait for the peer's PIN state. "none"/"pinOk"
//!   enables data exchange, "optional" enables it with restrictions, "required" waits
//!   for the application to send a PIN ([`Connection::send_pin`]) or close.

use std::time::{Duration, Instant};

use super::{CloseReason, CommandError, Connection, Event, State};
use crate::message::ShipMessage;
use crate::model::{
    ConnectionPinInput, ConnectionPinState, ControlMessage, PinErrorCode, PinState,
};

/// SME_PIN_STATE_ASK_INIT: the peer's PIN state must arrive within 10 s.
const PEER_STATE_WAIT: Duration = Duration::from_secs(10);
/// After sending a PIN, wait 30-120 s for a new PIN state (rule 9).
const PIN_REPLY_WAIT: Duration = Duration::from_secs(60);

#[derive(Debug, Default)]
pub(super) struct Pin {
    /// Latest PIN state of the peer; `None` while waiting for the first one.
    peer: Option<ConnectionPinState>,
    /// A PIN was sent and no answer has been received yet.
    pin_sent: bool,
    /// Data exchange is restricted by the peer (its PIN state is "optional").
    restricted: bool,
}

impl Connection {
    pub(super) fn enter_pin_verification(&mut self, now: Instant) {
        self.state = State::PinVerification;
        // SME_PIN_STATE_CHECK_INIT, then SME_PIN_STATE_CHECK_OK.
        self.send(ShipMessage::Control(ControlMessage::ConnectionPinState(
            Self::own_pin_state(),
        )));
        // SME_PIN_STATE_ASK_INIT.
        self.timers.pin = Some(now + PEER_STATE_WAIT);
    }

    pub(super) fn pin_handle(&mut self, message: ShipMessage) {
        // Other messages are not evaluated in this state.
        if let ShipMessage::Control(message) = message {
            self.pin_control(message);
        }
    }

    /// PIN messages, also during data exchange (the branches keep running). Other
    /// control messages are ignored.
    pub(super) fn pin_control(&mut self, message: ControlMessage) {
        match message {
            ControlMessage::ConnectionPinState(state) => self.peer_pin_state(state),
            ControlMessage::ConnectionPinError(error) => {
                if self.pin.pin_sent && error.error == PinErrorCode::WrongPin {
                    self.pin.pin_sent = false;
                    self.timers.pin = None;
                    self.emit(Event::PinRejected);
                }
            }
            // SME_PIN_STATE_CHECK_OK discards PIN inputs: this node has no PIN.
            _ => {}
        }
    }

    /// SME_PIN_STATE_ASK_PROCESS.
    fn peer_pin_state(&mut self, state: ConnectionPinState) {
        // SME_PIN_STATE_ASK_OK discards further PIN states.
        if self
            .pin
            .peer
            .is_some_and(|peer| matches!(peer.pin_state, PinState::None | PinState::PinOk))
        {
            return;
        }
        // SHIP TS 13.4.4.3.5.1: `inputPermission` iff "required"/"optional".
        let needs_permission = matches!(state.pin_state, PinState::Required | PinState::Optional);
        if needs_permission != state.input_permission.is_some() {
            return self.finish(CloseReason::PinProtocolError);
        }

        self.timers.pin = None;
        self.pin.pin_sent = false;
        self.pin.peer = Some(state);
        match state.pin_state {
            PinState::None | PinState::PinOk => self.enable_data_exchange(false),
            PinState::Optional => {
                self.emit(Event::PeerPinState(state));
                self.enable_data_exchange(true);
            }
            PinState::Required => self.emit(Event::PeerPinState(state)),
        }
    }

    /// Common procedure to enable the state "Connection data exchange". This node's
    /// own PIN state is never "required", so only the peer's state matters.
    fn enable_data_exchange(&mut self, restricted: bool) {
        match self.state {
            State::PinVerification => {
                self.state = State::DataExchange;
                self.pin.restricted = restricted;
                self.emit(Event::DataExchangeReady { restricted });
            }
            State::DataExchange | State::Closing(_) if self.pin.restricted != restricted => {
                self.pin.restricted = restricted;
                self.emit(Event::DataExchangeReady { restricted });
            }
            _ => {}
        }
    }

    pub(super) fn pin_send(&mut self, pin: &str, now: Instant) -> Result<(), CommandError> {
        let expected = self
            .pin
            .peer
            .is_some_and(|peer| matches!(peer.pin_state, PinState::Required | PinState::Optional));
        if !expected || matches!(self.state, State::Closed | State::Closing(_)) {
            return Err(CommandError::PinNotExpected);
        }
        if !(8..=16).contains(&pin.len()) || !pin.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(CommandError::InvalidPin);
        }
        self.send(ShipMessage::Control(ControlMessage::ConnectionPinInput(
            ConnectionPinInput {
                pin: pin.to_owned(),
            },
        )));
        self.pin.pin_sent = true;
        self.timers.pin = Some(now + PIN_REPLY_WAIT);
        Ok(())
    }
}
