//! The SHIP connection state machine (SHIP TS 13.4), without I/O.
//!
//! A [`Connection`] covers one SHIP connection from Connection Mode Initialisation
//! (CMI) through Hello, Protocol handshake and PIN verification to data exchange and
//! termination. It is driven entirely by its caller:
//!
//! - **Inputs:** received WebSocket binary frames ([`Connection::handle_frame`]),
//!   timer expiry ([`Connection::handle_timeout`]), the end of the underlying
//!   connection ([`Connection::handle_transport_closed`]) and application commands
//!   ([`Connection::trust`], [`Connection::send_data`], [`Connection::close`], ...).
//!   Every input takes the current time.
//! - **Outputs:** an ordered queue of messages to send and events
//!   ([`Connection::poll_output`]), and the next deadline at which
//!   [`Connection::handle_timeout`] must be called ([`Connection::poll_timeout`]).
//!
//! After every input, drain [`Connection::poll_output`]: send each
//! [`Output::Send`] as a WebSocket binary frame (`message.encode()`), and once
//! [`Event::Closed`] appears, close the WebSocket after sending what came before it.
//!
//! # PINs
//!
//! Both directions of SHIP PIN verification (SHIP TS 13.4.4.3) are supported:
//!
//! - **This node's PIN** is optional and configured per connection with
//!   [`Config::own_pin`]. The connection verifies the PINs the peer sends and imposes
//!   the brute-force penalties; the application persists [`Event::PinAttempts`] and
//!   [`Event::PinVerified`] so that they outlive the connection.
//! - **The peer's PIN**: when the peer expects one ([`Event::PeerPinState`]), the
//!   application sends it with [`Connection::send_pin`].

mod handshake;
mod hello;
mod pin;

pub use pin::{OwnPin, PinAttempts, PinCheck, Restrictions};

use alloc::collections::VecDeque;
use core::time::Duration;
use std::time::Instant;

use crate::NodePin;
use crate::message::{CMI_HEAD_CONNECTION_DATA_PREPARATION, DecodeError, MessageType, ShipMessage};
use crate::model::{
    AccessMethods, AccessMethodsRequest, ConnectionClose, ConnectionClosePhase,
    ConnectionCloseReason, ConnectionPinState, ControlMessage, Data, DataHeader, DnsSdMdns,
    HandshakeErrorCode, MessageProtocolHandshake,
};

/// Role of this node on a connection: the client opened the connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Role {
    /// This node opened the connection.
    Client,
    /// The peer opened the connection.
    Server,
}

/// Connection parameters. Durations outside the ranges permitted by SHIP TS
/// (Table 1) are clamped into them; durations too long for the clock to count end
/// about a century from now.
///
/// Start from [`Config::new`] and change the fields you need; more may be added.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct Config {
    /// Whether the peer is trusted from the start. If not, the Hello state stays
    /// "pending" (asking the peer for more time as needed) until [`Connection::trust`]
    /// or [`Connection::close`] is called, or [`Config::trust_timeout`] ends.
    pub trusted: bool,
    /// How long an untrusted peer may wait in the Hello state for
    /// [`Connection::trust`] before the connection is closed with
    /// [`CloseReason::HelloTimeout`]. Default: 10 minutes. `None` waits as long as
    /// the peer grants prolongations, which an unknown device can do forever.
    pub trust_timeout: Option<Duration>,
    /// `CmiTimeout`: 10-30 s, default 30 s.
    pub cmi_timeout: Duration,
    /// `T_hello_init`, also used as `T_hello_inc`: 60-240 s, default 120 s.
    pub hello_timeout: Duration,
    /// Number of Hello prolongation requests from the peer to grant, each for
    /// [`Config::hello_timeout`]. At least 2; default 10. `None` grants all of them,
    /// which lets the peer hold the connection in the Hello state forever.
    pub max_prolongations: Option<u32>,
    /// `maxTime` announced when closing the connection, default 500 ms.
    pub close_timeout: Duration,
    /// Sent when the peer requests our access methods.
    pub access_methods: AccessMethods,
    /// `protocolId`s of received `data` messages passed to the application; others
    /// are skipped (SHIP TS 13.4.5.2.4). Default: SPINE (`ee1.0`).
    pub protocol_ids: Vec<String>,
    /// This node's PIN requirement towards the peer. Default: [`OwnPin::None`].
    pub own_pin: OwnPin,
    /// Penalty after the 3rd to 5th invalid PIN: at least 10 s, default 15 s.
    pub pin_penalty: Duration,
    /// Penalty after the 6th and every later invalid PIN: at least 60 s, default 90 s.
    pub pin_penalty_long: Duration,
    /// How long to wait for [`Connection::send_pin`] while the peer requires a PIN
    /// before closing the connection. `None` (default): wait until the application
    /// sends a PIN or closes the connection.
    pub pin_input_timeout: Option<Duration>,
}

