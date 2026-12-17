//! Which SHIP nodes to connect to, and which connections to keep (SHIP TS 5, 6, 8.1,
//! 12.2.2), without I/O.
//!
//! [`Peers`] is the connection policy of a SHIP node. Its caller feeds it what happens
//! (nodes discovered via mDNS, connections opened and closed, the application trusting
//! or removing SKIs) and carries out the [`Action`]s it asks for:
//!
//! - **Connecting.** Trusted nodes that are online (announced via mDNS) and not
//!   connected are connected to, again and again until it works (SHIP TS 5, 6). Attempts
//!   are spread over random delays that grow with every failure
//!   ([`PeersConfig::retry_delays`]), which also makes it unlikely that two nodes
//!   connect to each other at the same moment. After a regular termination the node does
//!   not reconnect immediately (SHIP TS 13.4.7). It stops trying if the peer aborts the
//!   Hello while its `register` flag is false (SHIP TS 5), or if the peer removed this
//!   node (close reason `removedConnection`), until the application registers the SKI
//!   again.
//! - **Double connections** (SHIP TS 12.2.2). If this node's SKI is the bigger one, it
//!   keeps only the most recent connection to a node. Otherwise it waits 3 s for the
//!   peer to do so, pings the connections that are left, and after the pong timeout
//!   closes all but the most recent one.
//! - **Connection limits** (SHIP TS 8.1). With a limit of `x` connections, at most
//!   `x - 1` are used as client and at most `x - 1` as server, so one of each kind is
//!   always possible ([`Peers::can_accept`]). Nodes that are not registered get only
//!   a few incoming connections ([`PeersConfig::max_unregistered`]), so they cannot
//!   take the room of registered ones.
//! - **Auto accept** (SHIP TS 5, 12.3.1.1). Optionally, unknown nodes that connect are
//!   accepted, and one node that announces `register=true` is connected to.

use alloc::collections::{BTreeMap, VecDeque};
use core::fmt;
use core::net::IpAddr;
use core::num::NonZeroUsize;
use core::ops::Range;
use core::time::Duration;
use std::time::Instant;

use crate::Ski;
use crate::connection::{CloseReason, Role};
use crate::model::ConnectionCloseReason;

/// SHIP TS 12.2.2: the node with the smaller SKI waits this long for the other one to
/// close double connections.
const DOUBLE_CONNECTION_GRACE: Duration = Duration::from_secs(3);
/// Time for the pings of the double connection check to be answered: the 10 s pong
/// timeout of SHIP TS 10.4 plus a margin.
const DOUBLE_CONNECTION_PING_WAIT: Duration = Duration::from_secs(11);

/// Settings of [`Peers`]. Start from [`PeersConfig::default`] and change the fields
/// you need; more may be added.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PeersConfig {
    /// Maximum number of simultaneous connections (SHIP TS 8.1); `None` is unlimited.
    pub max_connections: Option<NonZeroUsize>,
    /// Maximum number of simultaneous incoming connections from nodes that are not
    /// registered: unknown ones waiting in the SHIP Hello for the application, and
    /// auto-accepted ones before data exchange. Anyone on the network can open these,
    /// so the default is 8; `None` is unlimited.
    pub max_unregistered: Option<NonZeroUsize>,
    /// Random delay before each connection attempt to a node: the first range applies
    /// to the first attempt, the second to the next one, and the last one to all
    /// further attempts. Data exchange resets the sequence. Default: 0-3 s, 3-10 s,
    /// 10-20 s, like eebus-go.
    pub retry_delays: Vec<Range<Duration>>,
    /// "Auto accept" (SHIP TS 12.3.1.1): accept unknown nodes that connect, and connect
    /// to one node that announces `register=true`. Announce `register=true` yourself
    /// while this is on. Mutual auto accept cannot detect a man in the middle.
    pub auto_accept: bool,
}

impl Default for PeersConfig {
    fn default() -> Self {
        let secs = Duration::from_secs;
        Self {
            max_connections: None,
            max_unregistered: NonZeroUsize::new(8),
            retry_delays: vec![secs(0)..secs(3), secs(3)..secs(10), secs(10)..secs(20)],
            auto_accept: false,
        }
    }
}

/// Where a node can be reached, as announced via mDNS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    /// mDNS host name.
    pub host: String,
    /// Port of the node's SHIP server.
    pub port: u16,
    /// Addresses of the host.
    pub addresses: Vec<IpAddr>,
    /// WebSocket path (TXT record `path`).
    pub path: String,
}

