//! Connection state machine tests: a client and a server `Connection` talk to each
//! other through encoded frames, with a simulated clock.

use core::time::Duration;
use std::time::Instant;

use eebus_ship::connection::{
    CloseReason, CommandError, Config, Event, Output, OwnPin, Phase, PinAttempts, PinCheck,
    Restrictions,
};
use eebus_ship::model::*;
use eebus_ship::{Connection, NodePin, PROTOCOL_ID_SPINE, Role, ShipMessage};
use serde_json::json;

/// Records what one side sent and which events it emitted.
#[derive(Default)]
struct Log {
    sent: Vec<ShipMessage>,
    events: Vec<Event>,
}

impl Log {
    fn closed(&self) -> Option<CloseReason> {
        self.events.iter().find_map(|event| {
            if let Event::Closed(reason) = event {
                Some(*reason)
            } else {
                None
            }
        })
    }

    fn hellos(&self) -> Vec<&ConnectionHello> {
        self.sent
            .iter()
            .filter_map(|message| {
                if let ShipMessage::Control(ControlMessage::ConnectionHello(hello)) = message {
                    Some(hello)
                } else {
                    None
                }
            })
            .collect()
    }

    fn pin_states(&self) -> Vec<ConnectionPinState> {
        self.sent
            .iter()
            .filter_map(|message| {
                if let ShipMessage::Control(ControlMessage::ConnectionPinState(state)) = message {
                    Some(*state)
                } else {
                    None
                }
            })
            .collect()
    }

    fn pin_attempts(&self) -> Vec<PinAttempts> {
        self.events
            .iter()
            .filter_map(|event| {
                if let Event::PinAttempts(attempts) = event {
                    Some(*attempts)
                } else {
                    None
                }
            })
            .collect()
    }
}

struct Pair {
    now: Instant,
    client: Connection,
    server: Connection,
    client_log: Log,
    server_log: Log,
}

fn config(trusted: bool) -> Config {
    let mut config = Config::new("Test-Node-1");
    config.trusted = trusted;
    config
}

impl Pair {
    fn new(client: Config, server: Config) -> Self {
        let now = Instant::now();
        let mut pair = Self {
            now,
            client: Connection::new(Role::Client, client, now),
            server: Connection::new(Role::Server, server, now),
            client_log: Log::default(),
            server_log: Log::default(),
        };
        pair.pump();
        pair
    }

    fn trusted() -> Self {
        Self::new(config(true), config(true))
    }

    /// Delivers queued messages in both directions until nothing is left.
    fn pump(&mut self) {
        loop {
            let mut progress = false;
            while let Some(output) = self.client.poll_output() {
                progress = true;
                match output {
                    Output::Send(message) => {
                        self.server.handle_frame(&message.encode(), self.now);
                        self.client_log.sent.push(message);
                    }
                    Output::Event(event) => self.client_log.events.push(event),
                }
            }
            while let Some(output) = self.server.poll_output() {
                progress = true;
                match output {
                    Output::Send(message) => {
                        self.client.handle_frame(&message.encode(), self.now);
                        self.server_log.sent.push(message);
                    }
                    Output::Event(event) => self.server_log.events.push(event),
                }
            }
            if !progress {
                break;
            }
        }
    }

    /// Moves the clock forward, firing every timer that expires on the way.
    fn advance(&mut self, duration: Duration) {
        let end = self.now + duration;
        while let Some(deadline) = [self.client.poll_timeout(), self.server.poll_timeout()]
            .into_iter()
            .flatten()
            .min()
            .filter(|deadline| *deadline <= end)
        {
            self.now = deadline;
            self.client.handle_timeout(self.now);
            self.server.handle_timeout(self.now);
            self.pump();
        }
        self.now = end;
    }
}

fn ready(log: &Log) -> bool {
    log.events
        .contains(&Event::DataExchangeReady(Restrictions::default()))
}

#[expect(clippy::unwrap_used, reason = "test helper: a failure fails the test")]
fn pin(text: &str) -> NodePin {
    text.parse().unwrap()
}

