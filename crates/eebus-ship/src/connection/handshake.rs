//! Connection state "Protocol handshake" (SHIP TS 13.4.4.2).
//!
//! The client announces its highest SHIP version and its formats, the server selects
//! a version and one format, and the client confirms by echoing the selection. This
//! implementation supports SHIP 1.0 with JSON-UTF8 only.

use core::time::Duration;
use std::time::Instant;

use super::{CloseReason, Connection, Role, State};
use crate::message::ShipMessage;
use crate::model::{
    ControlMessage, HandshakeErrorCode, MessageProtocolFormats, MessageProtocolHandshake,
    MessageProtocolHandshakeError, ProtocolHandshakeType,
};
use crate::{FORMAT_JSON_UTF8, SHIP_VERSION};

/// Default of the handshake Wait-Timer.
const WAIT: Duration = Duration::from_secs(10);

fn handshake(handshake_type: ProtocolHandshakeType) -> MessageProtocolHandshake {
    MessageProtocolHandshake {
        handshake_type,
        version: SHIP_VERSION,
        formats: MessageProtocolFormats {
            format: vec![FORMAT_JSON_UTF8.to_owned()],
        },
    }
}

impl Connection {
    /// `SME_PROT_H_STATE_SERVER_INIT` / `SME_PROT_H_STATE_CLIENT_INIT`.
    pub(super) fn enter_handshake(&mut self, now: Instant) {
        self.timers.handshake = Some(now + WAIT);
        self.state = match self.role {
            Role::Server => State::HandshakeListenProposal,
            Role::Client => {
                self.send_handshake(handshake(ProtocolHandshakeType::AnnounceMax));
                State::HandshakeListenChoice
            }
        };
    }

    fn send_handshake(&mut self, handshake: MessageProtocolHandshake) {
        self.send(ShipMessage::Control(
            ControlMessage::MessageProtocolHandshake(handshake),
        ));
    }

    pub(super) fn handshake_handle(&mut self, message: ShipMessage, now: Instant) {
        let received = match message {
            ShipMessage::Control(ControlMessage::MessageProtocolHandshake(received)) => received,
            ShipMessage::Control(ControlMessage::MessageProtocolHandshakeError(error)) => {
                return self.finish(CloseReason::HandshakeFailed {
                    error: error.error,
                    local: false,
                });
            }
            ShipMessage::Init { .. }
            | ShipMessage::Data(_)
            | ShipMessage::End(_)
            | ShipMessage::Control(
                ControlMessage::ConnectionHello(_)
                | ControlMessage::ConnectionPinState(_)
                | ControlMessage::ConnectionPinInput(_)
                | ControlMessage::ConnectionPinError(_)
                | ControlMessage::AccessMethodsRequest(_)
                | ControlMessage::AccessMethods(_),
            ) => return self.handshake_abort(HandshakeErrorCode::UnexpectedMessage),
        };
        self.timers.handshake = None;

        match core::mem::replace(&mut self.state, State::HandshakeListenProposal) {
            // SME_PROT_H_STATE_SERVER_LISTEN_PROPOSAL
            State::HandshakeListenProposal => {
                // A client supports every version from 1.0 up to the one it announces.
                let version_ok = received.version >= SHIP_VERSION;
                let format_ok = received
                    .formats
                    .format
                    .iter()
                    .any(|f| f == FORMAT_JSON_UTF8);
                if !(version_ok && format_ok) {
                    return self.handshake_abort(HandshakeErrorCode::SelectionMismatch);
                }
                let selection = handshake(ProtocolHandshakeType::Select);
                self.send_handshake(selection.clone());
                self.timers.handshake = Some(now + WAIT);
                self.state = State::HandshakeListenConfirm(selection);
            }
            // SME_PROT_H_STATE_SERVER_LISTEN_CONFIRM
            State::HandshakeListenConfirm(selection) => {
                if received == selection {
                    self.handshake_ok(now);
                } else {
                    self.handshake_abort(HandshakeErrorCode::SelectionMismatch);
                }
            }
            // SME_PROT_H_STATE_CLIENT_LISTEN_CHOICE
            State::HandshakeListenChoice => {
                if received == handshake(ProtocolHandshakeType::Select) {
                    // Echoing the selection confirms it.
                    self.send_handshake(received);
                    self.handshake_ok(now);
                } else {
                    self.handshake_abort(HandshakeErrorCode::SelectionMismatch);
                }
            }
            // Only called in the handshake states; anything else is left untouched.
            other @ (State::CmiClientWait
            | State::CmiServerWait
            | State::Hello
            | State::PinVerification
            | State::DataExchange
            | State::Closing(_)
            | State::Closed) => self.state = other,
        }
    }

    /// Common "abort" procedure.
    pub(super) fn handshake_abort(&mut self, error: HandshakeErrorCode) {
        self.timers.handshake = None;
        self.send(ShipMessage::Control(
            ControlMessage::MessageProtocolHandshakeError(MessageProtocolHandshakeError { error }),
        ));
        self.finish(CloseReason::HandshakeFailed { error, local: true });
    }

    /// `SME_PROT_H_STATE_CLIENT_OK` / `SME_PROT_H_STATE_SERVER_OK`.
    fn handshake_ok(&mut self, now: Instant) {
        self.enter_pin_verification(now);
    }
}