/// Identifies a connection known to [`Peers`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ConnectionId(u64);

impl fmt::Display for ConnectionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#{}", self.0)
    }
}

/// Why a peer is trusted on a connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PeerTrust {
    /// Its SKI is registered ([`Peers::register`]).
    Registered,
    /// Unknown, but accepted because auto accept is on. Once data exchange starts, the
    /// registration is complete and the SKI is registered; store it then.
    AutoAccepted,
    /// Unknown: the SHIP Hello waits until the application registers the SKI or closes
    /// the connection.
    Unknown,
}

impl PeerTrust {
    /// Whether the SHIP connection starts trusted ([`Config::trusted`](crate::connection::Config::trusted)).
    #[must_use]
    pub const fn is_trusted(self) -> bool {
        !matches!(self, Self::Unknown)
    }
}

/// A connection that [`Peers::connection_opened`] admitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Admission {
    /// Identifies the connection in later calls.
    pub id: ConnectionId,
    /// Whether, and why, the peer is trusted.
    pub trust: PeerTrust,
}

/// The connection limit is reached (SHIP TS 8.1): close the connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the connection limit is reached")]
pub struct ConnectionLimit;

/// Something the caller of [`Peers`] has to do.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Action {
    /// Connect to the node with this SKI. Report the result with
    /// [`Peers::connection_opened`] or [`Peers::connect_failed`].
    Connect {
        /// SKI of the node.
        ski: Ski,
        /// Where it was announced.
        endpoint: Endpoint,
    },
    /// Close the connection ([`Connection::close`](crate::Connection::close)).
    Close {
        /// The connection.
        id: ConnectionId,
        /// The reason to give.
        reason: ConnectionCloseReason,
    },
    /// The peer of this connection is now trusted
    /// ([`Connection::trust`](crate::Connection::trust)).
    Trust(ConnectionId),
    /// Send a WebSocket ping on this connection now; a missing pong closes it.
    Ping(ConnectionId),
}

/// Why the node no longer tries to connect to a peer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Block {
    /// The peer aborted the Hello and announces `register=false` (SHIP TS 5).
    HelloAborted,
    /// The peer closed with `removedConnection`.
    Removed,
}

#[derive(Debug, Default)]
struct Peer {
    registered: bool,
    /// Latest mDNS announcement: where and whether it accepts registrations.
    discovered: Option<(Endpoint, bool)>,
    block: Option<Block>,
    /// Number of attempts since the last data exchange.
    attempts: usize,
    /// When the next attempt is due.
    next_attempt: Option<Instant>,
    /// An outgoing connection is being established.
    connecting: bool,
    /// Double connection check (SHIP TS 12.2.2): when its next step is due, and
    /// whether the pings were sent.
    double_check: Option<(Instant, bool)>,
}

#[derive(Debug)]
struct Connection {
    ski: Ski,
    role: Role,
    trust: PeerTrust,
    opened: Instant,
}

/// The connection policy of a SHIP node. See the [module documentation](self).
#[derive(Debug)]
pub struct Peers {
    own_ski: Ski,
    config: PeersConfig,
    /// The nodes that are registered, announced, connecting or connected; see
    /// [`Peers::forget_if_unused`].
    known: BTreeMap<Ski, Peer>,
    connections: BTreeMap<ConnectionId, Connection>,
    next_id: u64,
    /// The node chosen to register with by auto accept.
    auto_candidate: Option<Ski>,
    actions: VecDeque<Action>,
    rng: fastrand::Rng,
}

impl Peers {
    /// The policy of the node with `own_ski`. `seed` initializes the random delays
    /// between connection attempts; use a random value.
    #[must_use]
    pub fn new(own_ski: Ski, config: PeersConfig, seed: u64) -> Self {
        Self {
            own_ski,
            config,
            known: BTreeMap::new(),
            connections: BTreeMap::new(),
            next_id: 0,
            auto_candidate: None,
            actions: VecDeque::new(),
            rng: fastrand::Rng::with_seed(seed),
        }
    }

    /// Whether `ski` is registered (trusted).
    #[must_use]
    pub fn is_registered(&self, ski: Ski) -> bool {
        self.known.get(&ski).is_some_and(|peer| peer.registered)
    }