fn with_pin(own_pin: OwnPin) -> Config {
    let mut config = config(true);
    config.own_pin = own_pin;
    config
}

fn state(pin_state: PinState, input_permission: Option<PinInputPermission>) -> ConnectionPinState {
    ConnectionPinState {
        pin_state,
        input_permission,
    }
}

fn attempts(failed: u32, penalty_secs: u64) -> PinAttempts {
    PinAttempts {
        failed,
        penalty: Duration::from_secs(penalty_secs),
    }
}

const OK: Option<PinInputPermission> = Some(PinInputPermission::Ok);
const BUSY: Option<PinInputPermission> = Some(PinInputPermission::Busy);

#[test]
fn trusted_peers_reach_data_exchange() {
    let pair = Pair::trusted();
    assert_eq!(pair.client.phase(), Phase::DataExchange);
    assert_eq!(pair.server.phase(), Phase::DataExchange);
    assert!(ready(&pair.client_log) && ready(&pair.server_log));

    // The client's messages, in order (SHIP TS 13.4.3 - 13.4.4.3).
    let hello = |waiting| {
        ShipMessage::Control(ControlMessage::ConnectionHello(ConnectionHello {
            phase: ConnectionHelloPhase::Ready,
            waiting: Some(waiting),
            prolongation_request: None,
        }))
    };
    let handshake = |handshake_type| {
        ShipMessage::Control(ControlMessage::MessageProtocolHandshake(
            MessageProtocolHandshake {
                handshake_type,
                version: ProtocolVersion { major: 1, minor: 0 },
                formats: MessageProtocolFormats {
                    format: vec!["JSON-UTF8".to_owned()],
                },
            },
        ))
    };
    let pin_none = ShipMessage::Control(ControlMessage::ConnectionPinState(ConnectionPinState {
        pin_state: PinState::None,
        input_permission: None,
    }));
    assert_eq!(
        pair.client_log.sent,
        vec![
            ShipMessage::CMI,
            hello(120_000),
            handshake(ProtocolHandshakeType::AnnounceMax),
            handshake(ProtocolHandshakeType::Select),
            pin_none.clone(),
        ]
    );
    assert_eq!(
        pair.server_log.sent,
        vec![
            ShipMessage::CMI,
            hello(120_000),
            handshake(ProtocolHandshakeType::Select),
            pin_none,
        ]
    );
    assert_eq!(pair.client.poll_timeout(), None, "no timer left running");
}

#[test]
fn data_and_access_methods() {
    let mut pair = Pair::trusted();
    let payload = json!({"datagram": [{"header": []}, {"payload": []}]});
    pair.client
        .send_data(PROTOCOL_ID_SPINE, payload.clone())
        .unwrap();
    pair.client
        .send_data("unknown-protocol", json!({}))
        .unwrap();
    pair.server.request_access_methods().unwrap();
    pair.pump();

    let received: Vec<_> = pair
        .server_log
        .events
        .iter()
        .filter_map(|e| {
            if let Event::Data(data) = e {
                Some(data)
            } else {
                None
            }
        })
        .collect();
    assert_eq!(
        received.len(),
        1,
        "data with an unknown protocolId is skipped"
    );
    assert_eq!(received[0].header.protocol_id, PROTOCOL_ID_SPINE);
    assert_eq!(received[0].payload, payload);

    assert!(
        pair.server_log
            .events
            .contains(&Event::AccessMethods(AccessMethods {
                id: "Test-Node-1".to_owned(),
                dns_sd_mdns: Some(DnsSdMdns {}),
                dns: None,
            }))
    );
}

