//! An EEBUS node for tokio: a SPINE device ([`eebus_spine::Spine`]) that talks to other
//! devices over SHIP connections ([`eebus_ship_tokio::ShipNode`]).
//!
//! [`EebusNode`] runs both in one task: when a SHIP connection reaches data exchange,
//! SPINE starts on it (detailed discovery, use cases, ...), SHIP `data` with
//! `protocolId` `ee1.0` carries the SPINE datagrams, and SPINE stops when the
//! connection closes. The application registers the SKIs it trusts, reads
//! [`EebusEvent`]s, and works with the SPINE engine through [`EebusNode::spine`].
//!
//! Use case actors of [`eebus_usecases`] run in the same task: start the node with
//! [`EebusNode::with_use_cases`], get their events as [`EebusEvent::UseCase`], and
//! call them through [`EebusNode::use_cases`].
//!
//! # Example
//!
//! ```no_run
//! use eebus_spine::model::{DeviceTypeType, EntityTypeType};
//! use eebus_spine::{LocalDevice, LocalEntity};
//! use eebus_ship_tokio::{Identity, NodeConfig};
//! use eebus_tokio::{EebusConfig, EebusEvent, EebusNode};
//!
//! # async fn run(trusted: eebus_ship::Ski) -> Result<(), Box<dyn std::error::Error>> {
//! let identity = Identity::generate("example")?;
//! let mut device = LocalDevice::new("d:_n:EXAMPLE_1", Some(DeviceTypeType::EnergyManagementSystem));
//! device.add_entity(vec![1], LocalEntity::new(EntityTypeType::Cem))?;
//! let ship = NodeConfig::new(identity, "EXAMPLE-1", "Example");
//! let mut node = EebusNode::start(EebusConfig::new(ship, device)).await?;
//! node.register(trusted);
//! while let Some(event) = node.next_event().await {
//!     if let EebusEvent::Spine(eebus_spine::Event::Discovered(remote)) = event {
//!         let device = node.spine(move |spine, _| spine.remote(remote).cloned()).await?;
//!         println!("{device:?}");
//!     }
//! }
//! # Ok(())
//! # }
//! ```
#![doc(html_logo_url = "https://raw.githubusercontent.com/fran1215/eebus-rs/main/assets/logo.svg")]
#![forbid(unsafe_code)]

use core::convert::Infallible;
use core::fmt;
use std::collections::HashMap;

use eebus_ship::connection::{Event as ShipEvent, Restrictions};
use eebus_ship::model::ConnectionCloseReason;
use eebus_ship::peers::Endpoint;
use eebus_ship::{PROTOCOL_ID_SPINE, Ski};
use eebus_ship_tokio::{NodeConfig, NodeError, NodeEvent, ShipNode, ShipSender};
use eebus_spine::model::Datagram;
use eebus_spine::{LocalDevice, Output, RemoteId, Spine, SpineConfig};
use eebus_usecases::UseCase;
use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::{mpsc, oneshot};
use tokio::time::{Instant, sleep_until};
use tracing::debug;

/// Datagrams queued for a connection. A peer that takes them more slowly than SPINE
/// produces them is disconnected once this many wait, instead of holding up the
/// node or filling its memory.
const OUTBOUND_CAPACITY: usize = 1024;
/// Connection events waiting for the node task. When it falls behind, the
/// connections stop reading from their peers until it catches up.
const CONNECTION_EVENT_CAPACITY: usize = 256;

/// Settings of an [`EebusNode`]. Start from [`EebusConfig::new`] and change the
/// fields you need; more may be added.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct EebusConfig {
    /// The SHIP node: identity, listening address, mDNS, connection policy.
    pub ship: NodeConfig,
    /// The local SPINE device.
    pub device: LocalDevice,
    /// SPINE settings.
    pub spine: SpineConfig,
}

impl EebusConfig {
    /// Settings for the SHIP node `ship` and the SPINE device `device`, with the
    /// default SPINE settings.
    #[must_use]
    pub fn new(ship: NodeConfig, device: LocalDevice) -> Self {
        Self {
            ship,
            device,
            spine: SpineConfig::default(),
        }
    }
}

