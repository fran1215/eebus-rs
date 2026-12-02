//! Connection policy tests: retries, double connections, limits and auto accept, with a
//! simulated clock.
#![expect(clippy::unwrap_used, reason = "test helpers panic to fail the test")]

use core::net::{IpAddr, Ipv4Addr};
use core::num::NonZeroUsize;
use core::time::Duration;
use std::time::Instant;

use eebus_ship::Ski;
use eebus_ship::connection::{CloseReason, Role};
use eebus_ship::model::ConnectionCloseReason;
use eebus_ship::peers::{
    Action, ConnectionId, ConnectionLimit, Endpoint, PeerTrust, Peers, PeersConfig,
};

const fn ski(byte: u8) -> Ski {
    Ski::from_bytes([byte; 20])
}

/// This node's SKI is in the middle: `ski(1)` is smaller, `ski(9)` bigger.
const OWN: Ski = ski(5);

fn endpoint(port: u16) -> Endpoint {
    Endpoint {
        host: format!("node-{port}.local."),
        port,
        addresses: vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
        path: "/ship/".to_owned(),
    }
}

struct Sim {
    now: Instant,
    peers: Peers,
}

impl Sim {
    fn new(config: PeersConfig) -> Self {
        Self {
            now: Instant::now(),
            peers: Peers::new(OWN, config, 42),
        }
    }

    fn actions(&mut self) -> Vec<Action> {
        core::iter::from_fn(|| self.peers.poll_action()).collect()
    }

    /// Advances to the next timer (at most `limit` ahead) and returns the actions and
    /// how long it took.
    fn next(&mut self, limit: Duration) -> (Duration, Vec<Action>) {
        let start = self.now;
        let deadline = self.peers.poll_timeout().unwrap();
        assert!(deadline <= start + limit, "nothing due within {limit:?}");
        self.now = deadline.max(start);
        self.peers.handle_timeout(self.now);
        (self.now - start, self.actions())
    }

    fn open(&mut self, peer: Ski, role: Role) -> ConnectionId {
        let admission = self.peers.connection_opened(peer, role, self.now).unwrap();
        admission.id
    }
}

fn connect(peer: Ski, port: u16) -> Action {
    Action::Connect {
        ski: peer,
        endpoint: endpoint(port),
    }
}

fn secs(secs: u64) -> Duration {
    Duration::from_secs(secs)
}

#[test]
fn connects_to_registered_online_nodes_with_growing_delays() {
    let mut sim = Sim::new(PeersConfig::default());
    let peer = ski(9);
    sim.peers.register(peer, sim.now);
    assert_eq!(sim.peers.poll_timeout(), None, "not online yet");

    sim.peers.discovered(peer, endpoint(4711), false, sim.now);
    let (waited, actions) = sim.next(secs(3));
    assert!(waited < secs(3));
    assert_eq!(actions, [connect(peer, 4711)]);
    assert_eq!(sim.peers.poll_timeout(), None, "one attempt at a time");

    // Failures: 3-10 s, then 10-20 s from then on.
    for range in [secs(3)..secs(10), secs(10)..secs(20), secs(10)..secs(20)] {
        sim.peers.connect_failed(peer, sim.now);
        let (waited, actions) = sim.next(range.end);
        assert!(range.contains(&waited), "{waited:?} not in {range:?}");
        assert_eq!(actions, [connect(peer, 4711)]);
    }

    // Success resets the sequence; a later drop is retried within 0-3 s.
    let id = sim.open(peer, Role::Client);
    sim.peers.data_exchange_started(id);
    sim.peers
        .connection_closed(id, CloseReason::TransportClosed, sim.now);
    let (waited, _) = sim.next(secs(3));
    assert!(waited < secs(3));
}

#[test]
fn offline_or_unregistered_nodes_are_not_connected() {
    let mut sim = Sim::new(PeersConfig::default());
    let peer = ski(9);
    sim.peers.discovered(peer, endpoint(4711), true, sim.now);
    assert_eq!(sim.peers.poll_timeout(), None, "not registered");

    sim.peers.register(peer, sim.now);
    assert!(sim.peers.poll_timeout().is_some());
    sim.peers.lost(peer, sim.now);
    assert_eq!(sim.peers.poll_timeout(), None, "offline");
}