impl Config {
    /// Default configuration for a node with the given SHIP ID that announces itself
    /// via mDNS and has no PIN.
    pub fn new(ship_id: impl Into<String>) -> Self {
        Self {
            trusted: false,
            trust_timeout: Some(Duration::from_secs(10 * 60)),
            cmi_timeout: Duration::from_secs(30),
            hello_timeout: Duration::from_secs(120),
            max_prolongations: Some(10),
            close_timeout: Duration::from_millis(500),
            access_methods: AccessMethods {
                id: ship_id.into(),
                dns_sd_mdns: Some(DnsSdMdns {}),
                dns: None,
            },
            protocol_ids: vec![crate::PROTOCOL_ID_SPINE.to_owned()],
            own_pin: OwnPin::None,
            pin_penalty: Duration::from_secs(15),
            pin_penalty_long: Duration::from_secs(90),
            pin_input_timeout: None,
        }
    }

    fn clamped(mut self) -> Self {
        self.cmi_timeout = self
            .cmi_timeout
            .clamp(Duration::from_secs(10), Duration::from_secs(30));
        self.hello_timeout = self
            .hello_timeout
            .clamp(Duration::from_secs(60), Duration::from_secs(240));
        self.max_prolongations = self.max_prolongations.map(|max| max.max(2));
        self.pin_penalty = self.pin_penalty.max(Duration::from_secs(10));
        self.pin_penalty_long = self.pin_penalty_long.max(Duration::from_secs(60));
        self
    }
}

/// Something the caller has to act on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Output {
    /// Send this message as one WebSocket binary frame.
    Send(ShipMessage),
    /// Notification for the application.
    Event(Event),
}

/// Notification for the application.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Event {
    /// Data exchange is enabled, with these PIN restrictions.
    DataExchangeReady(Restrictions),
    /// The PIN restrictions changed during data exchange because a PIN was accepted.
    RestrictionsChanged(Restrictions),
    /// The peer expects a PIN (its state is `Required` or `Optional`), or its
    /// `inputPermission` changed. The application may call [`Connection::send_pin`],
    /// preferably once `inputPermission` is `Ok`. With `Required`, data exchange starts
    /// only after the peer accepted a PIN, so send one or close the connection (see
    /// also [`Config::pin_input_timeout`]).
    PeerPinState(ConnectionPinState),
    /// The peer rejected the PIN sent with [`Connection::send_pin`].
    PinRejected,
    /// The peer sent this node's valid PIN. Store this for the peer's SKI and use
    /// [`OwnPin::Verified`] on later connections. The first peer to send the PIN
    /// after a factory reset may get a second factor trust level of 32, later ones 16
    /// (SHIP TS 12.5).
    PinVerified,
    /// The brute-force protection state towards the peer changed (an invalid PIN, or
    /// the end of a penalty). Store it persistently; see [`PinAttempts`].
    PinAttempts(PinAttempts),
    /// Received application data.
    Data(Data),
    /// The peer's access methods, received after [`Connection::request_access_methods`].
    /// SHIP TS 13.4.6.2.1: store them persistently to be able to reconnect.
    AccessMethods(AccessMethods),
    /// The connection is over: close the underlying connection after sending the
    /// messages queued before this event. Nothing else is output afterwards.
    Closed(CloseReason),
}

