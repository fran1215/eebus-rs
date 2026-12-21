//! A complete SHIP node: listens, announces itself, finds and connects to trusted
//! nodes and manages the connections with the [`Peers`] policy.

use alloc::sync::Arc;
use core::net::{IpAddr, Ipv4Addr, SocketAddr};
use core::num::NonZeroUsize;
use core::time::Duration;
use std::collections::HashMap;
use std::io;

use eebus_ship::Ski;
use eebus_ship::connection::{CloseReason, Config, Event};
use eebus_ship::discovery::TxtRecord;
use eebus_ship::model::ConnectionCloseReason;
use eebus_ship::pairing::{
    Curve, Fingerprint, Nonce, PairingAnnouncement, PairingHistory, PairingListener,
    PairingRequest, PairingSecret, PairingTarget, Rejection,
};
use eebus_ship::peers::{Action, ConnectionId, Endpoint, PeerTrust, Peers, PeersConfig};
use openssl::error::ErrorStack;
use tokio::sync::mpsc;
use tokio::time::{Instant, sleep_until};
use tracing::debug;

use crate::driver::WeakShipSender;
use crate::{
    Announcement, Browser, DiscoveredNode, Discovery, DiscoveryError, DiscoveryEvent, Identity,
    Incoming, Interfaces, PairingBrowser, PairingEvent, PendingConnection, Rename, Renames,
    ServiceName, ShipConnection, ShipConnector, ShipListener, ShipSender, TransportError,
};

/// Capacity of the event queue of every connection handed to the application.
const EVENT_CAPACITY: usize = 64;
/// Pause after accepting failed for lack of resources, such as file descriptors, so
/// the node does not spin until some are free again.
const ACCEPT_ERROR_PAUSE: Duration = Duration::from_secs(1);

/// How a node presents itself via mDNS (SHIP TS 7), and on which network interfaces.
/// Start from [`MdnsConfig::new`] and change the fields you need; more may be added.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct MdnsConfig {
    /// Instance name: user friendly, at most 63 bytes, e.g.
    /// `Dishwasher ExampleCompany EEB01M3EU` (SHIP TS 7.1).
    pub instance: String,
    /// Brand (TXT `brand`), at most 32 bytes.
    pub brand: Option<String>,
    /// Device type (TXT `type`), at most 32 bytes.
    pub device_type: Option<String>,
    /// Model (TXT `model`), at most 32 bytes.
    pub model: Option<String>,
    /// The network interfaces to announce the node and browse for others on. Default:
    /// all.
    pub interfaces: Interfaces,
}

impl MdnsConfig {
    /// Announces the node as `instance` on every network interface, without brand,
    /// device type or model.
    pub fn new(instance: impl Into<String>) -> Self {
        Self {
            instance: instance.into(),
            brand: None,
            device_type: None,
            model: None,
            interfaces: Interfaces::All,
        }
    }
}

/// The SHIP settings of the connection with a peer. The node sets
/// [`Config::trusted`] itself.
pub type ConnectionConfig = dyn Fn(Ski) -> Config + Send + Sync;

/// Settings of a [`ShipNode`]. Start from [`NodeConfig::new`] and change the fields
/// you need; more may be added.
#[derive(Clone)]
#[non_exhaustive]
pub struct NodeConfig {
    /// The node's certificate and key.
    pub identity: Identity,
    /// SHIP ID (TXT `id`), unique and at most 63 bytes (SHIP TS 7.3.2).
    pub ship_id: String,
    /// Address to listen on. Default `0.0.0.0:4711`; port 0 picks a free port.
    pub listen: SocketAddr,
    /// WebSocket path announced in the TXT record. Default `/ship/`.
    pub path: String,
    /// Announce the node and browse for others via mDNS; `None` disables mDNS, so
    /// other nodes can only be reached with [`ShipNode::set_endpoint`].
    pub mdns: Option<MdnsConfig>,
    /// Connection policy: limits, retry delays, auto accept.
    pub peers: PeersConfig,
    /// Maximum number of incoming connections in the TLS and WebSocket handshakes at
    /// once; further ones wait in the listen backlog. Each handshake takes at most
    /// 10 s. Default 8.
    pub max_handshakes: NonZeroUsize,
    /// SHIP settings per peer, e.g. this node's PIN for it. Default:
    /// [`Config::new`] with the SHIP ID.
    pub connection_config: Arc<ConnectionConfig>,
    /// SHIP Pairing Service as the node asked to trust (devA). Default: no secret, so
    /// no request is accepted; the node can still ask others ([`ShipNode::pair_with`]).
    pub pairing: PairingConfig,
}