#[test]
fn regular_termination() {
    let mut pair = Pair::trusted();
    pair.client
        .close(ConnectionCloseReason::RemovedConnection, pair.now);
    pair.pump();

    assert_eq!(
        pair.client_log.sent.last(),
        Some(&ShipMessage::End(ConnectionClose {
            phase: ConnectionClosePhase::Announce,
            max_time: Some(500),
            reason: Some(ConnectionCloseReason::RemovedConnection),
        }))
    );
    assert_eq!(
        pair.server_log.sent.last(),
        Some(&ShipMessage::End(ConnectionClose {
            phase: ConnectionClosePhase::Confirm,
            max_time: None,
            reason: None,
        }))
    );
    let reason = ConnectionCloseReason::RemovedConnection;
    assert_eq!(
        pair.client_log.closed(),
        Some(CloseReason::Terminated {
            reason,
            local: true
        })
    );
    assert_eq!(
        pair.server_log.closed(),
        Some(CloseReason::Terminated {
            reason,
            local: false
        })
    );
    assert_eq!(
        pair.client.send_data(PROTOCOL_ID_SPINE, json!({})),
        Err(CommandError::NotReady)
    );
}

#[test]
fn termination_without_confirmation_times_out() {
    let mut pair = Pair::trusted();
    let now = pair.now;
    let client = &mut pair.client;

    // The announcement is never delivered, so no confirmation comes back.
    client.close(ConnectionCloseReason::Unspecific, now);
    assert_eq!(client.phase(), Phase::Closing);
    let deadline = client.poll_timeout().unwrap();
    assert_eq!(deadline, now + Duration::from_millis(500));
    client.handle_timeout(deadline);
    let outputs: Vec<_> = core::iter::from_fn(|| client.poll_output()).collect();
    assert_eq!(
        outputs.last(),
        Some(&Output::Event(Event::Closed(CloseReason::Terminated {
            reason: ConnectionCloseReason::Unspecific,
            local: true
        })))
    );
}

#[test]
fn simultaneous_termination_keeps_the_more_important_reason() {
    let mut pair = Pair::trusted();
    pair.client
        .close(ConnectionCloseReason::Unspecific, pair.now);
    pair.server
        .close(ConnectionCloseReason::RemovedConnection, pair.now);
    pair.pump();
    let removed = CloseReason::Terminated {
        reason: ConnectionCloseReason::RemovedConnection,
        local: true,
    };
    assert_eq!(pair.client_log.closed(), Some(removed));
    assert_eq!(pair.server_log.closed(), Some(removed));
}

#[test]
fn pending_peer_requests_prolongation_until_trusted() {
    // The server does not trust the client yet (e.g. waiting for the user).
    let mut pair = Pair::new(config(true), config(false));
    assert_eq!(pair.server.phase(), Phase::Hello);
    assert_eq!(
        pair.server_log.hellos()[0],
        &ConnectionHello {
            phase: ConnectionHelloPhase::Pending,
            waiting: Some(120_000),
            prolongation_request: None,
        }
    );

    // The client granted 120 s; 15 s before that runs out the server asks for more.
    pair.advance(Duration::from_secs(105));
    assert_eq!(
        pair.server_log.hellos().last().unwrap(),
        &&ConnectionHello {
            phase: ConnectionHelloPhase::Pending,
            waiting: None,
            prolongation_request: Some(true),
        }
    );
    // The client extends its timer by T_hello_inc and reports the new remaining time.
    assert_eq!(
        pair.client_log.hellos().last().unwrap().waiting,
        Some(135_000)
    );

    // Much later (after more prolongations) the user accepts the client.
    pair.advance(Duration::from_secs(400));
    assert_eq!(pair.client.phase(), Phase::Hello);
    pair.server.trust(pair.now);
    pair.pump();
    assert!(ready(&pair.client_log) && ready(&pair.server_log));
}

#[test]
fn hello_times_out_when_prolongations_are_exhausted() {
    let mut client = config(true);
    client.max_prolongations = Some(2);
    let mut pair = Pair::new(client, config(false));
    pair.advance(Duration::from_secs(600));

    assert_eq!(pair.client_log.closed(), Some(CloseReason::HelloTimeout));
    assert_eq!(
        pair.client_log.hellos().last().unwrap().phase,
        ConnectionHelloPhase::Aborted
    );
    assert_eq!(
        pair.server_log.closed(),
        Some(CloseReason::HelloAbortedByPeer)
    );
    // 120 s initial + 2 × 120 s granted.
    let requests = pair
        .server_log
        .hellos()
        .iter()
        .filter(|h| h.prolongation_request == Some(true))
        .count();
    assert_eq!(requests, 3, "the third request is refused");
}