/// Why a connection ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum CloseReason {
    /// No valid CMI message arrived within `CmiTimeout`.
    CmiTimeout,
    /// The peer sent something other than a valid CMI message.
    CmiFailed,
    /// The peer aborted the Hello state (e.g. it does not trust this node).
    HelloAbortedByPeer,
    /// The Hello state timed out (no "ready" from the peer in time).
    HelloTimeout,
    /// The peer violated the Hello process.
    HelloProtocolError,
    /// The protocol handshake failed; `local` if this node detected the error.
    HandshakeFailed {
        /// The error that was sent or received.
        error: HandshakeErrorCode,
        /// This node detected the error.
        local: bool,
    },
    /// The peer did not send its PIN state in time, either at the start of PIN
    /// verification or after this node sent a PIN.
    PinTimeout,
    /// The application did not send the PIN the peer requires within
    /// [`Config::pin_input_timeout`].
    PinInputTimeout,
    /// The peer sent an invalid PIN state.
    PinProtocolError,
    /// Regular termination; `local` if this node initiated it.
    Terminated {
        /// The reason announced for the termination.
        reason: ConnectionCloseReason,
        /// This node initiated the termination.
        local: bool,
    },
    /// The application closed the connection before data exchange started.
    LocalAbort,
    /// The underlying connection was closed.
    TransportClosed,
}

/// Coarse connection state, for diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Phase {
    /// Connection Mode Initialisation.
    Cmi,
    /// Waiting for mutual trust.
    Hello,
    /// Agreeing on the SHIP version and message format.
    ProtocolHandshake,
    /// Exchanging PIN requirements and PINs.
    PinVerification,
    /// Application data can be exchanged.
    DataExchange,
    /// This node announced the termination and waits for the confirmation.
    Closing,
    /// The connection is over.
    Closed,
}

/// Error of an application command.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum CommandError {
    /// The command needs the data exchange state.
    #[error("data exchange is not enabled")]
    NotReady,
    /// The peer's PIN state is neither "required" nor "optional".
    #[error("the peer does not expect a PIN")]
    PinNotExpected,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum State {
    CmiClientWait,
    CmiServerWait,
    Hello,
    HandshakeListenProposal,
    HandshakeListenConfirm(MessageProtocolHandshake),
    HandshakeListenChoice,
    PinVerification,
    DataExchange,
    Closing(ConnectionCloseReason),
    Closed,
}

/// Deadlines of the active timers.
#[derive(Debug, Default)]
struct Timers {
    cmi: Option<Instant>,
    /// An untrusted peer's time in the Hello state ends ([`Config::trust_timeout`]).
    trust: Option<Instant>,
    wait_for_ready: Option<Instant>,
    send_prolongation: Option<Instant>,
    prolongation_reply: Option<Instant>,
    handshake: Option<Instant>,
    /// The peer's PIN state is due.
    peer_pin: Option<Instant>,
    /// The application has to send the PIN the peer requires.
    pin_input: Option<Instant>,
    /// End of the penalty for invalid PINs; running = `inputPermission` "busy".
    penalty: Option<Instant>,
    close: Option<Instant>,
}

impl Timers {
    fn next(&self) -> Option<Instant> {
        [
            self.cmi,
            self.trust,
            self.wait_for_ready,
            self.send_prolongation,
            self.prolongation_reply,
            self.handshake,
            self.peer_pin,
            self.pin_input,
            self.penalty,
            self.close,
        ]
        .into_iter()
        .flatten()
        .min()
    }
}

/// Takes the deadline if it has passed.
fn expired(timer: &mut Option<Instant>, now: Instant) -> bool {
    if timer.is_some_and(|deadline| deadline <= now) {
        *timer = None;
        true
    } else {
        false
    }
}

/// About a century: the deadline of durations too long for [`Instant`] to count.
const FOREVER: Duration = Duration::from_secs(100 * 365 * 86_400);