    /// The SKIs that are registered.
    pub fn registered(&self) -> impl Iterator<Item = Ski> + '_ {
        self.known
            .iter()
            .filter(|(_, peer)| peer.registered)
            .map(|(ski, _)| *ski)
    }

    /// Trusts `ski`: connects to it whenever it is online, and trusts its connections,
    /// including ones already waiting in the Hello.
    pub fn register(&mut self, ski: Ski, now: Instant) {
        let peer = self.known.entry(ski).or_default();
        peer.registered = true;
        peer.block = None;
        for (id, connection) in &mut self.connections {
            if connection.ski == ski && connection.trust == PeerTrust::Unknown {
                connection.trust = PeerTrust::Registered;
                self.actions.push_back(Action::Trust(*id));
            }
        }
        self.schedule(ski, now);
    }

    /// Stops trusting `ski` and closes its connections with `removedConnection`.
    pub fn unregister(&mut self, ski: Ski) {
        if let Some(peer) = self.known.get_mut(&ski) {
            peer.registered = false;
            peer.next_attempt = None;
        }
        if self.auto_candidate == Some(ski) {
            self.auto_candidate = None;
        }
        for (id, connection) in &self.connections {
            if connection.ski == ski {
                self.actions.push_back(Action::Close {
                    id: *id,
                    reason: ConnectionCloseReason::RemovedConnection,
                });
            }
        }
        self.forget_if_unused(ski);
    }

    /// A node was announced via mDNS, or its announcement changed (SHIP TS 7).
    pub fn discovered(&mut self, ski: Ski, endpoint: Endpoint, register: bool, now: Instant) {
        if ski == self.own_ski {
            return;
        }
        let peer = self.known.entry(ski).or_default();
        if register && peer.block == Some(Block::HelloAborted) {
            peer.block = None;
        }
        peer.discovered = Some((endpoint, register));
        if self.config.auto_accept && register && !peer.registered && self.auto_candidate.is_none()
        {
            self.auto_candidate = Some(ski);
        }
        self.schedule(ski, now);
    }

    /// A node withdrew its announcement or it expired: it is offline (SHIP TS 8.2).
    pub fn lost(&mut self, ski: Ski, now: Instant) {
        if let Some(peer) = self.known.get_mut(&ski) {
            peer.discovered = None;
            peer.next_attempt = None;
        }
        if self.auto_candidate == Some(ski) {
            self.auto_candidate = None;
            self.choose_auto_candidate(now);
        }
        self.forget_if_unused(ski);
    }

    /// Whether an incoming connection may be accepted now (SHIP TS 8.1). If not, close
    /// it right away.
    #[must_use]
    pub fn can_accept(&self) -> bool {
        self.has_room(Role::Server)
    }

    /// An outgoing connection asked for by [`Action::Connect`] failed before SHIP
    /// started (TCP, TLS or WebSocket).
    pub fn connect_failed(&mut self, ski: Ski, now: Instant) {
        if let Some(peer) = self.known.get_mut(&ski) {
            peer.connecting = false;
        }
        self.schedule(ski, now);
        self.forget_if_unused(ski);
    }

    /// The TLS and WebSocket handshakes with `ski` completed; SHIP is about to start.
    ///
    /// # Errors
    ///
    /// [`ConnectionLimit`] if the connection exceeds a limit
    /// ([`PeersConfig::max_connections`], [`PeersConfig::max_unregistered`]): close it.
    pub fn connection_opened(
        &mut self,
        ski: Ski,
        role: Role,
        now: Instant,
    ) -> Result<Admission, ConnectionLimit> {
        // An outgoing connection counted as client while it was being established.
        // A refused one leaves no trace.
        if role == Role::Server {
            let registered = self.known.get(&ski).is_some_and(|peer| peer.registered);
            if !self.has_room(Role::Server) || (!registered && !self.has_room_for_unregistered()) {
                return Err(ConnectionLimit);
            }
        }
        let peer = self.known.entry(ski).or_default();
        if role == Role::Client {
            peer.connecting = false;
        }
        let registered = peer.registered;
        let trust = if registered {
            PeerTrust::Registered
        } else if self.config.auto_accept {
            PeerTrust::AutoAccepted
        } else {
            PeerTrust::Unknown
        };
        let id = ConnectionId(self.next_id);
        self.next_id += 1;
        let older: Vec<ConnectionId> = self.connections_of(ski).collect();
        self.connections.insert(
            id,
            Connection {
                ski,
                role,
                trust,
                opened: now,
            },
        );
        if !older.is_empty() {
            self.double_connection(ski, &older, now);
        }
        Ok(Admission { id, trust })
    }

    /// SHIP TS 12.2.2: another connection to `ski` was opened while `older` exist.
    fn double_connection(&mut self, ski: Ski, older: &[ConnectionId], now: Instant) {
        if self.own_ski > ski {
            for id in older {
                self.actions.push_back(Action::Close {
                    id: *id,
                    reason: ConnectionCloseReason::Unspecific,
                });
            }
        } else if let Some(peer) = self.known.get_mut(&ski) {
            peer.double_check
                .get_or_insert((now + DOUBLE_CONNECTION_GRACE, false));
        }
    }

    /// Data exchange started on a connection: the registration or reconnection
    /// succeeded (SHIP TS 5.1), so the attempts start over.
    pub fn data_exchange_started(&mut self, id: ConnectionId) {
        let Some(connection) = self.connections.get_mut(&id) else {
            return;
        };
        let ski = connection.ski;
        let peer = self.known.entry(ski).or_default();
        peer.attempts = 0;
        if connection.trust == PeerTrust::AutoAccepted {
            connection.trust = PeerTrust::Registered;
            peer.registered = true;
        }
        if self.auto_candidate == Some(ski) {
            self.auto_candidate = None;
        }
    }

    /// A connection ended.
    pub fn connection_closed(&mut self, id: ConnectionId, reason: CloseReason, now: Instant) {
        let Some(connection) = self.connections.remove(&id) else {
            return;
        };
        let ski = connection.ski;
        if let Some(peer) = self.known.get_mut(&ski) {
            match reason {
                CloseReason::HelloAbortedByPeer
                    if peer
                        .discovered
                        .as_ref()
                        .is_none_or(|(_, register)| !register) =>
                {
                    peer.block = Some(Block::HelloAborted);
                }
                CloseReason::Terminated {
                    reason: ConnectionCloseReason::RemovedConnection,
                    local: false,
                } => peer.block = Some(Block::Removed),
                // SHIP TS 13.4.7: no immediate reconnection after a regular termination.
                CloseReason::Terminated { .. } => peer.attempts = peer.attempts.max(1),
                CloseReason::CmiTimeout
                | CloseReason::CmiFailed
                | CloseReason::HelloAbortedByPeer
                | CloseReason::HelloTimeout
                | CloseReason::HelloProtocolError
                | CloseReason::HandshakeFailed { .. }
                | CloseReason::PinTimeout
                | CloseReason::PinInputTimeout
                | CloseReason::PinProtocolError
                | CloseReason::LocalAbort
                | CloseReason::TransportClosed => {}
            }
        }
        if self.auto_candidate == Some(ski) && !self.is_registered(ski) {
            // Registration failed: try another node that accepts registrations.
            self.auto_candidate = None;
            if let Some(peer) = self.known.get_mut(&ski) {
                peer.block.get_or_insert(Block::HelloAborted);
            }
            self.choose_auto_candidate(now);
        }
        // A free slot may allow waiting attempts.
        let skis: Vec<Ski> = self.known.keys().copied().collect();
        for other in skis {
            self.schedule(other, now);
        }
        self.forget_if_unused(ski);
    }

    /// Processes expired timers.
    pub fn handle_timeout(&mut self, now: Instant) {
        let due = |deadline: Option<Instant>| deadline.is_some_and(|deadline| deadline <= now);
        let skis: Vec<Ski> = self
            .known
            .iter()
            .filter(|(_, peer)| {
                due(peer.next_attempt) || due(peer.double_check.map(|(due, _)| due))
            })
            .map(|(ski, _)| *ski)
            .collect();
        for ski in skis {
            self.double_check_step(ski, now);
            self.attempt(ski, now);
        }
    }

    /// The next action to carry out, in order.
    pub fn poll_action(&mut self) -> Option<Action> {
        self.actions.pop_front()
    }

    /// When [`Peers::handle_timeout`] must be called next, if at all.
    #[must_use]
    pub fn poll_timeout(&self) -> Option<Instant> {
        self.known
            .values()
            .flat_map(|peer| [peer.next_attempt, peer.double_check.map(|(due, _)| due)])
            .flatten()
            .min()
    }

    /// Forgets `ski` once nothing refers to it any more: it is neither registered,
    /// announced, the auto accept candidate, connecting nor connected. Every TLS
    /// certificate and mDNS announcement creates an entry, so without this anyone on
    /// the network could grow the map without limit. A block on a forgotten node is
    /// lost; it only mattered for auto accept while the node is announced.
    fn forget_if_unused(&mut self, ski: Ski) {
        let used = self.auto_candidate == Some(ski) || self.connections_of(ski).next().is_some();
        if !used
            && self.known.get(&ski).is_some_and(|peer| {
                !peer.registered && peer.discovered.is_none() && !peer.connecting
            })
        {
            self.known.remove(&ski);
        }
    }

    fn connections_of(&self, ski: Ski) -> impl Iterator<Item = ConnectionId> + '_ {
        self.connections
            .iter()
            .filter(move |(_, connection)| connection.ski == ski)
            .map(|(id, _)| *id)
    }

    /// SHIP TS 8.1: room for another connection in `role`, counting connections being
    /// established as client.
    fn has_room(&self, role: Role) -> bool {
        let Some(max) = self.config.max_connections else {
            return true;
        };
        let connecting = self.known.values().filter(|peer| peer.connecting).count();
        let clients = connecting
            + self
                .connections
                .values()
                .filter(|connection| connection.role == Role::Client)
                .count();
        let total = connecting + self.connections.len();
        let in_role = match role {
            Role::Client => clients,
            Role::Server => total - clients,
        };
        if max.get() == 1 {
            total == 0
        } else {
            total < max.get() && in_role < max.get() - 1
        }
    }

    /// Room for another incoming connection from a node that is not registered.
    fn has_room_for_unregistered(&self) -> bool {
        self.config.max_unregistered.is_none_or(|max| {
            let unregistered = self
                .connections
                .values()
                .filter(|connection| connection.trust != PeerTrust::Registered)
                .count();
            unregistered < max.get()
        })
    }

    /// Whether this node should be trying to connect to `ski`.
    fn wants_connection(&self, ski: Ski) -> bool {
        let Some(peer) = self.known.get(&ski) else {
            return false;
        };
        let candidate = peer.registered || self.auto_candidate == Some(ski);
        candidate
            && peer.discovered.is_some()
            && peer.block.is_none()
            && self.connections_of(ski).next().is_none()
    }

    /// Plans the next connection attempt to `ski`, if one is wanted and none is planned
    /// or running.
    fn schedule(&mut self, ski: Ski, now: Instant) {
        let wanted = self.wants_connection(ski);
        let Some(peer) = self.known.get_mut(&ski) else {
            return;
        };
        if !wanted {
            peer.next_attempt = None;
            return;
        }
        if peer.connecting || peer.next_attempt.is_some() {
            return;
        }
        let delays = &self.config.retry_delays;
        let delay = delays
            .get(peer.attempts.min(delays.len().saturating_sub(1)))
            .map_or(Duration::ZERO, |range| random_in(&mut self.rng, range));
        peer.attempts = peer.attempts.saturating_add(1);
        peer.next_attempt = Some(now + delay);
    }

    /// Starts the attempt to connect to `ski` if it is due.
    fn attempt(&mut self, ski: Ski, now: Instant) {
        let room = self.has_room(Role::Client);
        let wanted = self.wants_connection(ski);
        let Some(peer) = self.known.get_mut(&ski) else {
            return;
        };
        if peer.next_attempt.is_none_or(|due| due > now) {
            return;
        }
        peer.next_attempt = None;
        match (&peer.discovered, wanted, room) {
            (Some((endpoint, _)), true, true) => {
                peer.connecting = true;
                self.actions.push_back(Action::Connect {
                    ski,
                    endpoint: endpoint.clone(),
                });
            }
            // No free slot: try again later.
            (Some(_), true, false) => self.schedule(ski, now),
            _ => {}
        }
    }

    /// SHIP TS 12.2.2 for the node with the smaller SKI.
    fn double_check_step(&mut self, ski: Ski, now: Instant) {
        let connections: Vec<ConnectionId> = self.connections_of(ski).collect();
        let Some(peer) = self.known.get_mut(&ski) else {
            return;
        };
        let Some((due, pinged)) = peer.double_check else {
            return;
        };
        if due > now {
            return;
        }
        if connections.len() < 2 {
            peer.double_check = None;
        } else if !pinged {
            // The peer did not resolve it: find out which connections still work.
            peer.double_check = Some((now + DOUBLE_CONNECTION_PING_WAIT, true));
            self.actions
                .extend(connections.into_iter().map(Action::Ping));
        } else {
            // Several still work: keep the most recent one.
            peer.double_check = None;
            let newest = connections
                .iter()
                .copied()
                .max_by_key(|id| self.connections.get(id).map(|c| c.opened));
            for id in connections.into_iter().filter(|id| Some(*id) != newest) {
                self.actions.push_back(Action::Close {
                    id,
                    reason: ConnectionCloseReason::Unspecific,
                });
            }
        }
    }

    /// Picks the next node announcing `register=true` for auto accept.
    fn choose_auto_candidate(&mut self, now: Instant) {
        if !self.config.auto_accept {
            return;
        }
        let candidate = self.known.iter().find_map(|(ski, peer)| {
            let open = peer
                .discovered
                .as_ref()
                .is_some_and(|(_, register)| *register);
            (open && !peer.registered && peer.block.is_none()).then_some(*ski)
        });
        self.auto_candidate = candidate;
        if let Some(ski) = candidate {
            self.schedule(ski, now);
        }
    }
}