#[test]
fn prolongations_are_limited_by_default() {
    // The server never trusts the client, and does not give up on its own.
    let mut server = config(false);
    server.trust_timeout = None;
    let mut pair = Pair::new(config(true), server);
    pair.advance(Duration::from_secs(60 * 60));

    assert_eq!(pair.client_log.closed(), Some(CloseReason::HelloTimeout));
    let requests = pair
        .server_log
        .hellos()
        .iter()
        .filter(|h| h.prolongation_request == Some(true))
        .count();
    assert_eq!(requests, 11, "the eleventh request is refused");
}

#[test]
fn an_untrusted_peer_waits_for_trust_at_most_the_trust_timeout() {
    // The client would wait forever; the server never trusts it.
    let mut client = config(true);
    client.max_prolongations = None;
    let mut pair = Pair::new(client, config(false));
    pair.advance(Duration::from_secs(10 * 60 - 1));
    assert_eq!(pair.server.phase(), Phase::Hello);

    pair.advance(Duration::from_secs(1));
    assert_eq!(pair.server_log.closed(), Some(CloseReason::HelloTimeout));
    assert_eq!(
        pair.client_log.closed(),
        Some(CloseReason::HelloAbortedByPeer)
    );
}

#[test]
fn durations_too_long_for_the_clock_do_not_end() {
    // A stored penalty and a PIN input time beyond what `Instant` can count.
    let check = PinCheck {
        pin: pin("12ABC34D"),
        attempts: PinAttempts {
            failed: 6,
            penalty: Duration::MAX,
        },
    };
    let mut client = config(true);
    client.pin_input_timeout = Some(Duration::MAX);
    let mut pair = Pair::new(client, with_pin(OwnPin::Required(check)));
    pair.advance(Duration::from_secs(365 * 86_400));
    assert_eq!(pair.client.phase(), Phase::PinVerification);
    assert_eq!(
        pair.server_log.pin_states(),
        vec![state(PinState::Required, BUSY)],
        "the penalty is still running"
    );

    // A closing time beyond what `Instant` can count.
    let mut client = config(true);
    client.close_timeout = Duration::MAX;
    let mut pair = Pair::new(client, config(true));
    pair.client
        .close(ConnectionCloseReason::Unspecific, pair.now);
    assert!(
        pair.client
            .poll_timeout()
            .is_some_and(|deadline| deadline > pair.now + Duration::from_secs(365 * 86_400))
    );
}

#[test]
fn rejecting_a_pending_peer_aborts_hello() {
    let mut pair = Pair::new(config(true), config(false));
    pair.server
        .close(ConnectionCloseReason::Unspecific, pair.now);
    pair.pump();
    assert_eq!(pair.server_log.closed(), Some(CloseReason::LocalAbort));
    assert_eq!(
        pair.client_log.closed(),
        Some(CloseReason::HelloAbortedByPeer)
    );
}

#[test]
fn cmi_timeout_and_failure() {
    let now = Instant::now();
    let mut server = Connection::new(Role::Server, config(true), now);
    assert_eq!(
        server.poll_output(),
        None,
        "the server waits for the client"
    );
    server.handle_timeout(now + Duration::from_secs(30));
    assert_eq!(
        server.poll_output(),
        Some(Output::Event(Event::Closed(CloseReason::CmiTimeout)))
    );

    // A server that receives something other than CMI answers with CMI and closes.
    let mut server = Connection::new(Role::Server, config(true), now);
    server.handle_frame(&[1, b'{', b'}'], now);
    assert_eq!(server.poll_output(), Some(Output::Send(ShipMessage::CMI)));
    assert_eq!(
        server.poll_output(),
        Some(Output::Event(Event::Closed(CloseReason::CmiFailed)))
    );
}

