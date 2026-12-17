//! Connection state "PIN verification" (SHIP TS 13.4.4.3).
//!
//! Two branches run in parallel, and keep running during data exchange:
//!
//! - `SME_PIN_STATE_CHECK`, this node's PIN ([`OwnPin`]): report the PIN requirement to
//!   the peer, verify the PINs it sends and impose penalties on invalid ones
//!   (13.4.4.3.4).
//! - `SME_PIN_STATE_ASK`, the peer's PIN: wait for the peer's PIN state and let the
//!   application send the PIN ([`Connection::send_pin`]) if the peer expects one.
//!
//! Data exchange is enabled once neither side's PIN state is "required".

use core::time::Duration;
use std::time::Instant;

use super::{CloseReason, CommandError, Config, Connection, Event, State, expired, later};
use crate::NodePin;
use crate::message::ShipMessage;
use crate::model::{
    ConnectionPinError, ConnectionPinInput, ConnectionPinState, ControlMessage, PinErrorCode,
    PinInputPermission, PinState,
};

/// `SME_PIN_STATE_ASK_INIT`: the peer's PIN state must arrive within 10 s.
const PEER_STATE_WAIT: Duration = Duration::from_secs(10);
/// After sending a PIN, wait 30-120 s for a new PIN state (rule 9).
const PIN_REPLY_WAIT: Duration = Duration::from_secs(60);

/// This node's PIN requirement towards the peer (SHIP TS 13.4.4.3.5.1).
///
/// It can differ per peer: build the [`Config`] of each connection once the peer's
/// SKI is known.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum OwnPin {
    /// This node has no PIN (`pinState` "none").
    #[default]
    None,
    /// The peer already sent this node's valid PIN on an earlier connection
    /// (`pinState` "pinOk"); see [`Event::PinVerified`].
    Verified,
    /// Data exchange starts only after the peer sent the valid PIN (`pinState`
    /// "required").
    ///
    /// SHIP TS advises against this unless the manufacturer also provides a
    /// commissioning tool with PIN input: the peer may have no way to enter a PIN.
    Required(PinCheck),
    /// Data exchange starts at once, but until the peer sends the valid PIN the
    /// application only shares data that does not need the PIN (`pinState`
    /// "optional"); see [`Restrictions::local`].
    Optional(PinCheck),
}

impl OwnPin {
    fn check(&self) -> Option<&PinCheck> {
        match self {
            Self::Required(check) | Self::Optional(check) => Some(check),
            Self::None | Self::Verified => None,
        }
    }

    fn check_mut(&mut self) -> Option<&mut PinCheck> {
        match self {
            Self::Required(check) | Self::Optional(check) => Some(check),
            Self::None | Self::Verified => None,
        }
    }

    fn pin_state(&self) -> PinState {
        match self {
            Self::None => PinState::None,
            Self::Verified => PinState::PinOk,
            Self::Required(_) => PinState::Required,
            Self::Optional(_) => PinState::Optional,
        }
    }
}

/// What this node needs to verify the PINs one peer sends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinCheck {
    /// This node's PIN.
    pub pin: NodePin,
    /// Brute-force protection state towards this peer, as last reported by
    /// [`Event::PinAttempts`].
    pub attempts: PinAttempts,
}

impl PinCheck {
    /// Check for a peer that has not sent an invalid PIN yet.
    #[must_use]
    pub fn new(pin: NodePin) -> Self {
        Self {
            pin,
            attempts: PinAttempts::default(),
        }
    }
}

/// Brute-force protection state of this node's PIN towards one peer (SHIP TS
/// 13.4.4.3.4).
///
/// Every invalid PIN is counted. From the third on, each one imposes a penalty during
/// which the peer's PINs are not evaluated: [`Config::pin_penalty`] for the 3rd to 5th,
/// [`Config::pin_penalty_long`] for every later one.
///
/// Neither disconnecting nor switching off the node may weaken a penalty. Store every
/// value reported by [`Event::PinAttempts`] persistently, keyed by the peer's SKI, and
/// pass it back in [`PinCheck::attempts`] on the next connection: a penalty that was
/// still running then starts again in full (store the wall-clock time as well to pass
/// only the remaining time). A node that cannot store this per peer can use one value
/// for all peers (a general penalty).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct PinAttempts {
    /// Invalid PINs received from the peer.
    pub failed: u32,
    /// Penalty still to serve; zero if none.
    pub penalty: Duration,
}

/// Restrictions of data exchange because a PIN with state "optional" was not sent.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Restrictions {
    /// This node restricts the peer ([`OwnPin::Optional`] and the peer has not sent the
    /// valid PIN): share only data that does not need the PIN.
    pub local: bool,
    /// The peer restricts this node: its PIN state is "optional" and it has not
    /// accepted a PIN from this node.
    pub peer: bool,
}