#[test]
fn regular_termination_is_not_followed_by_an_immediate_reconnection() {
    let mut sim = Sim::new(PeersConfig::default());
    let peer = ski(9);
    sim.peers.register(peer, sim.now);
    sim.peers.discovered(peer, endpoint(4711), false, sim.now);
    sim.next(secs(3));
    let id = sim.open(peer, Role::Client);
    sim.peers.data_exchange_started(id);

    let terminated = CloseReason::Terminated {
        reason: ConnectionCloseReason::Unspecific,
        local: false,
    };
    sim.peers.connection_closed(id, terminated, sim.now);
    let (waited, actions) = sim.next(secs(10));
    assert!(waited >= secs(3), "waited only {waited:?}");
    assert_eq!(actions, [connect(peer, 4711)]);
}

#[test]
fn stops_after_hello_abort_until_the_peer_accepts_registrations() {
    let mut sim = Sim::new(PeersConfig::default());
    let peer = ski(9);
    sim.peers.register(peer, sim.now);
    sim.peers.discovered(peer, endpoint(4711), false, sim.now);
    sim.next(secs(3));
    let id = sim.open(peer, Role::Client);
    sim.peers
        .connection_closed(id, CloseReason::HelloAbortedByPeer, sim.now);
    assert_eq!(sim.peers.poll_timeout(), None, "SHIP TS 5: no retry");

    // The peer now announces register=true: SHIP TS 5 requires a retry.
    sim.peers.discovered(peer, endpoint(4711), true, sim.now);
    assert_eq!(sim.next(secs(20)).1, [connect(peer, 4711)]);
}

#[test]
fn removed_by_the_peer_stops_reconnecting_until_registered_again() {
    let mut sim = Sim::new(PeersConfig::default());
    let peer = ski(9);
    sim.peers.register(peer, sim.now);
    sim.peers.discovered(peer, endpoint(4711), true, sim.now);
    sim.next(secs(3));
    let id = sim.open(peer, Role::Client);
    let removed = CloseReason::Terminated {
        reason: ConnectionCloseReason::RemovedConnection,
        local: false,
    };
    sim.peers.connection_closed(id, removed, sim.now);
    assert_eq!(sim.peers.poll_timeout(), None);

    sim.peers.register(peer, sim.now);
    assert!(sim.peers.poll_timeout().is_some());
}

#[test]
fn unknown_nodes_wait_until_registered() {
    let mut sim = Sim::new(PeersConfig::default());
    let peer = ski(9);
    let admission = sim
        .peers
        .connection_opened(peer, Role::Server, sim.now)
        .unwrap();
    assert_eq!(admission.trust, PeerTrust::Unknown);

    sim.peers.register(peer, sim.now);
    assert_eq!(sim.actions(), [Action::Trust(admission.id)]);

    sim.peers.unregister(peer);
    assert_eq!(
        sim.actions(),
        [Action::Close {
            id: admission.id,
            reason: ConnectionCloseReason::RemovedConnection
        }]
    );
    assert!(!sim.peers.is_registered(peer));
}

#[test]
fn bigger_ski_keeps_the_most_recent_connection() {
    let mut sim = Sim::new(PeersConfig::default());
    let smaller = ski(1);
    sim.peers.register(smaller, sim.now);
    let old = sim.open(smaller, Role::Client);
    sim.open(smaller, Role::Server);
    assert_eq!(
        sim.actions(),
        [Action::Close {
            id: old,
            reason: ConnectionCloseReason::Unspecific
        }]
    );
}

#[test]
fn smaller_ski_waits_pings_and_then_keeps_the_most_recent_connection() {
    let mut sim = Sim::new(PeersConfig::default());
    let bigger = ski(9);
    sim.peers.register(bigger, sim.now);
    let old = sim.open(bigger, Role::Client);
    sim.now += secs(1);
    let new = sim.open(bigger, Role::Server);
    assert_eq!(sim.actions(), [], "the bigger SKI decides first");

    let (waited, actions) = sim.next(secs(3));
    assert_eq!(waited, secs(3));
    assert_eq!(actions, [Action::Ping(old), Action::Ping(new)]);

    let (_, actions) = sim.next(secs(11));
    assert_eq!(
        actions,
        [Action::Close {
            id: old,
            reason: ConnectionCloseReason::Unspecific
        }]
    );
}