/// Feeds a fresh server through CMI and Hello, so the next frame is the client's
/// protocol handshake proposal.
fn server_in_handshake(now: Instant) -> Connection {
    server_with_config_in_handshake(config(true), now)
}

fn server_with_config_in_handshake(config: Config, now: Instant) -> Connection {
    let mut server = Connection::new(Role::Server, config, now);
    server.handle_frame(&ShipMessage::CMI.encode(), now);
    let hello = ShipMessage::Control(ControlMessage::ConnectionHello(ConnectionHello {
        phase: ConnectionHelloPhase::Ready,
        waiting: Some(60_000),
        prolongation_request: None,
    }));
    server.handle_frame(&hello.encode(), now);
    while server.poll_output().is_some() {}
    assert_eq!(server.phase(), Phase::ProtocolHandshake);
    server
}

#[test]
fn handshake_without_common_format_fails() {
    let now = Instant::now();
    let mut server = server_in_handshake(now);
    let proposal = ShipMessage::Control(ControlMessage::MessageProtocolHandshake(
        MessageProtocolHandshake {
            handshake_type: ProtocolHandshakeType::AnnounceMax,
            version: ProtocolVersion { major: 1, minor: 0 },
            formats: MessageProtocolFormats {
                format: vec!["JSON-UTF16".to_owned()],
            },
        },
    ));
    server.handle_frame(&proposal.encode(), now);
    assert_eq!(
        server.poll_output().map(|o| match o {
            Output::Send(m) => m.encode(),
            Output::Event(e) => panic!("unexpected {e:?}"),
        }),
        Some(b"\x01{\"messageProtocolHandshakeError\":[{\"error\":3}]}".to_vec())
    );
    assert_eq!(
        server.poll_output(),
        Some(Output::Event(Event::Closed(CloseReason::HandshakeFailed {
            error: HandshakeErrorCode::SelectionMismatch,
            local: true
        })))
    );
}

#[test]
fn handshake_timeout() {
    let now = Instant::now();
    let mut server = server_in_handshake(now);
    server.handle_timeout(now + Duration::from_secs(10));
    let outputs: Vec<_> = core::iter::from_fn(|| server.poll_output()).collect();
    assert_eq!(
        outputs,
        vec![
            Output::Send(ShipMessage::Control(
                ControlMessage::MessageProtocolHandshakeError(MessageProtocolHandshakeError {
                    error: HandshakeErrorCode::Timeout
                })
            )),
            Output::Event(Event::Closed(CloseReason::HandshakeFailed {
                error: HandshakeErrorCode::Timeout,
                local: true
            })),
        ]
    );
}

/// Runs a client against a scripted server up to PIN verification.
fn client_in_pin_verification(now: Instant) -> Connection {
    let mut client = Connection::new(Role::Client, config(true), now);
    client.handle_frame(&ShipMessage::CMI.encode(), now);
    client.handle_frame(
        &ShipMessage::Control(ControlMessage::ConnectionHello(ConnectionHello {
            phase: ConnectionHelloPhase::Ready,
            waiting: Some(60_000),
            prolongation_request: None,
        }))
        .encode(),
        now,
    );
    client.handle_frame(
        &ShipMessage::Control(ControlMessage::MessageProtocolHandshake(
            MessageProtocolHandshake {
                handshake_type: ProtocolHandshakeType::Select,
                version: ProtocolVersion { major: 1, minor: 0 },
                formats: MessageProtocolFormats {
                    format: vec!["JSON-UTF8".to_owned()],
                },
            },
        ))
        .encode(),
        now,
    );
    while client.poll_output().is_some() {}
    assert_eq!(client.phase(), Phase::PinVerification);
    client
}