#[derive(Debug, Default)]
pub(super) struct Pin {
    /// This node's PIN requirement (`SME_PIN_STATE_CHECK`).
    own: OwnPin,
    /// Latest PIN state of the peer; `None` while waiting for the first one.
    peer: Option<ConnectionPinState>,
    /// A PIN was sent and no answer has been received yet.
    sent: bool,
    /// Restrictions reported by the last data exchange event.
    restrictions: Restrictions,
}

impl Pin {
    pub(super) fn new(own: OwnPin) -> Self {
        Self {
            own,
            ..Self::default()
        }
    }
}

impl Config {
    /// Penalty for the `failed`-th invalid PIN (SHIP TS 13.4.4.3.4).
    fn pin_penalty_after(&self, failed: u32) -> Duration {
        match failed {
            0..=2 => Duration::ZERO,
            3..=5 => self.pin_penalty,
            _ => self.pin_penalty_long,
        }
    }
}

impl Connection {
    pub(super) fn enter_pin_verification(&mut self, now: Instant) {
        self.state = State::PinVerification;
        // SME_PIN_STATE_CHECK_INIT: a penalty from an earlier connection is served
        // first (SME_PIN_STATE_CHECK_BUSY_WAIT).
        if let Some(check) = self.pin.own.check() {
            if !check.attempts.penalty.is_zero() {
                self.timers.penalty = Some(later(now, check.attempts.penalty));
            }
        }
        self.send_own_pin_state();
        // SME_PIN_STATE_ASK_INIT.
        self.timers.peer_pin = Some(now + PEER_STATE_WAIT);
    }

    /// Common procedure to send the PIN requirement. `inputPermission` is "busy"
    /// while a penalty runs.
    fn send_own_pin_state(&mut self) {
        let pin_state = self.pin.own.pin_state();
        let input_permission =
            matches!(pin_state, PinState::Required | PinState::Optional).then(|| {
                match self.timers.penalty {
                    Some(_) => PinInputPermission::Busy,
                    None => PinInputPermission::Ok,
                }
            });
        self.send(ShipMessage::Control(ControlMessage::ConnectionPinState(
            ConnectionPinState {
                pin_state,
                input_permission,
            },
        )));
    }

    pub(super) fn pin_handle(&mut self, message: ShipMessage, now: Instant) {
        // Other messages are not evaluated in this state.
        if let ShipMessage::Control(message) = message {
            self.pin_control(message, now);
        }
    }

    /// PIN messages, also during data exchange (the branches keep running).
    pub(super) fn pin_control(&mut self, message: ControlMessage, now: Instant) {
        // SME_PIN_STATE_ASK_INIT: nothing but the peer's PIN state is evaluated
        // before that state arrived.
        let peer_known = self.pin.peer.is_some();
        match message {
            ControlMessage::ConnectionPinState(state) => self.peer_pin_state(state, now),
            ControlMessage::ConnectionPinInput(input) if peer_known => {
                self.own_pin_input(&input, now);
            }
            ControlMessage::ConnectionPinError(error) if peer_known => {
                self.peer_pin_error(error, now);
            }
            ControlMessage::ConnectionPinInput(_)
            | ControlMessage::ConnectionPinError(_)
            | ControlMessage::ConnectionHello(_)
            | ControlMessage::MessageProtocolHandshake(_)
            | ControlMessage::MessageProtocolHandshakeError(_)
            | ControlMessage::AccessMethodsRequest(_)
            | ControlMessage::AccessMethods(_) => {}
        }
    }

    /// `SME_PIN_STATE_CHECK_LISTEN`, `_BUSY_WAIT` and `_OK`: the peer sent a PIN.
    fn own_pin_input(&mut self, input: &ConnectionPinInput, now: Instant) {
        // SME_PIN_STATE_CHECK_OK silently discards PINs.
        let Some(check) = self.pin.own.check_mut() else {
            return;
        };
        // SME_PIN_STATE_CHECK_BUSY_WAIT: PINs are neither evaluated nor counted.
        if self.timers.penalty.is_some() {
            return self.send_own_pin_state();
        }
        if input.pin.eq_ignore_ascii_case(check.pin.as_str()) {
            self.pin.own = OwnPin::Verified;
            self.send_own_pin_state();
            self.emit(Event::PinVerified);
            return self.update_data_exchange();
        }
        // SME_PIN_STATE_CHECK_ERROR.
        check.attempts.failed = check.attempts.failed.saturating_add(1);
        check.attempts.penalty = self.config.pin_penalty_after(check.attempts.failed);
        let attempts = check.attempts;
        self.send(ShipMessage::Control(ControlMessage::ConnectionPinError(
            ConnectionPinError {
                error: PinErrorCode::WrongPin,
            },
        )));
        self.emit(Event::PinAttempts(attempts));
        if !attempts.penalty.is_zero() {
            // SME_PIN_STATE_CHECK_BUSY_INIT.
            self.timers.penalty = Some(later(now, attempts.penalty));
            self.send_own_pin_state();
        }
    }