/// `now + duration` for a configured or stored duration, which may be too long to
/// count: such a deadline is a century away instead of a panic.
fn later(now: Instant, duration: Duration) -> Instant {
    now.checked_add(duration)
        .or_else(|| now.checked_add(FOREVER))
        .unwrap_or(now)
}

/// Milliseconds for `waiting` / `maxTime` elements.
fn millis(duration: Duration) -> u32 {
    u32::try_from(duration.as_millis()).unwrap_or(u32::MAX)
}

/// One SHIP connection. See the [module documentation](self).
#[derive(Debug)]
pub struct Connection {
    role: Role,
    config: Config,
    state: State,
    timers: Timers,
    outputs: VecDeque<Output>,
    hello: hello::Hello,
    pin: pin::Pin,
}

impl Connection {
    /// Starts a connection right after the WebSocket was opened. A client sends its
    /// CMI message immediately.
    #[must_use]
    pub fn new(role: Role, config: Config, now: Instant) -> Self {
        let mut config = config.clamped();
        let mut connection = Self {
            role,
            hello: hello::Hello::new(config.trusted),
            pin: pin::Pin::new(core::mem::take(&mut config.own_pin)),
            timers: Timers {
                cmi: Some(now + config.cmi_timeout),
                ..Timers::default()
            },
            outputs: VecDeque::new(),
            state: match role {
                Role::Client => State::CmiClientWait,
                Role::Server => State::CmiServerWait,
            },
            config,
        };
        if role == Role::Client {
            connection.send(ShipMessage::CMI);
        }
        connection
    }

    /// Role of this node on the connection.
    #[must_use]
    pub const fn role(&self) -> Role {
        self.role
    }

    /// The current phase of the connection.
    #[must_use]
    pub const fn phase(&self) -> Phase {
        match self.state {
            State::CmiClientWait | State::CmiServerWait => Phase::Cmi,
            State::Hello => Phase::Hello,
            State::HandshakeListenProposal
            | State::HandshakeListenConfirm(_)
            | State::HandshakeListenChoice => Phase::ProtocolHandshake,
            State::PinVerification => Phase::PinVerification,
            State::DataExchange => Phase::DataExchange,
            State::Closing(_) => Phase::Closing,
            State::Closed => Phase::Closed,
        }
    }

    /// Next queued output, in the order it must be processed.
    pub fn poll_output(&mut self) -> Option<Output> {
        self.outputs.pop_front()
    }

    /// When [`Connection::handle_timeout`] must be called next, if at all.
    #[must_use]
    pub fn poll_timeout(&self) -> Option<Instant> {
        self.timers.next()
    }

    /// Processes one received WebSocket binary frame.
    pub fn handle_frame(&mut self, frame: &[u8], now: Instant) {
        match self.state {
            State::Closed => {}
            State::CmiClientWait | State::CmiServerWait => self.handle_cmi(frame, now),
            State::Hello
            | State::HandshakeListenProposal
            | State::HandshakeListenConfirm(_)
            | State::HandshakeListenChoice
            | State::PinVerification
            | State::DataExchange
            | State::Closing(_) => match ShipMessage::decode(frame) {
                Ok(message) => self.handle_message(message, now),
                // SHIP TS 13.4.2: unknown message types are silently discarded.
                Err(DecodeError::ReservedType(_)) => {}
                Err(_) => self.handle_invalid_message(),
            },
        }
    }

    /// Processes expired timers.
    pub fn handle_timeout(&mut self, now: Instant) {
        if expired(&mut self.timers.cmi, now) {
            self.finish(CloseReason::CmiTimeout);
        }
        self.hello_timeouts(now);
        if expired(&mut self.timers.handshake, now) {
            self.handshake_abort(HandshakeErrorCode::Timeout);
        }
        self.pin_timeouts(now);
        if expired(&mut self.timers.close, now) {
            if let State::Closing(reason) = self.state {
                self.finish(CloseReason::Terminated {
                    reason,
                    local: true,
                });
            }
        }
    }

    /// The underlying connection was closed.
    pub fn handle_transport_closed(&mut self) {
        if self.state != State::Closed {
            self.finish(CloseReason::TransportClosed);
        }
    }