/// Settings of the SHIP Pairing Service for a node that other nodes ask for trust
/// (devA); see [`eebus_ship::pairing`].
#[derive(Debug, Clone, Default)]
pub struct PairingConfig {
    /// The node's secret, shown in its QR code. Without one, requests are rejected.
    pub secret: Option<PairingSecret>,
    /// The history of accepted requests, as last reported by
    /// [`NodeEvent::PairingAccepted`].
    pub history: PairingHistory,
    /// The node trusted through pairing, as last reported by
    /// [`NodeEvent::PairingAccepted`] or [`NodeEvent::PairedNodeIdentified`].
    pub paired: Option<PairedNode>,
}

/// The node a pairing request was accepted from (devZ).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairedNode {
    /// Its SHIP ID.
    pub ship_id: String,
    /// The fingerprint of its certificate, which authenticates it.
    pub fingerprint: Fingerprint,
    /// Its SKI, known once it connected.
    pub ski: Option<Ski>,
}

/// No random numbers are available for a pairing request's nonce.
#[derive(Debug, thiserror::Error)]
#[error("no random numbers available")]
pub struct NoRandomness(#[from] ErrorStack);

impl core::fmt::Debug for NodeConfig {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("NodeConfig")
            .field("identity", &self.identity)
            .field("ship_id", &self.ship_id)
            .field("listen", &self.listen)
            .field("path", &self.path)
            .field("mdns", &self.mdns)
            .field("peers", &self.peers)
            .field("max_handshakes", &self.max_handshakes)
            .field("pairing", &self.pairing)
            .finish_non_exhaustive()
    }
}

impl NodeConfig {
    /// Default settings for a node that announces itself via mDNS as `instance`.
    pub fn new(
        identity: Identity,
        ship_id: impl Into<String>,
        instance: impl Into<String>,
    ) -> Self {
        let ship_id = ship_id.into();
        let config_id = ship_id.clone();
        Self {
            identity,
            ship_id,
            listen: SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 4711),
            path: "/ship/".to_owned(),
            mdns: Some(MdnsConfig::new(instance)),
            peers: PeersConfig::default(),
            max_handshakes: NonZeroUsize::new(8).unwrap_or(NonZeroUsize::MIN),
            connection_config: Arc::new(move |_| Config::new(config_id.clone())),
            pairing: PairingConfig::default(),
        }
    }
}

