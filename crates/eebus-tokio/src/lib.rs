//! An EEBUS node for tokio: a SPINE device ([`eebus_spine::Spine`]) that talks to other
//! devices over SHIP connections ([`eebus_ship_tokio::ShipNode`]).
//!
//! [`EebusNode`] runs both in one task: when a SHIP connection reaches data exchange,
//! SPINE starts on it (detailed discovery, use cases, ...), SHIP `data` with
//! `protocolId` `ee1.0` carries the SPINE datagrams, and SPINE stops when the
//! connection closes. The application registers the SKIs it trusts, reads
//! [`EebusEvent`]s, and works with the SPINE engine through [`EebusNode::spine`].
//!
//! # Example
//!
//! ```no_run
//! use eebus_spine::model::{DeviceTypeType, EntityTypeType};
//! use eebus_spine::{LocalDevice, LocalEntity, SpineConfig};
//! use eebus_ship_tokio::{Identity, NodeConfig};
//! use eebus_tokio::{EebusConfig, EebusEvent, EebusNode};
//!
//! # async fn run(trusted: eebus_ship::Ski) -> Result<(), Box<dyn std::error::Error>> {
//! let identity = Identity::generate("example")?;
//! let mut device = LocalDevice::new("d:_n:EXAMPLE_1", Some(DeviceTypeType::EnergyManagementSystem));
//! device.add_entity(vec![1], LocalEntity::new(EntityTypeType::Cem))?;
//! let mut node = EebusNode::start(EebusConfig {
//!     ship: NodeConfig::new(identity, "EXAMPLE-1", "Example"),
//!     device,
//!     spine: SpineConfig::default(),
//! })
//! .await?;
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
#![forbid(unsafe_code)]

use std::collections::HashMap;

use eebus_ship::connection::{Event as ShipEvent, Restrictions};
use eebus_ship::model::ConnectionCloseReason;
use eebus_ship::peers::Endpoint;
use eebus_ship::{PROTOCOL_ID_SPINE, Ski};
use eebus_ship_tokio::{NodeConfig, NodeError, NodeEvent, ShipNode, ShipSender};
use eebus_spine::model::Datagram;
use eebus_spine::{LocalDevice, Output, RemoteId, Spine, SpineConfig};
use tokio::sync::{mpsc, oneshot};
use tokio::time::{Instant, sleep_until};
use tracing::debug;

/// Settings of an [`EebusNode`].
#[derive(Debug, Clone)]
pub struct EebusConfig {
    /// The SHIP node: identity, listening address, mDNS, connection policy.
    pub ship: NodeConfig,
    /// The local SPINE device.
    pub device: LocalDevice,
    /// SPINE settings.
    pub spine: SpineConfig,
}

/// Something that happened at an [`EebusNode`].
#[derive(Debug)]
#[non_exhaustive]
pub enum EebusEvent {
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
    /// A SPINE event.
    Spine(eebus_spine::Event),
}

/// The node has stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the EEBUS node has stopped")]
pub struct Stopped;

type SpineJob = Box<dyn FnOnce(&mut Spine, std::time::Instant) + Send>;

enum Command {
    Register(Ski),
    Unregister(Ski),
    SetEndpoint(Ski, Endpoint),
    Spine(SpineJob),
}

/// An EEBUS node; see the [crate documentation](crate). Dropping it stops the node.
#[derive(Debug)]
pub struct EebusNode {
    commands: mpsc::UnboundedSender<Command>,
    events: mpsc::UnboundedReceiver<EebusEvent>,
    ski: Ski,
    local_addr: core::net::SocketAddr,
}