    /// The peer is now trusted (e.g. the user verified its SKI). Has no effect once
    /// the Hello state is over.
    pub fn trust(&mut self, now: Instant) {
        self.hello_trust(now);
    }

    /// Ends the connection. During data exchange this is the regular termination
    /// with `reason`; before that, the connection is aborted (a peer that is waiting
    /// for trust in the Hello state is told so).
    pub fn close(&mut self, reason: ConnectionCloseReason, now: Instant) {
        match self.state {
            State::Closed | State::Closing(_) => {}
            State::DataExchange => {
                self.send(ShipMessage::End(ConnectionClose {
                    phase: ConnectionClosePhase::Announce,
                    max_time: Some(millis(self.config.close_timeout)),
                    reason: Some(reason),
                }));
                self.timers.close = Some(later(now, self.config.close_timeout));
                self.state = State::Closing(reason);
            }
            State::Hello => self.hello_abort(CloseReason::LocalAbort),
            State::CmiClientWait
            | State::CmiServerWait
            | State::HandshakeListenProposal
            | State::HandshakeListenConfirm(_)
            | State::HandshakeListenChoice
            | State::PinVerification => self.finish(CloseReason::LocalAbort),
        }
    }

    /// Sends application data, e.g. a SPINE datagram with
    /// [`PROTOCOL_ID_SPINE`](crate::PROTOCOL_ID_SPINE).
    ///
    /// # Errors
    ///
    /// [`CommandError::NotReady`] outside the data exchange state.
    pub fn send_data(
        &mut self,
        protocol_id: impl Into<String>,
        payload: serde_json::Value,
    ) -> Result<(), CommandError> {
        if self.state != State::DataExchange {
            return Err(CommandError::NotReady);
        }
        self.send(ShipMessage::Data(Data {
            header: DataHeader {
                protocol_id: protocol_id.into(),
            },
            payload,
            extension: None,
        }));
        Ok(())
    }

    /// Asks the peer for its access methods; the answer arrives as
    /// [`Event::AccessMethods`].
    ///
    /// # Errors
    ///
    /// [`CommandError::NotReady`] outside the data exchange state.
    pub fn request_access_methods(&mut self) -> Result<(), CommandError> {
        if !matches!(self.state, State::DataExchange) {
            return Err(CommandError::NotReady);
        }
        self.send(ShipMessage::Control(ControlMessage::AccessMethodsRequest(
            AccessMethodsRequest {},
        )));
        Ok(())
    }

    /// Sends the PIN the peer expects (see [`Event::PeerPinState`]). The answer is a
    /// new [`Event::PeerPinState`], [`Event::DataExchangeReady`] or
    /// [`Event::RestrictionsChanged`] if the peer accepted it, or
    /// [`Event::PinRejected`].
    ///
    /// SHIP TS 12.5: only send a PIN to a peer whose public key the user verified
    /// (user trust level of at least 32), and discard the PIN afterwards.
    ///
    /// # Errors
    ///
    /// [`CommandError::PinNotExpected`] if the peer's PIN state is neither `Required`
    /// nor `Optional`, or the connection is closing.
    pub fn send_pin(&mut self, pin: &NodePin, now: Instant) -> Result<(), CommandError> {
        self.pin_send(pin, now)
    }

    fn send(&mut self, message: ShipMessage) {
        self.outputs.push_back(Output::Send(message));
    }

    fn emit(&mut self, event: Event) {
        self.outputs.push_back(Output::Event(event));
    }

    /// Ends the connection: no timers, no further processing.
    fn finish(&mut self, reason: CloseReason) {
        if self.state != State::Closed {
            self.state = State::Closed;
            self.timers = Timers::default();
            self.emit(Event::Closed(reason));
        }
    }

    /// SHIP TS 13.4.3. Only the first two octets are evaluated.
    fn handle_cmi(&mut self, frame: &[u8], now: Instant) {
        let valid = frame.first() == Some(&u8::from(MessageType::Init))
            && frame.get(1) == Some(&CMI_HEAD_CONNECTION_DATA_PREPARATION);
        self.timers.cmi = None;
        if self.state == State::CmiServerWait {
            // The server answers with CMI in any case.
            self.send(ShipMessage::CMI);
        }
        if valid {
            self.enter_hello(now);
        } else {
            self.finish(CloseReason::CmiFailed);
        }
    }

