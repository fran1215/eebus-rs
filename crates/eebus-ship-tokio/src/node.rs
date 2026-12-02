//! A complete SHIP node: listens, announces itself, finds and connects to trusted
//! nodes and manages the connections with the [`Peers`] policy.

use alloc::sync::Arc;
use core::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::collections::HashMap;

use eebus_ship::Ski;
use eebus_ship::connection::{CloseReason, Config, Event};
use eebus_ship::discovery::TxtRecord;
use eebus_ship::model::ConnectionCloseReason;
use eebus_ship::peers::{Action, ConnectionId, Endpoint, PeerTrust, Peers, PeersConfig};
use tokio::sync::mpsc;
use tokio::time::Instant;
use tracing::debug;

use crate::{
    Announcement, Browser, DiscoveredNode, Discovery, DiscoveryError, DiscoveryEvent, Identity,
    PendingConnection, Rename, Renames, ServiceName, ShipConnection, ShipConnector, ShipListener,
    ShipSender, TransportError,
};

/// Capacity of the event queue of every connection handed to the application.
const EVENT_CAPACITY: usize = 64;

/// How a node presents itself via mDNS (SHIP TS 7).
#[derive(Debug, Clone, PartialEq, Eq)]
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
}

/// The SHIP settings of the connection with a peer. The node sets
/// [`Config::trusted`] itself.
pub type ConnectionConfig = dyn Fn(Ski) -> Config + Send + Sync;

/// Settings of a [`ShipNode`].
#[derive(Clone)]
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
    /// SHIP settings per peer, e.g. this node's PIN for it. Default:
    /// [`Config::new`] with the SHIP ID.
    pub connection_config: Arc<ConnectionConfig>,
}

impl core::fmt::Debug for NodeConfig {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("NodeConfig")
            .field("identity", &self.identity)
            .field("ship_id", &self.ship_id)
            .field("listen", &self.listen)
            .field("path", &self.path)
            .field("mdns", &self.mdns)
            .field("peers", &self.peers)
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
            mdns: Some(MdnsConfig {
                instance: instance.into(),
                brand: None,
                device_type: None,
                model: None,
            }),
            peers: PeersConfig::default(),
            connection_config: Arc::new(move |_| Config::new(config_id.clone())),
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
}

enum Command {
    Register(Ski),
    Unregister(Ski),
    SetEndpoint(Ski, Endpoint),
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
        let (commands, command_rx) = mpsc::unbounded_channel();
        let (event_tx, events) = mpsc::unbounded_channel();
        let (reports, report_rx) = mpsc::unbounded_channel();
        let task = NodeTask {
            peers: Peers::new(ski, config.peers.clone(), random_seed()),
            listener,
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
        };
        tokio::spawn(task.run());
        Ok(Self {
            commands,
            events,
            ski,
            local_addr,
        })
    }

    /// The SKI of this node.
    #[must_use]
    pub const fn ski(&self) -> Ski {
        self.ski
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
    let discovery = Discovery::new()?;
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
    connections: HashMap<ConnectionId, (ShipSender, PeerTrust, Ski)>,
    commands: mpsc::UnboundedReceiver<Command>,
    reports: mpsc::UnboundedSender<Report>,
    report_rx: mpsc::UnboundedReceiver<Report>,
    events: mpsc::UnboundedSender<NodeEvent>,
    connection_config: Arc<ConnectionConfig>,
}

impl NodeTask {
    async fn run(mut self) {
        loop {
            self.carry_out_actions();
            let timeout = self.peers.poll_timeout().map(Instant::from_std);
            tokio::select! {
                incoming = self.listener.accept() => match incoming {
                    Ok(incoming) if self.peers.can_accept() => {
                        let reports = self.reports.clone();
                        tokio::spawn(async move {
                            report(&reports, Report::Incoming(incoming.handshake().await));
                        });
                    }
                    // SHIP TS 8.1: no room; the connection is closed right away.
                    Ok(_) => debug!("connection limit reached, refusing a connection"),
                    Err(error) => debug!(%error, "accepting a connection failed"),
                },
                Some(event) = next_discovery(self.browser.as_mut()) => self.discovered(event),
                Some(rename) = next_rename(self.renames.as_mut()) => {
                    self.emit(NodeEvent::Renamed(rename));
                }
                command = self.commands.recv() => match command {
                    Some(command) => self.command(command),
                    None => return self.shutdown(),
                },
                Some(report) = self.report_rx.recv() => self.report(report),
                () = crate::driver::sleep_until_some(timeout) => self.peers.handle_timeout(now()),
            }
        }
    }

    fn emit(&self, event: NodeEvent) {
        if self.events.send(event).is_err() {
            debug!("the application no longer reads node events");
        }
    }

    fn command(&mut self, command: Command) {
        match command {
            Command::Register(ski) => self.peers.register(ski, now()),
            Command::Unregister(ski) => self.peers.unregister(ski),
            Command::SetEndpoint(ski, endpoint) => {
                self.peers.discovered(ski, endpoint, false, now());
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
            Report::Incoming(Ok(pending)) => self.opened(pending),
            Report::Incoming(Err(error)) => debug!(%error, "incoming handshake failed"),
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
                if let Some((_, trust, ski)) = self.connections.get_mut(&id) {
                    if *trust == PeerTrust::AutoAccepted {
                        *trust = PeerTrust::Registered;
                        let ski = *ski;
                        self.emit(NodeEvent::Registered(ski));
                    }
                }
                self.peers.data_exchange_started(id);
            }
            Report::Closed(id, reason) => {
                if let Some((_, _, ski)) = self.connections.remove(&id) {
                    let removed = CloseReason::Terminated {
                        reason: ConnectionCloseReason::RemovedConnection,
                        local: false,
                    };
                    if reason == removed {
                        self.emit(NodeEvent::RemovedByPeer(ski));
                    }
                }
                self.peers.connection_closed(id, reason, now());
            }
        }
    }

    /// TLS and WebSocket are up: admit the connection and start SHIP on it.
    fn opened(&mut self, pending: PendingConnection) {
        let ski = pending.peer_ski();
        let admission = match self.peers.connection_opened(ski, pending.role(), now()) {
            Ok(admission) => admission,
            Err(limit) => return debug!(%ski, %limit, "refusing a connection"),
        };
        let config = Config {
            trusted: admission.trust.is_trusted(),
            ..(self.connection_config)(ski)
        };
        let (app_events, app_rx) = mpsc::channel(EVENT_CAPACITY);
        let (connection, events) = pending.start(config).redirect(app_rx);
        self.connections.insert(
            admission.id,
            (connection.sender().clone(), admission.trust, ski),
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
        if let Some((sender, _, _)) = self.connections.get(&id) {
            let future = command(sender.clone());
            tokio::spawn(async move {
                // A connection that is already closed needs nothing.
                let _ = future.await;
            });
        }
    }

    fn shutdown(self) {
        for (sender, _, _) in self.connections.into_values() {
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
    let mut last_error = TransportError::Io(std::io::Error::new(
        std::io::ErrorKind::AddrNotAvailable,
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