/// Error starting a [`ShipNode`].
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum NodeError {
    /// The listener or the TLS setup failed.
    #[error("transport setup failed")]
    Transport(#[from] TransportError),
    /// mDNS failed.
    #[error("mDNS setup failed")]
    Discovery(#[from] DiscoveryError),
}

/// Something that happened at a [`ShipNode`].
#[derive(Debug)]
#[non_exhaustive]
pub enum NodeEvent {
    /// A SHIP node was found via mDNS, or its announcement changed.
    Discovered(DiscoveredNode),
    /// A node withdrew its announcement or it expired.
    Lost(ServiceName),
    /// A SHIP connection started. Read its events until [`Event::Closed`].
    Connected {
        /// The connection.
        connection: ShipConnection,
        /// Whether, and why, the peer is trusted. An `Unknown` peer waits in the SHIP
        /// Hello until [`ShipNode::register`] is called for it, or the connection is
        /// closed.
        trust: PeerTrust,
    },
    /// An auto-accepted node completed the registration (SHIP TS 5.1): store its SKI
    /// and register it again after a restart.
    Registered(Ski),
    /// The peer removed this node (close reason `removedConnection`); it treats this
    /// node as unknown from now on, so the node stops reconnecting. Unregister it, or
    /// register it again to retry.
    RemovedByPeer(Ski),
    /// The mDNS announcement had to be renamed (SHIP TS 7.1).
    Renamed(Rename),
    /// This node (devA) accepted a pairing request and trusts its sender; the node
    /// paired before, if any, is no longer trusted (Pairing Service 10.3). Store both
    /// and pass them in [`PairingConfig`] after a restart.
    PairingAccepted {
        /// The node now trusted. Its SKI follows with
        /// [`NodeEvent::PairedNodeIdentified`] once it connected.
        node: PairedNode,
        /// The history of accepted requests.
        history: PairingHistory,
        /// The SKI of the node paired before, now unregistered.
        replaced: Option<Ski>,
    },
    /// The paired node connected for the first time, so its SKI is known; store it.
    PairedNodeIdentified(PairedNode),
    /// A pairing request addressed to this node was not accepted, e.g. because its
    /// digest is wrong or it was replayed.
    PairingRejected {
        /// SHIP ID of the requesting node.
        trust_id: String,
        /// Why.
        reason: Rejection,
    },
    /// The connection with the node asked for trust held for 15 minutes, so this node's
    /// request is no longer announced (Pairing Service 4.2).
    PairingAnnouncementEnded,
}

enum Command {
    Register(Ski),
    Unregister(Ski),
    SetEndpoint(Ski, Endpoint),
    PairWith(Box<(PairingRequest, PairingTarget)>),
    StopPairing,
    SubmitPairingRequest(Box<PairingRequest>),
    AllowPairing,
    SetPairingSecret(Option<PairingSecret>),
}

/// Reports from the tasks of the node.
enum Report {
    Incoming(Result<PendingConnection, TransportError>),
    Outgoing(Ski, Result<PendingConnection, TransportError>),
    DataExchange(ConnectionId),
    Closed(ConnectionId, CloseReason),
}

/// A complete SHIP node, run by a background task: it accepts connections, announces
/// itself and browses via mDNS, connects to registered nodes (and reconnects), and
/// resolves double connections and connection limits ([`Peers`]).
///
/// The application registers the SKIs it trusts, reads [`NodeEvent`]s, and uses the
/// [`ShipConnection`]s they hand out. Dropping the node stops it and closes its
/// connections.
#[derive(Debug)]
pub struct ShipNode {
    commands: mpsc::UnboundedSender<Command>,
    events: mpsc::UnboundedReceiver<NodeEvent>,
    ski: Ski,
    fingerprint: Fingerprint,
    ship_id: String,
    local_addr: SocketAddr,
}

impl ShipNode {
    /// Starts the node.
    ///
    /// # Errors
    ///
    /// [`NodeError::Transport`] if the listener cannot be bound, [`NodeError::Discovery`]
    /// if mDNS cannot be started or the announcement is invalid.
    pub async fn start(config: NodeConfig) -> Result<Self, NodeError> {
        let ski = config.identity.ski();
        let fingerprint = config.identity.fingerprint();
        let listener = ShipListener::bind(config.listen, &config.identity).await?;
        let local_addr = listener.local_addr().map_err(TransportError::Io)?;
        let connector = ShipConnector::new(&config.identity)?;
        let (discovery, browser, renames) = match &config.mdns {
            Some(mdns) => {
                let (discovery, browser, renames) = start_mdns(&config, mdns, local_addr.port())?;
                (Some(discovery), Some(browser), Some(renames))
            }
            None => (None, None, None),
        };
        let pairing = config.pairing.clone();
        let mut peers = Peers::new(ski, config.peers.clone(), random_seed());
        let mut pinned = HashMap::new();
        if let Some(PairedNode {
            fingerprint,
            ski: Some(paired),
            ..
        }) = &pairing.paired
        {
            pinned.insert(*paired, *fingerprint);
            peers.register(*paired, now());
        }
        let (commands, command_rx) = mpsc::unbounded_channel();
        let (event_tx, events) = mpsc::unbounded_channel();
        let (reports, report_rx) = mpsc::unbounded_channel();
        let task = NodeTask {
            peers,
            listener,
            handshakes: 0,
            max_handshakes: config.max_handshakes.get(),
            accept_after: None,
            connector,
            discovery,
            browser,
            renames,
            names: HashMap::new(),
            discovered: HashMap::new(),
            connections: HashMap::new(),
            commands: command_rx,
            reports,
            report_rx,
            events: event_tx,
            connection_config: config.connection_config,
            pairing: Pairing {
                listener: PairingListener::new(
                    config.ship_id.clone(),
                    fingerprint,
                    pairing.secret,
                    pairing.history,
                    now(),
                ),
                browser: None,
                requests: HashMap::new(),
                paired: pairing.paired,
                announced: None,
                pinned,
                host: config.ship_id.clone(),
                port: local_addr.port(),
            },
        };
        tokio::spawn(task.run());
        Ok(Self {
            commands,
            events,
            ski,
            fingerprint,
            ship_id: config.ship_id,
            local_addr,
        })
    }

    /// The SKI of this node.
    #[must_use]
    pub const fn ski(&self) -> Ski {
        self.ski
    }

    /// The fingerprint of this node's certificate, shown in its QR code for the SHIP
    /// Pairing Service.
    #[must_use]
    pub const fn fingerprint(&self) -> Fingerprint {
        self.fingerprint
    }

    /// The address the node listens on.
    #[must_use]
    pub const fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// The next event; `None` once the node stopped.
    pub async fn next_event(&mut self) -> Option<NodeEvent> {
        self.events.recv().await
    }

    /// Trusts the node with `ski` (SHIP TS 12.3.1): connect to it whenever it is
    /// online, and trust its connections, including one waiting in the Hello.
    pub fn register(&self, ski: Ski) {
        self.send(Command::Register(ski));
    }

    /// Stops trusting the node with `ski` and closes its connections with
    /// `removedConnection`.
    pub fn unregister(&self, ski: Ski) {
        self.send(Command::Unregister(ski));
    }

    /// Where the node with `ski` can be reached, for nodes not found via mDNS (or with
    /// mDNS disabled). Registered nodes are connected to as if they had been
    /// discovered.
    pub fn set_endpoint(&self, ski: Ski, endpoint: Endpoint) {
        self.send(Command::SetEndpoint(ski, endpoint));
    }

    /// Asks `target` (devA, e.g. from its QR code) to trust this node, through the
    /// SHIP Pairing Service: announces an `addCu` request via mDNS, trusts the target
    /// and requires its certificate to match the target's fingerprint. A previous
    /// request is replaced. The announcement ends once a connection with the target
    /// has held for 15 minutes ([`NodeEvent::PairingAnnouncementEnded`]).
    ///
    /// Returns the request, e.g. to hand it over without mDNS
    /// ([`ShipNode::submit_pairing_request`]).
    ///
    /// # Errors
    ///
    /// [`NoRandomness`] if no random nonce can be created.
    pub fn pair_with(&self, target: PairingTarget) -> Result<PairingRequest, NoRandomness> {
        let mut nonce = [0; 16];
        openssl::rand::rand_bytes(&mut nonce)?;
        let request = PairingRequest::new(
            &target,
            self.ship_id.clone(),
            self.fingerprint,
            Curve::Secp256r1,
            Nonce::from_bytes(nonce),
        );
        self.send(Command::PairWith(Box::new((request.clone(), target))));
        Ok(request)
    }

    /// Stops announcing the pairing request, e.g. because the administrator withdrew
    /// it.
    pub fn stop_pairing(&self) {
        self.send(Command::StopPairing);
    }

    /// Evaluates a pairing request that arrived other than via mDNS, as if it had been
    /// announced.
    pub fn submit_pairing_request(&self, request: PairingRequest) {
        self.send(Command::SubmitPairingRequest(Box::new(request)));
    }

    /// Accepts pairing requests again although this node is paired (Pairing Service
    /// 4.3.2): after the user removed the pairing or asked for a new one.
    pub fn allow_pairing(&self) {
        self.send(Command::AllowPairing);
    }

    /// Sets or removes this node's pairing secret.
    pub fn set_pairing_secret(&self, secret: Option<PairingSecret>) {
        self.send(Command::SetPairingSecret(secret));
    }

    fn send(&self, command: Command) {
        if self.commands.send(command).is_err() {
            debug!("the SHIP node has stopped");
        }
    }
}

/// Announces the node and starts browsing.
fn start_mdns(
    config: &NodeConfig,
    mdns: &MdnsConfig,
    port: u16,
) -> Result<(Discovery, Browser, Renames), DiscoveryError> {
    let discovery = Discovery::with_interfaces(&mdns.interfaces)?;
    discovery.announce(&Announcement {
        instance: mdns.instance.clone(),
        host: config.ship_id.clone(),
        port,
        txt: TxtRecord {
            id: config.ship_id.clone(),
            path: config.path.clone(),
            ski: config.identity.ski(),
            register: config.peers.auto_accept,
            brand: mdns.brand.clone(),
            device_type: mdns.device_type.clone(),
            model: mdns.model.clone(),
        },
    })?;
    let (browser, renames) = (discovery.browse()?, discovery.renames()?);
    Ok((discovery, browser, renames))
}

struct NodeTask {
    peers: Peers,
    listener: ShipListener,
    connector: ShipConnector,
    discovery: Option<Discovery>,
    browser: Option<Browser>,
    renames: Option<Renames>,
    /// SKIs of announced services, to handle their removal.
    names: HashMap<ServiceName, Ski>,
    /// Latest announcement per service, to report only changes.
    discovered: HashMap<ServiceName, DiscoveredNode>,
    connections: HashMap<ConnectionId, Link>,
    /// Incoming connections in the TLS and WebSocket handshakes.
    handshakes: usize,
    max_handshakes: usize,
    /// Accepting failed for lack of resources: try again then.
    accept_after: Option<Instant>,
    commands: mpsc::UnboundedReceiver<Command>,
    reports: mpsc::UnboundedSender<Report>,
    report_rx: mpsc::UnboundedReceiver<Report>,
    events: mpsc::UnboundedSender<NodeEvent>,
    connection_config: Arc<ConnectionConfig>,
    pairing: Pairing,
}

/// A connection of the node.
struct Link {
    /// Weak, so the node does not keep the connection open: dropping the
    /// [`ShipConnection`] handed to the application closes it.
    sender: WeakShipSender,
    trust: PeerTrust,
    ski: Ski,
    fingerprint: Fingerprint,
    /// Whether it reached data exchange.
    exchanged: bool,
}

/// The SHIP Pairing Service state of the node.
struct Pairing {
    /// As devA: evaluates requests.
    listener: PairingListener,
    browser: Option<PairingBrowser>,
    /// Requests announced right now, evaluated again when processing restarts.
    requests: HashMap<ServiceName, PairingRequest>,
    /// The node trusted through pairing.
    paired: Option<PairedNode>,
    /// As devZ: the own request, its mDNS name and its target.
    announced: Option<(PairingAnnouncement, Option<ServiceName>, PairingTarget)>,
    /// Certificates that registered nodes must present.
    pinned: HashMap<Ski, Fingerprint>,
    /// mDNS host and port to announce requests on.
    host: String,
    port: u16,
}

impl NodeTask {
    async fn run(mut self) {
        self.update_pairing_browser();
        loop {
            self.carry_out_actions();
            let timeout = [
                self.peers.poll_timeout(),
                self.pairing.listener.poll_timeout(),
                self.pairing
                    .announced
                    .as_ref()
                    .and_then(|(announcement, _, _)| announcement.poll_timeout()),
            ]
            .into_iter()
            .flatten()
            .min()
            .map(Instant::from_std);
            tokio::select! {
                incoming = accept(&self.listener, self.accept_after),
                    if self.handshakes < self.max_handshakes => self.incoming(incoming),
                Some(event) = next_discovery(self.browser.as_mut()) => self.discovered(event),
                Some(event) = next_pairing(self.pairing.browser.as_mut()) => self.pairing_event(event),
                Some(rename) = next_rename(self.renames.as_mut()) => {
                    self.emit(NodeEvent::Renamed(rename));
                }
                command = self.commands.recv() => match command {
                    Some(command) => self.command(command),
                    None => return self.shutdown(),
                },
                Some(report) = self.report_rx.recv() => self.report(report),
                () = crate::driver::sleep_until_some(timeout) => self.timeout(now()),
            }
        }
    }

    fn incoming(&mut self, incoming: io::Result<Incoming>) {
        match incoming {
            Ok(incoming) if self.peers.can_accept() => {
                self.accept_after = None;
                self.handshakes += 1;
                let reports = self.reports.clone();
                tokio::spawn(async move {
                    report(&reports, Report::Incoming(incoming.handshake().await));
                });
            }
            // SHIP TS 8.1: no room; the connection is closed right away.
            Ok(_) => debug!("connection limit reached, refusing a connection"),
            // The peer gave up before the connection was accepted.
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::ConnectionAborted | io::ErrorKind::ConnectionReset
                ) =>
            {
                debug!(%error, "accepting a connection failed");
            }
            Err(error) => {
                debug!(%error, "accepting connections failed, pausing");
                self.accept_after = Some(Instant::now() + ACCEPT_ERROR_PAUSE);
            }
        }
    }

    fn emit(&self, event: NodeEvent) {
        if self.events.send(event).is_err() {
            debug!("the application no longer reads node events");
        }
    }

    fn timeout(&mut self, now: std::time::Instant) {
        self.peers.handle_timeout(now);
        if self.pairing.listener.handle_timeout(now) {
            // Processing restarted (Pairing Service 4.3.1): requests announced now will
            // not be reported again.
            self.evaluate_announced();
        }
        let ended = self
            .pairing
            .announced
            .as_mut()
            .is_some_and(|(announcement, _, _)| announcement.handle_timeout(now));
        if ended {
            self.withdraw_request();
            self.emit(NodeEvent::PairingAnnouncementEnded);
        }
    }

    fn command(&mut self, command: Command) {
        match command {
            Command::Register(ski) => self.peers.register(ski, now()),
            Command::Unregister(ski) => {
                self.peers.unregister(ski);
                self.pairing.pinned.remove(&ski);
            }
            Command::SetEndpoint(ski, endpoint) => {
                self.peers.discovered(ski, endpoint, false, now());
            }
            Command::PairWith(pair) => {
                let (request, target) = *pair;
                self.pair_with(request, target);
            }
            Command::StopPairing => {
                if let Some((announcement, _, _)) = &mut self.pairing.announced {
                    announcement.stop();
                }
                self.withdraw_request();
            }
            Command::SubmitPairingRequest(request) => self.evaluate(&request),
            Command::AllowPairing => {
                self.pairing.listener.activate();
                self.update_pairing_browser();
                self.evaluate_announced();
            }
            Command::SetPairingSecret(secret) => {
                self.pairing.listener.set_secret(secret);
                self.update_pairing_browser();
                self.evaluate_announced();
            }
        }
    }

    fn discovered(&mut self, event: DiscoveryEvent) {
        match event {
            DiscoveryEvent::Found(node) => {
                if self.discovered.get(&node.name) == Some(&node) {
                    return;
                }
                let endpoint = Endpoint {
                    host: node.host.clone(),
                    port: node.port,
                    addresses: node.addresses.clone(),
                    path: node.txt.path.clone(),
                };
                self.peers
                    .discovered(node.txt.ski, endpoint, node.txt.register, now());
                self.names.insert(node.name.clone(), node.txt.ski);
                self.discovered.insert(node.name.clone(), node.clone());
                self.find_pairing_partner(&node);
                self.emit(NodeEvent::Discovered(node));
            }
            DiscoveryEvent::Removed(name) => {
                self.discovered.remove(&name);
                if let Some(ski) = self.names.remove(&name) {
                    self.peers.lost(ski, now());
                }
                self.emit(NodeEvent::Lost(name));
            }
        }
    }

    fn report(&mut self, report: Report) {
        match report {
            Report::Incoming(result) => {
                self.handshakes = self.handshakes.saturating_sub(1);
                match result {
                    Ok(pending) => self.opened(pending),
                    Err(error) => debug!(%error, "incoming handshake failed"),
                }
            }
            Report::Outgoing(ski, Ok(pending)) if pending.peer_ski() == ski => self.opened(pending),
            Report::Outgoing(ski, result) => {
                match result {
                    Ok(pending) => debug!(
                        expected = %ski,
                        found = %pending.peer_ski(),
                        "a different node answered"
                    ),
                    Err(error) => debug!(%ski, %error, "connecting failed"),
                }
                self.peers.connect_failed(ski, now());
            }
            Report::DataExchange(id) => {
                if let Some(link) = self.connections.get_mut(&id) {
                    link.exchanged = true;
                    let ski = link.ski;
                    if link.trust == PeerTrust::AutoAccepted {
                        link.trust = PeerTrust::Registered;
                        self.emit(NodeEvent::Registered(ski));
                    }
                    self.pairing_connected(ski);
                }
                self.peers.data_exchange_started(id);
            }
            Report::Closed(id, reason) => {
                if let Some(link) = self.connections.remove(&id) {
                    let removed = CloseReason::Terminated {
                        reason: ConnectionCloseReason::RemovedConnection,
                        local: false,
                    };
                    if reason == removed {
                        self.emit(NodeEvent::RemovedByPeer(link.ski));
                    }
                    if link.exchanged {
                        self.pairing_disconnected(link.ski);
                    }
                }
                self.peers.connection_closed(id, reason, now());
            }
        }
    }

    /// TLS and WebSocket are up: admit the connection and start SHIP on it.
    fn opened(&mut self, pending: PendingConnection) {
        let ski = pending.peer_ski();
        let fingerprint = pending.peer_fingerprint();
        // Nodes trusted through pairing are authenticated by their certificate.
        if self
            .pairing
            .pinned
            .get(&ski)
            .is_some_and(|pinned| *pinned != fingerprint)
        {
            debug!(%ski, %fingerprint, "refusing a certificate other than the paired one");
            if pending.role() == eebus_ship::Role::Client {
                self.peers.connect_failed(ski, now());
            }
            return;
        }
        self.identify_paired(ski, fingerprint);
        let admission = match self.peers.connection_opened(ski, pending.role(), now()) {
            Ok(admission) => admission,
            Err(limit) => return debug!(%ski, %limit, "refusing a connection"),
        };
        let mut config = (self.connection_config)(ski);
        config.trusted = admission.trust.is_trusted();
        let (app_events, app_rx) = mpsc::channel(EVENT_CAPACITY);
        let (connection, events) = pending.start(config).redirect(app_rx);
        self.connections.insert(
            admission.id,
            Link {
                sender: connection.sender().downgrade(),
                trust: admission.trust,
                ski,
                fingerprint,
                exchanged: false,
            },
        );
        tokio::spawn(monitor(
            admission.id,
            events,
            app_events,
            self.reports.clone(),
        ));
        self.emit(NodeEvent::Connected {
            connection,
            trust: admission.trust,
        });
    }

    fn carry_out_actions(&mut self) {
        while let Some(action) = self.peers.poll_action() {
            match action {
                Action::Connect { ski, endpoint } => {
                    let connector = self.connector.clone();
                    let reports = self.reports.clone();
                    tokio::spawn(async move {
                        let result = connect(&connector, &endpoint).await;
                        report(&reports, Report::Outgoing(ski, result));
                    });
                }
                Action::Close { id, reason } => {
                    self.with_sender(id, move |sender| async move { sender.close(reason).await });
                }
                Action::Trust(id) => {
                    self.with_sender(id, |sender| async move { sender.trust().await });
                }
                Action::Ping(id) => {
                    self.with_sender(id, |sender| async move { sender.ping().await });
                }
                _ => {}
            }
        }
    }

    /// Sends a command to a connection without waiting for its queue.
    fn with_sender<F, Fut>(&self, id: ConnectionId, command: F)
    where
        F: FnOnce(ShipSender) -> Fut,
        Fut: Future<Output = Result<(), crate::RequestError>> + Send + 'static,
    {
        if let Some(sender) = self
            .connections
            .get(&id)
            .and_then(|link| link.sender.upgrade())
        {
            let future = command(sender);
            tokio::spawn(async move {
                // A connection that is already closed needs nothing.
                let _ = future.await;
            });
        }
    }

    fn shutdown(self) {
        for sender in self
            .connections
            .into_values()
            .filter_map(|link| link.sender.upgrade())
        {
            tokio::spawn(async move {
                let _ = sender.close(ConnectionCloseReason::Unspecific).await;
            });
        }
        if let Some(discovery) = self.discovery {
            if let Err(error) = discovery.shutdown() {
                debug!(%error, "stopping mDNS failed");
            }
        }
    }
}

// --- SHIP Pairing Service ----------------------------------------------------------

impl NodeTask {
    /// Browses for pairing requests while one could be accepted.
    fn update_pairing_browser(&mut self) {
        if !self.pairing.listener.is_enabled() || self.pairing.browser.is_some() {
            return;
        }
        if let Some(discovery) = &self.discovery {
            match discovery.browse_pairing() {
                Ok(browser) => self.pairing.browser = Some(browser),
                Err(error) => debug!(%error, "cannot browse for pairing requests"),
            }
        }
    }

    fn pairing_event(&mut self, event: PairingEvent) {
        match event {
            PairingEvent::Found { name, request } => {
                if self.pairing.requests.get(&name) == Some(&request) {
                    return;
                }
                self.pairing.requests.insert(name, request.clone());
                self.evaluate(&request);
            }
            PairingEvent::Removed(name) => {
                self.pairing.requests.remove(&name);
            }
        }
    }

    fn evaluate_announced(&mut self) {
        let requests: Vec<PairingRequest> = self.pairing.requests.values().cloned().collect();
        for request in requests {
            if !self.pairing.listener.is_enabled() {
                break;
            }
            self.evaluate(&request);
        }
    }

    /// Evaluates a request as devA (Pairing Service chapter 9).
    fn evaluate(&mut self, request: &PairingRequest) {
        match self.pairing.listener.evaluate(request, now()) {
            Ok(()) => self.accepted(request),
            // Requests for other nodes, and further ones once paired, are ordinary.
            Err(Rejection::NotForThisNode | Rejection::NotProcessing) => {}
            Err(reason) => {
                debug!(trust_id = request.trust_id, %reason, "pairing request rejected");
                self.emit(NodeEvent::PairingRejected {
                    trust_id: request.trust_id.clone(),
                    reason,
                });
            }
        }
    }

    /// Trusts the node of an accepted request, and no longer the one paired before
    /// (Pairing Service 10.2, 10.3).
    fn accepted(&mut self, request: &PairingRequest) {
        let previous = self.pairing.paired.take();
        // The same node pairing again keeps its SKI.
        let same = previous
            .as_ref()
            .is_some_and(|previous| previous.fingerprint == request.trust_fingerprint);
        let replaced = previous
            .as_ref()
            .filter(|_| !same)
            .and_then(|previous| previous.ski);
        if let Some(previous) = replaced {
            self.peers.unregister(previous);
            self.pairing.pinned.remove(&previous);
        }
        self.pairing.paired = Some(PairedNode {
            ship_id: request.trust_id.clone(),
            fingerprint: request.trust_fingerprint,
            ski: previous.filter(|_| same).and_then(|previous| previous.ski),
        });
        // A connection of the node may be open already, waiting in the SHIP Hello.
        let waiting = self
            .connections
            .values()
            .find(|link| link.fingerprint == request.trust_fingerprint)
            .map(|link| link.ski);
        let node = self.pairing.paired.clone();
        if let Some(node) = node {
            self.emit(NodeEvent::PairingAccepted {
                node,
                history: self.pairing.listener.history().clone(),
                replaced,
            });
        }
        if let Some(ski) = waiting {
            self.identify_paired(ski, request.trust_fingerprint);
        }
        let discovered: Vec<DiscoveredNode> = self.discovered.values().cloned().collect();
        for node in &discovered {
            self.find_pairing_partner(node);
        }
        self.update_pairing_browser();
    }

    /// The paired node presented its certificate: register its SKI.
    fn identify_paired(&mut self, ski: Ski, fingerprint: Fingerprint) {
        let Some(paired) = &mut self.pairing.paired else {
            return;
        };
        if paired.ski.is_some() || paired.fingerprint != fingerprint {
            return;
        }
        paired.ski = Some(ski);
        let paired = paired.clone();
        self.pairing.pinned.insert(ski, fingerprint);
        self.peers.register(ski, now());
        self.emit(NodeEvent::PairedNodeIdentified(paired));
    }

    /// Connects to the partner of a pairing whose SKI is unknown when it is announced
    /// with its SHIP ID; its certificate must then match.
    fn find_pairing_partner(&mut self, node: &DiscoveredNode) {
        let partner = match (&self.pairing.paired, &self.pairing.announced) {
            (Some(paired), _) if paired.ski.is_none() && paired.ship_id == node.txt.id => {
                Some(paired.fingerprint)
            }
            (_, Some((_, _, target))) if target.ski.is_none() && target.ship_id == node.txt.id => {
                Some(target.fingerprint)
            }
            _ => None,
        };
        if let Some(fingerprint) = partner {
            self.pairing.pinned.insert(node.txt.ski, fingerprint);
            self.peers.register(node.txt.ski, now());
        }
    }

    /// Asks a node for trust as devZ.
    fn pair_with(&mut self, request: PairingRequest, target: PairingTarget) {
        self.withdraw_request();
        if let Some(ski) = target.ski {
            self.pairing.pinned.insert(ski, target.fingerprint);
            self.peers.register(ski, now());
        }
        let name = self.discovery.as_ref().and_then(|discovery| {
            // A new instance name for every request (Pairing Service 5.5).
            let instance = format!("addCu {}", &request.nonce.to_string()[..16]);
            discovery
                .announce_pairing(&instance, &self.pairing.host, self.pairing.port, &request)
                .map_err(|error| debug!(%error, "cannot announce the pairing request"))
                .ok()
        });
        self.pairing.announced = Some((PairingAnnouncement::new(request), name, target));
        let discovered: Vec<DiscoveredNode> = self.discovered.values().cloned().collect();
        for node in &discovered {
            self.find_pairing_partner(node);
        }
    }

    fn withdraw_request(&mut self) {
        let name = self
            .pairing
            .announced
            .as_mut()
            .and_then(|(_, name, _)| name.take());
        if let (Some(name), Some(discovery)) = (name, &self.discovery) {
            if let Err(error) = discovery.withdraw(&name) {
                debug!(%error, "cannot withdraw the pairing request");
            }
        }
    }

    fn pairing_connected(&mut self, ski: Ski) {
        if self.pairing.paired.as_ref().and_then(|paired| paired.ski) == Some(ski) {
            self.pairing.listener.paired_connected();
        }
        if let Some((announcement, _, target)) = &mut self.pairing.announced {
            if self.pairing.pinned.get(&ski) == Some(&target.fingerprint) {
                announcement.connected(now());
            }
        }
    }

    fn pairing_disconnected(&mut self, ski: Ski) {
        if self.pairing.paired.as_ref().and_then(|paired| paired.ski) == Some(ski) {
            self.pairing.listener.paired_disconnected(now());
        }
        if let Some((announcement, _, target)) = &mut self.pairing.announced {
            if self.pairing.pinned.get(&ski) == Some(&target.fingerprint) {
                announcement.disconnected();
            }
        }
    }
}

/// Passes a connection's events on to the application and tells the node what matters
/// for the connection policy.
async fn monitor(
    id: ConnectionId,
    mut events: mpsc::Receiver<Event>,
    app: mpsc::Sender<Event>,
    reports: mpsc::UnboundedSender<Report>,
) {
    while let Some(event) = events.recv().await {
        if let Event::DataExchangeReady(_) = event {
            report(&reports, Report::DataExchange(id));
        } else if let Event::Closed(reason) = event {
            report(&reports, Report::Closed(id, reason));
        }
        // The application may not want the events; the connection goes on anyway.
        drop(app.send(event).await);
    }
}

/// Accepts the next connection, not before `after`.
async fn accept(listener: &ShipListener, after: Option<Instant>) -> io::Result<Incoming> {
    if let Some(after) = after {
        sleep_until(after).await;
    }
    listener.accept().await
}

/// Reports to the node task, unless it has stopped.
fn report(reports: &mpsc::UnboundedSender<Report>, report: Report) {
    if reports.send(report).is_err() {
        debug!("the SHIP node has stopped");
    }
}

/// Connects to a node, trying its addresses (IPv4 first) until one works.
async fn connect(
    connector: &ShipConnector,
    endpoint: &Endpoint,
) -> Result<PendingConnection, TransportError> {
    let mut addresses = endpoint.addresses.clone();
    addresses.sort_by_key(IpAddr::is_ipv6);
    let mut last_error = TransportError::Io(io::Error::new(
        io::ErrorKind::AddrNotAvailable,
        "the node announced no address",
    ));
    for ip in addresses {
        let address = SocketAddr::new(ip, endpoint.port);
        match connector
            .connect(address, &endpoint.host, &endpoint.path)
            .await
        {
            Ok(pending) => return Ok(pending),
            Err(error) => last_error = error,
        }
    }
    Err(last_error)
}

async fn next_discovery(browser: Option<&mut Browser>) -> Option<DiscoveryEvent> {
    browser?.next().await
}

async fn next_pairing(browser: Option<&mut PairingBrowser>) -> Option<PairingEvent> {
    browser?.next().await
}

async fn next_rename(renames: Option<&mut Renames>) -> Option<Rename> {
    renames?.next().await
}

fn now() -> std::time::Instant {
    Instant::now().into_std()
}

/// Seed for the random delays of [`Peers`].
fn random_seed() -> u64 {
    let mut bytes = [0; 8];
    // Falls back to a fixed seed; the delays only need to differ between nodes.
    if openssl::rand::rand_bytes(&mut bytes).is_err() {
        return 0x5eed;
    }
    u64::from_le_bytes(bytes)
}