    fn handle_message(&mut self, message: ShipMessage, now: Instant) {
        match &self.state {
            State::Closed | State::CmiClientWait | State::CmiServerWait => {}
            State::Hello => self.hello_handle(message, now),
            State::HandshakeListenProposal
            | State::HandshakeListenConfirm(_)
            | State::HandshakeListenChoice => self.handshake_handle(message, now),
            State::PinVerification => self.pin_handle(message, now),
            State::DataExchange | State::Closing(_) => self.data_exchange_handle(message, now),
        }
    }

    /// A frame of a known type that could not be decoded.
    fn handle_invalid_message(&mut self) {
        match self.state {
            State::Hello => self.hello_abort(CloseReason::HelloProtocolError),
            State::HandshakeListenProposal
            | State::HandshakeListenConfirm(_)
            | State::HandshakeListenChoice => {
                self.handshake_abort(HandshakeErrorCode::UnexpectedMessage);
            }
            // Later states: the content may come from a newer specification version,
            // so it is skipped rather than treated as an error.
            State::CmiClientWait
            | State::CmiServerWait
            | State::PinVerification
            | State::DataExchange
            | State::Closing(_)
            | State::Closed => {}
        }
    }

    fn data_exchange_handle(&mut self, message: ShipMessage, now: Instant) {
        match message {
            ShipMessage::Data(data) => {
                if self.config.protocol_ids.contains(&data.header.protocol_id) {
                    self.emit(Event::Data(data));
                }
            }
            ShipMessage::Control(ControlMessage::AccessMethodsRequest(_)) => {
                let access_methods = self.config.access_methods.clone();
                self.send(ShipMessage::Control(ControlMessage::AccessMethods(
                    access_methods,
                )));
            }
            ShipMessage::Control(ControlMessage::AccessMethods(access_methods)) => {
                self.emit(Event::AccessMethods(access_methods));
            }
            ShipMessage::Control(
                message @ (ControlMessage::ConnectionPinState(_)
                | ControlMessage::ConnectionPinError(_)
                | ControlMessage::ConnectionPinInput(_)),
            ) => self.pin_control(message, now),
            ShipMessage::End(close) => self.close_received(close),
            // Messages of earlier states are not expected here and are ignored.
            ShipMessage::Control(_) | ShipMessage::Init { .. } => {}
        }
    }

    /// SHIP TS 13.4.7.1.2.
    fn close_received(&mut self, close: ConnectionClose) {
        let peer_reason = close.reason.unwrap_or(ConnectionCloseReason::Unspecific);
        match (close.phase, &self.state) {
            // Simultaneous termination: the more important reason wins.
            (ConnectionClosePhase::Announce, State::Closing(own)) => {
                let reason = if *own == ConnectionCloseReason::RemovedConnection {
                    *own
                } else {
                    peer_reason
                };
                self.send_close_confirm();
                self.finish(CloseReason::Terminated {
                    reason,
                    local: true,
                });
            }
            (ConnectionClosePhase::Announce, _) => {
                self.send_close_confirm();
                self.finish(CloseReason::Terminated {
                    reason: peer_reason,
                    local: false,
                });
            }
            (ConnectionClosePhase::Confirm, State::Closing(reason)) => {
                let reason = *reason;
                self.finish(CloseReason::Terminated {
                    reason,
                    local: true,
                });
            }
            // A confirmation nobody asked for: the peer is closing anyway.
            (ConnectionClosePhase::Confirm, _) => self.finish(CloseReason::Terminated {
                reason: peer_reason,
                local: false,
            }),
        }
    }

    fn send_close_confirm(&mut self) {
        self.send(ShipMessage::End(ConnectionClose {
            phase: ConnectionClosePhase::Confirm,
            max_time: None,
            reason: None,
        }));
    }
}
