//! EEBUS SPINE data model.
//!
//! The types in this crate are generated from the official SPINE XSDs by
//! `tools/spine-codegen` (regenerate with
//! `cargo run -p spine-codegen -- doc/XSDs crates/eebus-spine-model/src/generated`).
//! Names follow the XSD, so `MeasurementListDataType` here is
//! `MeasurementListDataType` in the specification.
//!
//! - Elements with `minOccurs="0"` are `Option`s, repeated elements are `Vec`s.
//! - Enumerations that SPINE allows to extend (`EnumExtendType`) have an
//!   `Extension(String)` variant, so unknown values from newer devices still parse.
//! - The function data of a command (`xs:choice`) is [`DataChoiceGroup`], available as
//!   [`CmdType::data`].
//! - Date and time types (`xs:dateTime`, `xs:duration`, ...) are kept as `String`.
//! - Facets such as patterns and length limits are not enforced.
//!
//! The types implement serde. On the wire they must be encoded with `eebus-json`,
//! which produces the EEBUS JSON form used inside SHIP.
#![doc(html_logo_url = "https://raw.githubusercontent.com/fran1215/eebus-rs/main/assets/logo.svg")]
#![forbid(unsafe_code)]

mod generated;

pub use generated::*;

use serde::{Deserialize, Serialize};

/// A SPINE datagram document, `{"datagram": [...]}`.
///
/// This is the `payload` of a SHIP `data` message whose `protocolId` is `ee1.0`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Datagram {
    /// The root element `datagram`.
    pub datagram: DatagramType,
}