#[test]
fn smaller_ski_does_nothing_if_the_peer_resolves_it() {
    let mut sim = Sim::new(PeersConfig::default());
    let bigger = ski(9);
    let old = sim.open(bigger, Role::Client);
    sim.open(bigger, Role::Server);
    sim.peers
        .connection_closed(old, CloseReason::TransportClosed, sim.now);
    let (_, actions) = sim.next(secs(3));
    assert_eq!(actions, []);
    assert_eq!(sim.peers.poll_timeout(), None);
}

#[test]
fn connection_limits_reserve_one_connection_per_role() {
    let config = PeersConfig {
        max_connections: NonZeroUsize::new(3),
        ..PeersConfig::default()
    };
    let mut sim = Sim::new(config);
    // At most 2 as server: the third connection must stay possible as client.
    sim.open(ski(1), Role::Server);
    assert!(sim.peers.can_accept());
    sim.open(ski(2), Role::Server);
    assert!(!sim.peers.can_accept());
    assert_eq!(
        sim.peers.connection_opened(ski(3), Role::Server, sim.now),
        Err(ConnectionLimit)
    );

    // The client slot is used for a registered node.
    sim.peers.register(ski(9), sim.now);
    sim.peers.discovered(ski(9), endpoint(4711), false, sim.now);
    assert_eq!(sim.next(secs(3)).1, [connect(ski(9), 4711)]);
}

#[test]
fn a_single_connection_limit_allows_either_role() {
    let config = PeersConfig {
        max_connections: NonZeroUsize::new(1),
        ..PeersConfig::default()
    };
    let mut sim = Sim::new(config);
    assert!(sim.peers.can_accept());
    let id = sim.open(ski(1), Role::Server);
    assert!(!sim.peers.can_accept());

    // A registered node waits for the slot.
    sim.peers.register(ski(9), sim.now);
    sim.peers.discovered(ski(9), endpoint(4711), false, sim.now);
    let (_, actions) = sim.next(secs(3));
    assert_eq!(actions, []);
    sim.peers
        .connection_closed(id, CloseReason::TransportClosed, sim.now);
    let actions = loop {
        let (_, actions) = sim.next(secs(20));
        if !actions.is_empty() {
            break actions;
        }
    };
    assert_eq!(actions, [connect(ski(9), 4711)]);
}

#[test]
fn auto_accept_registers_with_one_node_and_accepts_unknown_ones() {
    let config = PeersConfig {
        auto_accept: true,
        ..PeersConfig::default()
    };
    let mut sim = Sim::new(config);
    sim.peers.discovered(ski(1), endpoint(1), false, sim.now);
    sim.peers.discovered(ski(2), endpoint(2), true, sim.now);
    sim.peers.discovered(ski(3), endpoint(3), true, sim.now);
    // Only one of the nodes accepting registrations is picked (SHIP TS 5).
    assert_eq!(sim.next(secs(3)).1, [connect(ski(2), 2)]);
    assert_eq!(sim.peers.poll_timeout(), None);

    let admission = sim
        .peers
        .connection_opened(ski(2), Role::Client, sim.now)
        .unwrap();
    assert_eq!(admission.trust, PeerTrust::AutoAccepted);
    sim.peers.data_exchange_started(admission.id);
    assert!(sim.peers.is_registered(ski(2)), "registration complete");

    // Unknown nodes that connect are accepted too.
    let incoming = sim
        .peers
        .connection_opened(ski(7), Role::Server, sim.now)
        .unwrap();
    assert!(incoming.trust.is_trusted());
}

#[test]
fn own_announcement_is_ignored() {
    let mut sim = Sim::new(PeersConfig::default());
    sim.peers.register(OWN, sim.now);
    sim.peers.discovered(OWN, endpoint(4711), true, sim.now);
    assert_eq!(sim.peers.poll_timeout(), None);
}