/// Runs a server against a scripted client up to PIN verification, discarding the
/// server's own PIN state.
fn server_in_pin_verification(config: Config, now: Instant) -> Connection {
    let mut server = server_with_config_in_handshake(config, now);
    let handshake = |handshake_type| {
        ShipMessage::Control(ControlMessage::MessageProtocolHandshake(
            MessageProtocolHandshake {
                handshake_type,
                version: ProtocolVersion { major: 1, minor: 0 },
                formats: MessageProtocolFormats {
                    format: vec!["JSON-UTF8".to_owned()],
                },
            },
        ))
        .encode()
    };
    server.handle_frame(&handshake(ProtocolHandshakeType::AnnounceMax), now);
    server.handle_frame(&handshake(ProtocolHandshakeType::Select), now);
    while server.poll_output().is_some() {}
    assert_eq!(server.phase(), Phase::PinVerification);
    server
}

fn pin_state(pin_state: PinState, input_permission: Option<PinInputPermission>) -> Vec<u8> {
    ShipMessage::Control(ControlMessage::ConnectionPinState(state(
        pin_state,
        input_permission,
    )))
    .encode()
}

fn pin_input(pin: &str) -> Vec<u8> {
    ShipMessage::Control(ControlMessage::ConnectionPinInput(ConnectionPinInput {
        pin: pin.to_owned(),
    }))
    .encode()
}

#[test]
fn peer_requires_pin() {
    let now = Instant::now();
    let mut client = client_in_pin_verification(now);
    let required = state(PinState::Required, OK);
    client.handle_frame(
        &pin_state(required.pin_state, required.input_permission),
        now,
    );
    assert_eq!(
        client.poll_output(),
        Some(Output::Event(Event::PeerPinState(required)))
    );
    assert_eq!(client.phase(), Phase::PinVerification);
    assert_eq!(
        client.send_data(PROTOCOL_ID_SPINE, json!({})),
        Err(CommandError::NotReady)
    );

    client.send_pin(&pin("12ab c34d"), now).unwrap();
    assert_eq!(
        client.poll_output(),
        Some(Output::Send(ShipMessage::Control(
            ControlMessage::ConnectionPinInput(ConnectionPinInput {
                pin: "12ABC34D".to_owned()
            })
        )))
    );

    // Wrong PIN, then the right one.
    client.handle_frame(
        &ShipMessage::Control(ControlMessage::ConnectionPinError(ConnectionPinError {
            error: PinErrorCode::WrongPin,
        }))
        .encode(),
        now,
    );
    assert_eq!(
        client.poll_output(),
        Some(Output::Event(Event::PinRejected))
    );
    client.send_pin(&pin("12abc34e"), now).unwrap();
    client.poll_output();
    client.handle_frame(&pin_state(PinState::PinOk, None), now);
    assert_eq!(
        client.poll_output(),
        Some(Output::Event(Event::DataExchangeReady(
            Restrictions::default()
        )))
    );
    assert_eq!(client.phase(), Phase::DataExchange);
}

#[test]
fn peer_with_optional_pin_allows_restricted_data_exchange() {
    let now = Instant::now();
    let mut client = client_in_pin_verification(now);
    client.handle_frame(&pin_state(PinState::Optional, OK), now);
    let outputs: Vec<_> = core::iter::from_fn(|| client.poll_output()).collect();
    assert!(
        outputs.contains(&Output::Event(Event::DataExchangeReady(Restrictions {
            local: false,
            peer: true
        })))
    );
    assert_eq!(client.phase(), Phase::DataExchange);
}

