//! Connection state "Hello" (SHIP TS 13.4.4.1).
//!
//! The basic state is READY if the peer is trusted and PENDING otherwise. Timers:
//! Wait-For-Ready (the peer must become ready in time), Send-Prolongation-Request
//! (ask the peer for more time before its timer expires) and Prolongation-Request-
//! Reply (the peer must answer a prolongation request).

use core::time::Duration;
use std::time::Instant;

use super::{CloseReason, Connection, State, expired, later, millis};
use crate::message::ShipMessage;
use crate::model::{ConnectionHello, ConnectionHelloPhase, ControlMessage};

/// `T_hello_prolong_thr_inc`.
const PROLONG_THRESHOLD: Duration = Duration::from_secs(30);
/// `T_hello_prolong_waiting_gap`.
const PROLONG_WAITING_GAP: Duration = Duration::from_secs(15);
/// `T_hello_prolong_min`.
const PROLONG_MIN: Duration = Duration::from_secs(1);

#[derive(Debug)]
pub(super) struct Hello {
    /// Basic state READY (`true`) or PENDING (`false`).
    trusted: bool,
    /// A received hello message had phase "ready".
    peer_ready: bool,
    /// Last `waiting` value received from the peer.
    peer_waiting: Option<Duration>,
    prolongations_granted: u32,
}

impl Hello {
    pub(super) fn new(trusted: bool) -> Self {
        Self {
            trusted,
            peer_ready: false,
            peer_waiting: None,
            prolongations_granted: 0,
        }
    }
}

impl Connection {
    /// `SME_HELLO_STATE_READY_INIT` / `SME_HELLO_STATE_PENDING_INIT`.
    pub(super) fn enter_hello(&mut self, now: Instant) {
        self.state = State::Hello;
        // Not a SHIP timer: an untrusted peer could otherwise keep the connection
        // in the Hello state forever.
        self.timers.trust = self
            .config
            .trust_timeout
            .filter(|_| !self.hello.trusted)
            .map(|timeout| later(now, timeout));
        self.timers.wait_for_ready = Some(now + self.config.hello_timeout);
        self.timers.send_prolongation = None;
        self.timers.prolongation_reply = None;
        self.send_hello_update(now);
    }

    /// Common procedure for sending an SME "hello" update message.
    fn send_hello_update(&mut self, now: Instant) {
        let phase = if self.hello.trusted {
            ConnectionHelloPhase::Ready
        } else {
            ConnectionHelloPhase::Pending
        };
        let waiting = self
            .timers
            .wait_for_ready
            .map(|deadline| millis(deadline.saturating_duration_since(now)));
        self.send_hello(ConnectionHello {
            phase,
            waiting,
            prolongation_request: None,
        });
    }

    fn send_hello(&mut self, hello: ConnectionHello) {
        self.send(ShipMessage::Control(ControlMessage::ConnectionHello(hello)));
    }

    pub(super) fn hello_handle(&mut self, message: ShipMessage, now: Instant) {
        let ShipMessage::Control(ControlMessage::ConnectionHello(hello)) = message else {
            return self.hello_abort(CloseReason::HelloProtocolError);
        };
        if hello.phase == ConnectionHelloPhase::Aborted {
            return self.hello_abort(CloseReason::HelloAbortedByPeer);
        }
        let prolongation_request = hello.prolongation_request == Some(true);
        let waiting = hello.waiting.map(|ms| Duration::from_millis(ms.into()));

        if self.hello.trusted {
            // SME_HELLO_STATE_READY_LISTEN
            match hello.phase {
                ConnectionHelloPhase::Ready => self.hello_ok(now),
                ConnectionHelloPhase::Pending if prolongation_request => {
                    self.decide_prolongation();
                    self.send_hello_update(now);
                }
                // "aborted" was handled above.
                ConnectionHelloPhase::Pending | ConnectionHelloPhase::Aborted => {}
            }
            return;
        }

        // SME_HELLO_STATE_PENDING_LISTEN
        match (hello.phase, waiting, prolongation_request) {
            (ConnectionHelloPhase::Ready, Some(waiting), _) => {
                self.timers.wait_for_ready = None;
                self.timers.prolongation_reply = None;
                self.hello.peer_ready = true;
                self.schedule_prolongation_request(waiting, now);
            }
            (ConnectionHelloPhase::Pending, Some(waiting), false) => {
                self.timers.prolongation_reply = None;
                self.schedule_prolongation_request(waiting, now);
            }
            (ConnectionHelloPhase::Pending, None, true) => {
                self.decide_prolongation();
                self.send_hello_update(now);
            }
            // Includes "ready" without "waiting".
            _ => self.hello_abort(CloseReason::HelloProtocolError),
        }
    }