    /// `SME_PIN_STATE_ASK_PROCESS`: the peer sent its PIN state.
    fn peer_pin_state(&mut self, state: ConnectionPinState, now: Instant) {
        // SME_PIN_STATE_ASK_OK discards further PIN states.
        if self
            .pin
            .peer
            .is_some_and(|peer| matches!(peer.pin_state, PinState::None | PinState::PinOk))
        {
            return;
        }
        // SHIP TS 13.4.4.3.5.1: `inputPermission` iff "required"/"optional".
        let expects_pin = matches!(state.pin_state, PinState::Required | PinState::Optional);
        if expects_pin != state.input_permission.is_some() {
            return self.finish(CloseReason::PinProtocolError);
        }

        self.timers.peer_pin = None;
        self.pin.sent = false;
        self.pin.peer = Some(state);
        if expects_pin {
            self.emit(Event::PeerPinState(state));
        }
        if state.pin_state == PinState::Required {
            self.start_pin_input_timer(now);
        } else {
            self.timers.pin_input = None;
        }
        self.update_data_exchange();
    }

    /// The peer answered a PIN sent with [`Connection::send_pin`] with an error.
    fn peer_pin_error(&mut self, error: ConnectionPinError, now: Instant) {
        if !self.pin.sent || error.error != PinErrorCode::WrongPin {
            return;
        }
        self.pin.sent = false;
        self.timers.peer_pin = None;
        self.emit(Event::PinRejected);
        if self
            .pin
            .peer
            .is_some_and(|peer| peer.pin_state == PinState::Required)
        {
            self.start_pin_input_timer(now);
        }
    }

    /// Gives the application [`Config::pin_input_timeout`] to send the PIN the peer
    /// requires, unless that time is already running.
    fn start_pin_input_timer(&mut self, now: Instant) {
        if self.timers.pin_input.is_none() {
            self.timers.pin_input = self
                .config
                .pin_input_timeout
                .map(|timeout| later(now, timeout));
        }
    }

    pub(super) fn pin_timeouts(&mut self, now: Instant) {
        if expired(&mut self.timers.peer_pin, now) {
            return self.finish(CloseReason::PinTimeout);
        }
        if expired(&mut self.timers.pin_input, now) {
            return self.finish(CloseReason::PinInputTimeout);
        }
        if expired(&mut self.timers.penalty, now) {
            // End of SME_PIN_STATE_CHECK_BUSY_WAIT: listen for PINs again.
            if let Some(check) = self.pin.own.check_mut() {
                check.attempts.penalty = Duration::ZERO;
                let attempts = check.attempts;
                self.emit(Event::PinAttempts(attempts));
                self.send_own_pin_state();
            }
        }
    }

    /// Common procedure to enable the state "Connection data exchange": neither
    /// side's PIN state may be "required", and the peer's must be known.
    fn update_data_exchange(&mut self) {
        let Some(peer) = self.pin.peer else {
            return;
        };
        if matches!(self.pin.own, OwnPin::Required(_)) || peer.pin_state == PinState::Required {
            return;
        }
        let restrictions = Restrictions {
            local: matches!(self.pin.own, OwnPin::Optional(_)),
            peer: peer.pin_state == PinState::Optional,
        };
        if self.state == State::PinVerification {
            self.state = State::DataExchange;
            self.pin.restrictions = restrictions;
            self.emit(Event::DataExchangeReady(restrictions));
        } else if matches!(self.state, State::DataExchange | State::Closing(_))
            && self.pin.restrictions != restrictions
        {
            self.pin.restrictions = restrictions;
            self.emit(Event::RestrictionsChanged(restrictions));
        }
    }

    pub(super) fn pin_send(&mut self, pin: &NodePin, now: Instant) -> Result<(), CommandError> {
        let expected = self
            .pin
            .peer
            .is_some_and(|peer| matches!(peer.pin_state, PinState::Required | PinState::Optional));
        if !expected || matches!(self.state, State::Closed | State::Closing(_)) {
            return Err(CommandError::PinNotExpected);
        }
        self.send(ShipMessage::Control(ControlMessage::ConnectionPinInput(
            ConnectionPinInput {
                pin: pin.as_str().to_owned(),
            },
        )));
        self.pin.sent = true;
        self.timers.pin_input = None;
        self.timers.peer_pin = Some(now + PIN_REPLY_WAIT);
        Ok(())
    }
}
