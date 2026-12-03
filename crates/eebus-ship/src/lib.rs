//! Sans-IO implementation of SHIP (EEBUS Smart Home IP, TS v1.0.1).
//!
//! SHIP carries EEBUS application data (SPINE) between two nodes over
//! mDNS discovery → TCP → TLS 1.2 (mutual, self-signed, identified by [`Ski`]) →
//! WebSocket (subprotocol [`WEBSOCKET_SUBPROTOCOL`]) → SHIP message exchange.
//!
//! This crate performs no I/O. It provides
//!
//! - the SHIP messages and their wire format ([`ShipMessage::encode`] /
//!   [`ShipMessage::decode`] operate on WebSocket binary frame payloads), and
//! - the connection state machine ([`Connection`]): CMI, Hello, Protocol handshake,
//!   PIN verification, data exchange, access methods and termination, driven by the
//!   caller with received frames, timer events and the current time,
//! - the connection policy of a node ([`peers`]), and
//! - the SHIP Pairing Service ([`pairing`]): trust from a QR code scan, without
//!   exchanging SKIs by hand.
//!
//! Sockets, TLS and mDNS belong to a transport crate.
#![doc(html_logo_url = "https://raw.githubusercontent.com/fran1215/eebus-rs/main/assets/logo.svg")]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod connection;
pub mod discovery;
pub mod message;
pub mod model;
mod node_pin;
pub mod pairing;
pub mod peers;
mod ski;

pub use connection::{Connection, Role};
pub use message::{DecodeError, MessageType, ShipMessage};
pub use node_pin::{NodePin, ParseNodePinError};
pub use ski::{ParseSkiError, Ski};

/// Service name announced via DNS-SD/mDNS (SHIP TS 7.2): `_ship._tcp`.
pub const MDNS_SERVICE_TYPE: &str = "_ship._tcp";

/// Value that MUST be offered in the `Sec-WebSocket-Protocol` header (SHIP TS 10.2).
pub const WEBSOCKET_SUBPROTOCOL: &str = "ship";

/// `protocolId` of SPINE payloads in SHIP `data` messages (SHIP TS chapter 14).
pub const PROTOCOL_ID_SPINE: &str = "ee1.0";

/// The only SHIP version defined so far (SHIP TS 13.4.4.2.3).
pub const SHIP_VERSION: model::ProtocolVersion = model::ProtocolVersion { major: 1, minor: 0 };

/// The message format every SHIP node MUST support (SHIP TS 13.4.4.2.2).
pub const FORMAT_JSON_UTF8: &str = "JSON-UTF8";

/// Inserts a space between every 4 digits, the user representation of SKIs and PINs
/// (SHIP TS 12.2, 12.5).
fn group_by_four(digits: &str) -> String {
    let mut grouped = String::with_capacity(digits.len() + digits.len() / 4);
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && i % 4 == 0 {
            grouped.push(' ');
        }
        grouped.push(digit);
    }
    grouped
}