impl EebusNode {
    /// Starts the node.
    ///
    /// # Errors
    ///
    /// As [`ShipNode::start`].
    pub async fn start(config: EebusConfig) -> Result<Self, NodeError> {
        let node = ShipNode::start(config.ship).await?;
        let ski = node.ski();
        let local_addr = node.local_addr();
        let (commands, command_rx) = mpsc::unbounded_channel();
        let (events, event_rx) = mpsc::unbounded_channel();
        let (connection_events, connection_rx) = mpsc::unbounded_channel();
        let task = Task {
            node,
            spine: Spine::new(config.device, config.spine),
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
    pub async fn next_event(&mut self) -> Option<EebusEvent> {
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
        let (reply, result) = oneshot::channel();
        let job: SpineJob = Box::new(move |spine, now| {
            // The caller may have stopped waiting.
            drop(reply.send(job(spine, now)));
        });
        self.commands
            .send(Command::Spine(job))
            .map_err(|_| Stopped)?;
        result.await.map_err(|_| Stopped)
    }

    fn send(&self, command: Command) {
        if self.commands.send(command).is_err() {
            debug!("the EEBUS node has stopped");
        }
    }
}

struct Connection {
    ski: Ski,
    sender: ShipSender,
    remote: Option<RemoteId>,
}

struct Task {
    node: ShipNode,
    spine: Spine,
    /// SHIP connections by a local number.
    connections: HashMap<u64, Connection>,
    /// SPINE remotes and their connection.
    remotes: HashMap<RemoteId, u64>,
    next_connection: u64,
    commands: mpsc::UnboundedReceiver<Command>,
    connection_events: mpsc::UnboundedSender<(u64, ShipEvent)>,
    connection_rx: mpsc::UnboundedReceiver<(u64, ShipEvent)>,
    events: mpsc::UnboundedSender<EebusEvent>,
}

impl Task {
    async fn run(mut self) {
        loop {
            self.flush().await;
            let timeout = self.spine.poll_timeout().map(Instant::from_std);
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
                () = sleep_until_some(timeout) => self.spine.handle_timeout(now()),
            }
        }
    }

    fn emit(&self, event: EebusEvent) {
        if self.events.send(event).is_err() {
            debug!("the application no longer reads EEBUS events");
        }
    }

    fn command(&mut self, command: Command) {
        match command {
            Command::Register(ski) => self.node.register(ski),
            Command::Unregister(ski) => self.node.unregister(ski),
            Command::SetEndpoint(ski, endpoint) => self.node.set_endpoint(ski, endpoint),
            Command::Spine(job) => job(&mut self.spine, now()),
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
        self.connections.insert(
            id,
            Connection {
                ski,
                sender: sender.clone(),
                remote: None,
            },
        );
        let events = self.connection_events.clone();
        tokio::spawn(async move {
            while let Some(event) = connection.next_event().await {
                if events.send((id, event)).is_err() {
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

    /// Sends the datagrams of the SPINE engine, in order, and passes on its events.
    async fn flush(&mut self) {
        while let Some(output) = self.spine.poll_output() {
            match output {
                Output::Send { remote, datagram } => {
                    let Some(connection) = self
                        .remotes
                        .get(&remote)
                        .and_then(|id| self.connections.get(id))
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
                    if let Err(error) = connection
                        .sender
                        .send_data(PROTOCOL_ID_SPINE, payload)
                        .await
                    {
                        debug!(ski = %connection.ski, %error, "sending a SPINE datagram failed");
                    }
                }
                Output::Event(event) => {
                    if let eebus_spine::Event::AddressConflict(remote) = &event {
                        self.close(*remote);
                    }
                    self.emit(EebusEvent::Spine(event));
                }
            }
        }
    }

    /// SPINE TS 7.1.1.5.1: a device with this device's address is disconnected.
    fn close(&self, remote: RemoteId) {
        if let Some(connection) = self
            .remotes
            .get(&remote)
            .and_then(|id| self.connections.get(id))
        {
            let sender = connection.sender.clone();
            tokio::spawn(async move {
                drop(sender.close(ConnectionCloseReason::Unspecific).await);
            });
        }
    }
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