#[test]
fn own_required_pin_blocks_data_exchange_until_verified() {
    let check = PinCheck::new(pin("12AB C34D"));
    let mut pair = Pair::new(config(true), with_pin(OwnPin::Required(check)));
    assert_eq!(pair.client.phase(), Phase::PinVerification);
    assert_eq!(pair.server.phase(), Phase::PinVerification);
    assert_eq!(
        pair.client_log.events,
        vec![Event::PeerPinState(state(PinState::Required, OK))]
    );
    assert_eq!(pair.server_log.events, vec![]);
    assert_eq!(
        (pair.client.poll_timeout(), pair.server.poll_timeout()),
        (None, None),
        "without pin_input_timeout both wait for the user indefinitely"
    );

    // The first invalid PINs are counted, without penalty.
    pair.client.send_pin(&pin("12ABC34E"), pair.now).unwrap();
    pair.pump();
    assert_eq!(pair.client_log.events.last(), Some(&Event::PinRejected));
    assert_eq!(
        pair.server_log.events,
        vec![Event::PinAttempts(attempts(1, 0))]
    );

    pair.client.send_pin(&pin("12ABC34D"), pair.now).unwrap();
    pair.pump();
    assert_eq!(
        pair.server_log.events[1..],
        [
            Event::PinVerified,
            Event::DataExchangeReady(Restrictions::default())
        ]
    );
    assert!(ready(&pair.client_log));
    assert_eq!(
        pair.server_log.pin_states(),
        vec![state(PinState::Required, OK), state(PinState::PinOk, None)]
    );
}

#[test]
fn own_optional_pin_restricts_data_exchange_until_verified() {
    let check = PinCheck::new(pin("5555AAAAFF"));
    let mut pair = Pair::new(config(true), with_pin(OwnPin::Optional(check)));
    assert_eq!(pair.client.phase(), Phase::DataExchange);
    assert_eq!(
        pair.server_log.events,
        vec![Event::DataExchangeReady(Restrictions {
            local: true,
            peer: false
        })]
    );
    assert_eq!(
        pair.client_log.events,
        vec![
            Event::PeerPinState(state(PinState::Optional, OK)),
            Event::DataExchangeReady(Restrictions {
                local: false,
                peer: true
            }),
        ]
    );

    // The PIN can still be sent during data exchange to lift the restrictions.
    pair.client
        .send_pin(&pin("5555 aaaa ff"), pair.now)
        .unwrap();
    pair.pump();
    assert_eq!(
        pair.server_log.events[1..],
        [
            Event::PinVerified,
            Event::RestrictionsChanged(Restrictions::default())
        ]
    );
    assert_eq!(
        pair.client_log.events.last(),
        Some(&Event::RestrictionsChanged(Restrictions::default()))
    );
}

#[test]
fn invalid_pins_impose_growing_penalties() {
    let mut server = with_pin(OwnPin::Required(PinCheck::new(pin("12ABC34D"))));
    // Below the minimum of SHIP TS 13.4.4.3.4: raised to 10 s.
    server.pin_penalty = Duration::from_secs(1);
    let mut pair = Pair::new(config(true), server);
    let wrong = pin("00000000");
    for _ in 0..3 {
        pair.client.send_pin(&wrong, pair.now).unwrap();
        pair.pump();
    }
    // The third invalid PIN starts a penalty: the server reports "busy".
    assert_eq!(
        pair.server_log.pin_attempts().last(),
        Some(&attempts(3, 10))
    );
    assert_eq!(
        pair.client_log.events.last(),
        Some(&Event::PeerPinState(state(PinState::Required, BUSY)))
    );

    // During the penalty even the valid PIN is neither evaluated nor counted.
    pair.client.send_pin(&pin("12ABC34D"), pair.now).unwrap();
    pair.pump();
    assert!(!pair.server_log.events.contains(&Event::PinVerified));
    assert_eq!(
        pair.server_log.pin_states().last(),
        Some(&state(PinState::Required, BUSY))
    );

    pair.advance(Duration::from_secs(10));
    assert_eq!(
        pair.client_log.events.last(),
        Some(&Event::PeerPinState(state(PinState::Required, OK)))
    );
    for penalty in [10, 10, 90] {
        pair.client.send_pin(&wrong, pair.now).unwrap();
        pair.pump();
        pair.advance(Duration::from_secs(penalty));
    }
    assert_eq!(
        pair.server_log.pin_attempts(),
        vec![
            attempts(1, 0),
            attempts(2, 0),
            attempts(3, 10),
            attempts(3, 0),
            attempts(4, 10),
            attempts(4, 0),
            attempts(5, 10),
            attempts(5, 0),
            attempts(6, 90),
            attempts(6, 0),
        ]
    );
    assert_eq!(pair.client.phase(), Phase::PinVerification, "still waiting");
}