/// A random duration in `range` (millisecond resolution).
fn random_in(rng: &mut fastrand::Rng, range: &Range<Duration>) -> Duration {
    let millis = |duration: Duration| u64::try_from(duration.as_millis()).unwrap_or(u64::MAX);
    let (start, end) = (millis(range.start), millis(range.end));
    if start >= end {
        return range.start;
    }
    Duration::from_millis(rng.u64(start..end))
}

#[cfg(test)]
mod tests {
    use core::net::Ipv4Addr;

    use super::*;

    const fn ski(byte: u8) -> Ski {
        Ski::from_bytes([byte; 20])
    }

    fn endpoint() -> Endpoint {
        Endpoint {
            host: "node.local.".to_owned(),
            port: 4711,
            addresses: vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
            path: "/ship/".to_owned(),
        }
    }

    fn known(peers: &Peers) -> Vec<Ski> {
        peers.known.keys().copied().collect()
    }

    #[test]
    fn nodes_nothing_refers_to_are_forgotten() {
        let now = Instant::now();
        let mut peers = Peers::new(ski(0), PeersConfig::default(), 1);
        // An unknown node connects and disconnects.
        let admission = peers.connection_opened(ski(1), Role::Server, now).unwrap();
        assert_eq!(known(&peers), vec![ski(1)]);
        peers.connection_closed(admission.id, CloseReason::TransportClosed, now);
        // An announcement expires.
        peers.discovered(ski(2), endpoint(), false, now);
        assert_eq!(known(&peers), vec![ski(2)]);
        peers.lost(ski(2), now);
        // A node is registered and removed again while offline.
        peers.register(ski(3), now);
        peers.unregister(ski(3));
        // A registered node is kept while offline.
        peers.register(ski(4), now);
        assert_eq!(known(&peers), vec![ski(4)]);
    }