/// Something that happened at an [`EebusNode`]; `E` is the event type of its use
/// cases.
#[derive(Debug)]
#[non_exhaustive]
pub enum EebusEvent<E = Infallible> {
    /// A SHIP node event: discovery, registrations, renames. (Connections are
    /// reported as [`EebusEvent::Connected`] instead.)
    Ship(NodeEvent),
    /// A SHIP connection started; SPINE starts once its data exchange does.
    ShipConnected {
        /// The peer.
        ski: Ski,
        /// Commands for the SHIP connection, e.g. to send a PIN.
        sender: ShipSender,
    },
    /// An event of a SHIP connection, e.g. the peer's PIN state.
    ShipConnection {
        /// The peer.
        ski: Ski,
        /// The event.
        event: ShipEvent,
    },
    /// SPINE communication with a device started.
    Connected {
        /// The peer.
        ski: Ski,
        /// Its id in the SPINE engine.
        remote: RemoteId,
        /// Data restrictions because of PINs.
        restrictions: Restrictions,
    },
    /// The connection with a device ended.
    Disconnected {
        /// The peer.
        ski: Ski,
        /// Its id in the SPINE engine, if SPINE had started.
        remote: Option<RemoteId>,
    },
    /// A SPINE event. Requests that a use case answered are not passed on.
    Spine(eebus_spine::Event),
    /// An event of the use cases.
    UseCase(E),
}

/// The node has stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the EEBUS node has stopped")]
pub struct Stopped;

type Job<U> = Box<dyn FnOnce(&mut Spine, &mut U, std::time::Instant) + Send>;

enum Command<U> {
    Register(Ski),
    Unregister(Ski),
    SetEndpoint(Ski, Endpoint),
    Job(Job<U>),
}

/// An EEBUS node with the use cases `U`; see the [crate documentation](crate).
/// Dropping it stops the node.
///
/// Read its events promptly with [`EebusNode::next_event`]: their queue has no limit,
/// so that an application that calls [`EebusNode::spine`] while handling an event
/// cannot block the node.
pub struct EebusNode<U: UseCase = ()> {
    commands: mpsc::UnboundedSender<Command<U>>,
    events: mpsc::UnboundedReceiver<EebusEvent<U::Event>>,
    ski: Ski,
    local_addr: core::net::SocketAddr,
}

impl<U: UseCase> fmt::Debug for EebusNode<U> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EebusNode")
            .field("ski", &self.ski)
            .field("local_addr", &self.local_addr)
            .finish_non_exhaustive()
    }
}

impl EebusNode {
    /// Starts the node without use cases: the application works with the SPINE
    /// engine alone.
    ///
    /// # Errors
    ///
    /// As [`ShipNode::start`].
    pub async fn start(config: EebusConfig) -> Result<Self, NodeError> {
        Self::with_use_cases(config, ()).await
    }
}

impl<U> EebusNode<U>
where
    U: UseCase + Send + 'static,
    U::Event: Send + 'static,
{
    /// Starts the node with use cases, e.g. a tuple of actors that were set up on
    /// `config.device`.
    ///
    /// # Errors
    ///
    /// As [`ShipNode::start`].
    pub async fn with_use_cases(config: EebusConfig, use_cases: U) -> Result<Self, NodeError> {
        let node = ShipNode::start(config.ship).await?;
        let ski = node.ski();
        let local_addr = node.local_addr();
        let (commands, command_rx) = mpsc::unbounded_channel();
        let (events, event_rx) = mpsc::unbounded_channel();
        let (connection_events, connection_rx) = mpsc::channel(CONNECTION_EVENT_CAPACITY);
        let task = Task {
            node,
            spine: Spine::new(config.device, config.spine),
            use_cases,
            connections: HashMap::new(),
            remotes: HashMap::new(),
            next_connection: 0,
            commands: command_rx,
            connection_events,
            connection_rx,
            events,
        };
        tokio::spawn(task.run());
        Ok(Self {
            commands,
            events: event_rx,
            ski,
            local_addr,
        })
    }

    /// Runs `job` on the use cases and the SPINE engine (with the current time) and
    /// returns its result; the messages it creates are sent right after.
    ///
    /// # Errors
    ///
    /// [`Stopped`] if the node has stopped.
    pub async fn use_cases<R, F>(&self, job: F) -> Result<R, Stopped>
    where
        R: Send + 'static,
        F: FnOnce(&mut Spine, &mut U, std::time::Instant) -> R + Send + 'static,
    {
        let (reply, result) = oneshot::channel();
        let job: Job<U> = Box::new(move |spine, use_cases, now| {
            // The caller may have stopped waiting.
            drop(reply.send(job(spine, use_cases, now)));
        });
        self.commands.send(Command::Job(job)).map_err(|_| Stopped)?;
        result.await.map_err(|_| Stopped)
    }

    /// Runs `job` on the SPINE engine (with the current time) and returns its result;
    /// the messages it creates are sent right after.
    ///
    /// # Errors
    ///
    /// [`Stopped`] if the node has stopped.
    pub async fn spine<R, F>(&self, job: F) -> Result<R, Stopped>
    where
        R: Send + 'static,
        F: FnOnce(&mut Spine, std::time::Instant) -> R + Send + 'static,
    {
        self.use_cases(move |spine, _, now| job(spine, now)).await
    }
}