#[test]
fn penalty_from_an_earlier_connection_is_served_first() {
    let check = PinCheck {
        pin: pin("12ABC34D"),
        attempts: attempts(6, 90),
    };
    let mut pair = Pair::new(config(true), with_pin(OwnPin::Required(check)));
    assert_eq!(
        pair.server_log.pin_states(),
        vec![state(PinState::Required, BUSY)]
    );
    pair.client.send_pin(&pin("12ABC34D"), pair.now).unwrap();
    pair.pump();
    assert!(!pair.server_log.events.contains(&Event::PinVerified));

    pair.advance(Duration::from_secs(90));
    assert_eq!(pair.server_log.pin_attempts(), vec![attempts(6, 0)]);
    pair.client.send_pin(&pin("12ABC34D"), pair.now).unwrap();
    pair.pump();
    assert!(ready(&pair.client_log) && ready(&pair.server_log));
}

#[test]
fn peer_that_sent_the_pin_before_gets_pin_ok() {
    let pair = Pair::new(config(true), with_pin(OwnPin::Verified));
    assert_eq!(
        pair.server_log.pin_states(),
        vec![state(PinState::PinOk, None)]
    );
    assert!(ready(&pair.client_log) && ready(&pair.server_log));
}

#[test]
fn pin_input_is_evaluated_after_the_peer_pin_state_and_ignores_case() {
    let now = Instant::now();
    let check = PinCheck::new(pin("12ABC34D"));
    let mut server = server_in_pin_verification(with_pin(OwnPin::Required(check)), now);

    // SME_PIN_STATE_ASK_INIT: nothing but the peer's PIN state is evaluated first.
    server.handle_frame(&pin_input("12abc34d"), now);
    assert_eq!(server.poll_output(), None);

    server.handle_frame(&pin_state(PinState::None, None), now);
    server.handle_frame(&pin_input("12abc34d"), now);
    let outputs: Vec<_> = core::iter::from_fn(|| server.poll_output()).collect();
    assert_eq!(
        outputs,
        vec![
            Output::Send(ShipMessage::Control(ControlMessage::ConnectionPinState(
                state(PinState::PinOk, None)
            ))),
            Output::Event(Event::PinVerified),
            Output::Event(Event::DataExchangeReady(Restrictions::default())),
        ]
    );
}

#[test]
fn pin_input_timeout_closes_the_connection() {
    let mut client = config(true);
    client.pin_input_timeout = Some(Duration::from_secs(120));
    let check = PinCheck::new(pin("12ABC34D"));
    let mut pair = Pair::new(client, with_pin(OwnPin::Required(check)));
    pair.advance(Duration::from_secs(119));
    assert_eq!(pair.client.phase(), Phase::PinVerification);
    pair.advance(Duration::from_secs(1));
    assert_eq!(pair.client_log.closed(), Some(CloseReason::PinInputTimeout));
}

#[test]
fn invalid_peer_pin_state_and_timeout() {
    let now = Instant::now();
    // "required" without inputPermission violates SHIP TS 13.4.4.3.5.1.
    let mut client = client_in_pin_verification(now);
    client.handle_frame(&pin_state(PinState::Required, None), now);
    assert_eq!(
        client.poll_output(),
        Some(Output::Event(Event::Closed(CloseReason::PinProtocolError)))
    );

    // No PIN state within 10 s.
    let mut client = client_in_pin_verification(now);
    client.handle_timeout(now + Duration::from_secs(10));
    assert_eq!(
        client.poll_output(),
        Some(Output::Event(Event::Closed(CloseReason::PinTimeout)))
    );
}

#[test]
fn transport_closed() {
    let mut pair = Pair::trusted();
    pair.server.handle_transport_closed();
    pair.pump();
    assert_eq!(pair.server_log.closed(), Some(CloseReason::TransportClosed));
    assert_eq!(pair.server.phase(), Phase::Closed);
}