    #[test]
    fn refused_connections_leave_no_trace() {
        let now = Instant::now();
        let config = PeersConfig {
            max_connections: NonZeroUsize::new(1),
            ..PeersConfig::default()
        };
        let mut peers = Peers::new(ski(0), config, 1);
        peers.connection_opened(ski(1), Role::Server, now).unwrap();
        assert_eq!(
            peers.connection_opened(ski(2), Role::Server, now),
            Err(ConnectionLimit)
        );
        assert_eq!(known(&peers), vec![ski(1)]);
    }

    #[test]
    fn unregistered_nodes_cannot_take_the_room_of_registered_ones() {
        let now = Instant::now();
        let config = PeersConfig {
            max_unregistered: NonZeroUsize::new(2),
            ..PeersConfig::default()
        };
        let mut peers = Peers::new(ski(0), config, 1);
        let first = peers.connection_opened(ski(1), Role::Server, now).unwrap();
        peers.connection_opened(ski(2), Role::Server, now).unwrap();
        assert_eq!(
            peers.connection_opened(ski(3), Role::Server, now),
            Err(ConnectionLimit)
        );
        // Registered nodes still get in, and so does an unknown one once it is
        // registered, freeing its place.
        peers.register(ski(4), now);
        peers.connection_opened(ski(4), Role::Server, now).unwrap();
        peers.register(ski(1), now);
        peers.connection_opened(ski(3), Role::Server, now).unwrap();
        // The registered node keeps its connection.
        assert!(peers.connections.contains_key(&first.id));
    }
}
