//! SHIP transport for tokio: runs [`eebus_ship::Connection`]s over the network.
//!
//! The stack of SHIP TS v1.0.1:
//!
//! - **Discovery** ([`Discovery`]): DNS-SD/mDNS service `_ship._tcp` with the SHIP TXT
//!   record (chapter 7).
//! - **TLS 1.2** with OpenSSL (chapter 9): mutual authentication with self-signed
//!   ECDSA P-256 certificates, the mandatory `TLS_ECDHE_ECDSA_WITH_AES_128_CBC_SHA256`
//!   and the optional `..._AES_128_GCM_SHA256` suites, TLS records of at most 1024
//!   bytes, no compression or renegotiation.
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
//!             let trusted = false; // look up pending.peer_ski() in the trusted SKIs
//!             let mut connection = pending.start(Config {
//!                 trusted,
//!                 ..Config::new("EXAMPLE-NODE-1")
//!             });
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

mod discovery;
mod driver;
mod identity;
mod tls;
mod transport;
mod websocket;

pub use discovery::{
    Announcement, Browser, DiscoveredNode, Discovery, DiscoveryError, DiscoveryEvent,
    SERVICE_DOMAIN, ServiceName,
};
pub use driver::{RequestError, ShipConnection, ShipSender};
pub use identity::{Identity, IdentityError, ski_of};
/// The OpenSSL bindings used for TLS and certificates.
pub use openssl;
pub use transport::{Incoming, PendingConnection, ShipConnector, ShipListener, TransportError};
