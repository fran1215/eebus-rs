//! SHIP transport for tokio: runs [`eebus_ship::Connection`]s over the network.
//!
//! [`ShipNode`] is the complete node: it listens, announces itself, finds and connects
//! to the nodes the application registers, reconnects, and resolves double connections
//! and connection limits with the [`Peers`](eebus_ship::peers::Peers) policy. The
//! building blocks below it can also be used on their own (see the example).
//!
//! The stack of SHIP TS v1.0.1:
//!
//! - **Discovery** ([`Discovery`]): DNS-SD/mDNS service `_ship._tcp` with the SHIP TXT
//!   record (chapter 7), on every network interface or on those selected with
//!   [`Interfaces`].
//! - **TLS 1.2** with OpenSSL (chapter 9): mutual authentication with self-signed
//!   ECDSA P-256 certificates, the mandatory `TLS_ECDHE_ECDSA_WITH_AES_128_CBC_SHA256`
//!   and the optional `..._AES_128_GCM_SHA256` suites, TLS records of at most 1024
//!   bytes, no compression or renegotiation, session resumption in both roles.
//! - **WebSocket** (chapter 10) with the subprotocol `ship`, binary frames only, and a
//!   ping every 50 s answered within 10 s.
//! - **Identity** ([`Identity`]): the node certificate and its SKI (chapter 12).
//!
//! Trust is not decided here: TLS accepts any certificate and reports the peer's SKI,
//! and the application decides whether it trusts that SKI in the SHIP Hello phase.
//!
//! # Example
//!
//! ```no_run
//! use eebus_ship_tokio::{Identity, NodeConfig, NodeEvent, ShipNode};
//!
//! # async fn run(trusted: eebus_ship::Ski) -> Result<(), Box<dyn std::error::Error>> {
//! // Generate once, then store and reload it: peers trust its SKI.
//! let identity = Identity::generate("example")?;
//! let mut node = ShipNode::start(NodeConfig::new(identity, "EXAMPLE-NODE-1", "Example")).await?;
//! node.register(trusted);
//! while let Some(event) = node.next_event().await {
//!     if let NodeEvent::Connected { mut connection, .. } = event {
//!         tokio::spawn(async move {
//!             while let Some(event) = connection.next_event().await {
//!                 println!("{event:?}");
//!             }
//!         });
//!     }
//! }
//! # Ok(())
//! # }
//! ```
//!
//! The same with the building blocks, without connection management:
//!
//! ```no_run
//! use eebus_ship::connection::{Config, Event};
//! use eebus_ship_tokio::{Identity, ShipConnector, ShipListener};
//!
//! # async fn run() -> Result<(), Box<dyn std::error::Error>> {
//! // Generate once, then store and reload it: peers trust its SKI.
//! let identity = Identity::generate("example")?;
//!
//! // Accept connections.
//! let listener = ShipListener::bind("0.0.0.0:4711", &identity).await?;
//! tokio::spawn(async move {
//!     while let Ok(incoming) = listener.accept().await {
//!         tokio::spawn(async move {
//!             let Ok(pending) = incoming.handshake().await else { return };
//!             let mut config = Config::new("EXAMPLE-NODE-1");
//!             config.trusted = false; // look up pending.peer_ski() in the trusted SKIs
//!             let mut connection = pending.start(config);
//!             while let Some(event) = connection.next_event().await {
//!                 println!("{event:?}");
//!             }
//!         });
//!     }
//! });
//!
//! // Connect to a node found with `Discovery`.
//! let connector = ShipConnector::new(&identity)?;
//! let pending = connector
//!     .connect("192.168.1.20:4712".parse()?, "OTHER-NODE.local.", "/ship/")
//!     .await?;
//! let mut connection = pending.start(Config::new("EXAMPLE-NODE-1"));
//! while let Some(event) = connection.next_event().await {
//!     if let Event::DataExchangeReady(_) = event {
//!         let payload = serde_json::json!({"datagram": []});
//!         connection.sender().send_data(eebus_ship::PROTOCOL_ID_SPINE, payload).await?;
//!     }
//! }
//! # Ok(())
//! # }
//! ```

#![doc(html_logo_url = "https://raw.githubusercontent.com/fran1215/eebus-rs/main/assets/logo.svg")]

extern crate alloc;

mod discovery;
mod driver;
mod identity;
mod node;
mod tls;
mod transport;
mod websocket;

pub use discovery::{
    Announcement, Browser, DiscoveredNode, Discovery, DiscoveryError, DiscoveryEvent, Interface,
    Interfaces, PAIRING_DOMAIN, PairingBrowser, PairingEvent, Rename, Renames, SERVICE_DOMAIN,
    ServiceName,
};
pub use driver::{RequestError, ShipConnection, ShipSender};
pub use identity::{Identity, IdentityError, fingerprint_of, ski_of};
pub use node::{
    ConnectionConfig, MdnsConfig, NoRandomness, NodeConfig, NodeError, NodeEvent, PairedNode,
    PairingConfig, ShipNode,
};
/// The OpenSSL bindings used for TLS and certificates.
pub use openssl;
pub use transport::{Incoming, PendingConnection, ShipConnector, ShipListener, TransportError};