    /// (Re)starts Send-Prolongation-Request-Timer from the peer's `waiting` value.
    fn schedule_prolongation_request(&mut self, waiting: Duration, now: Instant) {
        self.hello.peer_waiting = Some(waiting);
        self.timers.send_prolongation = (waiting >= PROLONG_THRESHOLD)
            .then(|| waiting.saturating_sub(PROLONG_WAITING_GAP))
            .filter(|delay| *delay >= PROLONG_MIN)
            .map(|delay| now + delay);
    }

    /// Common procedure to decide an incoming prolongation request.
    fn decide_prolongation(&mut self) {
        let granted = self.hello.prolongations_granted;
        if self
            .config
            .max_prolongations
            .is_none_or(|max| granted < max)
        {
            self.hello.prolongations_granted += 1;
            if let Some(deadline) = &mut self.timers.wait_for_ready {
                *deadline = later(*deadline, self.config.hello_timeout);
            }
        }
    }

    /// `SME_HELLO_STATE_READY_TIMEOUT` / `SME_HELLO_STATE_PENDING_TIMEOUT`.
    pub(super) fn hello_timeouts(&mut self, now: Instant) {
        if self.state != State::Hello {
            return;
        }
        if expired(&mut self.timers.trust, now)
            || expired(&mut self.timers.wait_for_ready, now)
            || expired(&mut self.timers.prolongation_reply, now)
        {
            return self.hello_abort(CloseReason::HelloTimeout);
        }
        if expired(&mut self.timers.send_prolongation, now) {
            self.send_hello(ConnectionHello {
                phase: ConnectionHelloPhase::Pending,
                waiting: None,
                prolongation_request: Some(true),
            });
            let reply_timeout = self.hello.peer_waiting.unwrap_or_else(|| {
                self.timers
                    .wait_for_ready
                    .map_or(self.config.hello_timeout, |deadline| {
                        deadline.saturating_duration_since(now).mul_f64(1.1)
                    })
            });
            self.timers.prolongation_reply = Some(now + reply_timeout);
        }
    }

    /// Switch from PENDING to READY.
    pub(super) fn hello_trust(&mut self, now: Instant) {
        if self.hello.trusted {
            return;
        }
        self.hello.trusted = true;
        self.timers.trust = None;
        if self.state != State::Hello {
            // Still in CMI: Hello will start in READY.
            return;
        }
        self.timers.send_prolongation = None;
        self.timers.prolongation_reply = None;
        self.send_hello_update(now);
        if self.hello.peer_ready {
            self.hello_ok(now);
        }
    }

    /// Common "abort" procedure.
    pub(super) fn hello_abort(&mut self, reason: CloseReason) {
        self.send_hello(ConnectionHello {
            phase: ConnectionHelloPhase::Aborted,
            waiting: None,
            prolongation_request: None,
        });
        self.finish(reason);
    }

    /// State `HELLO_OK`: continue with the protocol handshake.
    fn hello_ok(&mut self, now: Instant) {
        self.timers.wait_for_ready = None;
        self.timers.send_prolongation = None;
        self.timers.prolongation_reply = None;
        self.enter_handshake(now);
    }
}