impl<U: UseCase> EebusNode<U> {
    /// The SKI of this node.
    #[must_use]
    pub const fn ski(&self) -> Ski {
        self.ski
    }

    /// The address the SHIP node listens on.
    #[must_use]
    pub const fn local_addr(&self) -> core::net::SocketAddr {
        self.local_addr
    }

    /// The next event; `None` once the node stopped.
    pub async fn next_event(&mut self) -> Option<EebusEvent<U::Event>> {
        self.events.recv().await
    }

    /// Trusts the node with `ski`; see [`ShipNode::register`].
    pub fn register(&self, ski: Ski) {
        self.send(Command::Register(ski));
    }

    /// Stops trusting the node with `ski`; see [`ShipNode::unregister`].
    pub fn unregister(&self, ski: Ski) {
        self.send(Command::Unregister(ski));
    }

    /// Where the node with `ski` can be reached without mDNS; see
    /// [`ShipNode::set_endpoint`].
    pub fn set_endpoint(&self, ski: Ski, endpoint: Endpoint) {
        self.send(Command::SetEndpoint(ski, endpoint));
    }

    fn send(&self, command: Command<U>) {
        if self.commands.send(command).is_err() {
            debug!("the EEBUS node has stopped");
        }
    }
}

struct Connection {
    ski: Ski,
    sender: ShipSender,
    /// The SPINE datagrams waiting to be sent, in order.
    outbound: mpsc::Sender<serde_json::Value>,
    remote: Option<RemoteId>,
    /// Closing because the peer took datagrams too slowly.
    overflowed: bool,
}

struct Task<U: UseCase> {
    node: ShipNode,
    spine: Spine,
    use_cases: U,
    /// SHIP connections by a local number.
    connections: HashMap<u64, Connection>,
    /// SPINE remotes and their connection.
    remotes: HashMap<RemoteId, u64>,
    next_connection: u64,
    commands: mpsc::UnboundedReceiver<Command<U>>,
    connection_events: mpsc::Sender<(u64, ShipEvent)>,
    connection_rx: mpsc::Receiver<(u64, ShipEvent)>,
    events: mpsc::UnboundedSender<EebusEvent<U::Event>>,
}

impl<U: UseCase> Task<U> {
    async fn run(mut self) {
        self.use_cases.start(&mut self.spine, now());
        loop {
            self.flush();
            let timeout = [self.spine.poll_timeout(), self.use_cases.poll_timeout()]
                .into_iter()
                .flatten()
                .min()
                .map(Instant::from_std);
            tokio::select! {
                event = self.node.next_event() => match event {
                    Some(event) => self.node_event(event),
                    None => return,
                },
                Some((id, event)) = self.connection_rx.recv() => self.connection_event(id, event),
                command = self.commands.recv() => match command {
                    Some(command) => self.command(command),
                    None => return,
                },
                () = sleep_until_some(timeout) => {
                    let now = now();
                    self.spine.handle_timeout(now);
                    self.use_cases.handle_timeout(&mut self.spine, now);
                }
            }
        }
    }

    fn emit(&self, event: EebusEvent<U::Event>) {
        if self.events.send(event).is_err() {
            debug!("the application no longer reads EEBUS events");
        }
    }

    fn command(&mut self, command: Command<U>) {
        match command {
            Command::Register(ski) => self.node.register(ski),
            Command::Unregister(ski) => self.node.unregister(ski),
            Command::SetEndpoint(ski, endpoint) => self.node.set_endpoint(ski, endpoint),
            Command::Job(job) => job(&mut self.spine, &mut self.use_cases, now()),
        }
    }

    fn node_event(&mut self, event: NodeEvent) {
        let NodeEvent::Connected { mut connection, .. } = event else {
            return self.emit(EebusEvent::Ship(event));
        };
        let id = self.next_connection;
        self.next_connection += 1;
        let ski = connection.peer_ski();
        let sender = connection.sender().clone();
        let (outbound, mut datagrams) = mpsc::channel(OUTBOUND_CAPACITY);
        self.connections.insert(
            id,
            Connection {
                ski,
                sender: sender.clone(),
                outbound,
                remote: None,
                overflowed: false,
            },
        );
        let events = self.connection_events.clone();
        tokio::spawn(async move {
            while let Some(event) = connection.next_event().await {
                if events.send((id, event)).await.is_err() {
                    break;
                }
            }
        });
        // Sends the datagrams of the connection, so a slow peer holds up only itself.
        let writer = sender.clone();
        tokio::spawn(async move {
            while let Some(payload) = datagrams.recv().await {
                if let Err(error) = writer.send_data(PROTOCOL_ID_SPINE, payload).await {
                    debug!(%error, "sending a SPINE datagram failed");
                    break;
                }
            }
        });
        self.emit(EebusEvent::ShipConnected { ski, sender });
    }

    fn connection_event(&mut self, id: u64, event: ShipEvent) {
        let Some(connection) = self.connections.get_mut(&id) else {
            return;
        };
        let ski = connection.ski;
        #[expect(
            clippy::wildcard_enum_match_arm,
            reason = "every other connection event is passed on"
        )]
        match event {
            ShipEvent::DataExchangeReady(restrictions) => {
                let remote = self.spine.connected(now());
                connection.remote = Some(remote);
                self.remotes.insert(remote, id);
                self.emit(EebusEvent::Connected {
                    ski,
                    remote,
                    restrictions,
                });
            }
            ShipEvent::Data(data) if data.header.protocol_id == PROTOCOL_ID_SPINE => {
                let Some(remote) = connection.remote else {
                    return;
                };
                match eebus_json::from_value::<Datagram>(data.payload) {
                    Ok(datagram) => self.spine.handle_datagram(remote, datagram.datagram, now()),
                    Err(error) => debug!(%ski, %error, "ignoring an invalid SPINE datagram"),
                }
            }
            ShipEvent::Closed(reason) => {
                let remote = connection.remote;
                self.connections.remove(&id);
                if let Some(remote) = remote {
                    self.remotes.remove(&remote);
                    self.spine.disconnected(remote);
                }
                debug!(%ski, ?reason, "connection closed");
                self.emit(EebusEvent::Disconnected { ski, remote });
            }
            event => self.emit(EebusEvent::ShipConnection { ski, event }),
        }
    }

    /// Queues the datagrams of the SPINE engine, in order, lets the use cases handle
    /// its events and passes them on.
    fn flush(&mut self) {
        while let Some(output) = self.spine.poll_output() {
            match output {
                Output::Send { remote, datagram } => {
                    let Some(connection) = self
                        .remotes
                        .get(&remote)
                        .and_then(|id| self.connections.get_mut(id))
                        .filter(|connection| !connection.overflowed)
                    else {
                        continue;
                    };
                    let payload = match eebus_json::to_value(&Datagram {
                        datagram: *datagram,
                    }) {
                        Ok(payload) => payload,
                        Err(error) => {
                            debug!(%error, "cannot encode a SPINE datagram");
                            continue;
                        }
                    };
                    match connection.outbound.try_send(payload) {
                        // A closed queue means the connection is closing anyway.
                        Ok(()) | Err(TrySendError::Closed(_)) => {}
                        Err(TrySendError::Full(_)) => {
                            debug!(ski = %connection.ski, "the peer takes datagrams too slowly");
                            connection.overflowed = true;
                            close(connection.sender.clone());
                        }
                    }
                }
                Output::Event(event) => {
                    if let eebus_spine::Event::AddressConflict(remote) = &event {
                        self.close(*remote);
                    }
                    let flow = self.use_cases.handle_event(&mut self.spine, &event, now());
                    if flow.is_continue() {
                        self.emit(EebusEvent::Spine(event));
                    }
                }
            }
            while let Some(event) = self.use_cases.poll_event() {
                self.emit(EebusEvent::UseCase(event));
            }
        }
        while let Some(event) = self.use_cases.poll_event() {
            self.emit(EebusEvent::UseCase(event));
        }
    }

    /// SPINE TS 7.1.1.5.1: a device with this device's address is disconnected.
    fn close(&self, remote: RemoteId) {
        if let Some(connection) = self
            .remotes
            .get(&remote)
            .and_then(|id| self.connections.get(id))
        {
            close(connection.sender.clone());
        }
    }
}

/// Closes a connection without waiting for it.
fn close(sender: ShipSender) {
    tokio::spawn(async move {
        // A connection that is already closed needs nothing.
        drop(sender.close(ConnectionCloseReason::Unspecific).await);
    });
}

fn now() -> std::time::Instant {
    Instant::now().into_std()
}

async fn sleep_until_some(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => sleep_until(deadline).await,
        None => core::future::pending().await,
    }
}
