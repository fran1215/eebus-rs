//! EEBUS JSON representation (SHIP TS v1.0.1, chapter 11).
//!
//! SHIP and SPINE structures are defined in XSD. When they are sent as JSON, every
//! complex type (`xs:sequence` / `xs:choice`) becomes a JSON **array of single-key
//! objects** instead of a plain object, and empty elements become `[]`:
//!
//! ```text
//! plain JSON:  {"connectionHello":{"phase":"ready","waiting":60000}}
//! EEBUS JSON:  {"connectionHello":[{"phase":"ready"},{"waiting":60000}]}
//! ```
//!
//! This crate lets protocol types be written as ordinary serde structs and converts at
//! the edges:
//!
//! - **Serialization** runs the regular `serde_json` serializer and rewrites the result
//!   ([`to_value`] for whole documents, [`to_element_value`] for a single element).
//! - **Deserialization** uses a type-directed [`Deserializer`]: a struct accepts the
//!   EEBUS array form, a plain object, or `[]`; a list accepts a JSON array. Unknown
//!   elements are ignored, which implements the SHIP "default structure extensibility".
//!
//! # Writing compatible types
//!
//! - Mark every optional element `#[serde(skip_serializing_if = "Option::is_none")]`,
//!   otherwise it is sent as `null` (which means `xsi:nil` in EEBUS JSON).
//! - Model empty complex types as braced structs (`struct Foo {}`), not unit structs,
//!   so they serialize as `[]`.
//! - When deserializing, a [`serde_json::Value`] field receives the raw EEBUS JSON.
//!   When serializing, [`to_value`] rewrites it like any other element, so opaque
//!   content (such as SHIP `data.payload`) must be inserted into the document by hand.
//! - `#[serde(flatten)]` is not supported for complex-typed members.
//!
//! # Example
//!
//! ```
//! use serde::{Deserialize, Serialize};
//!
//! #[derive(Debug, PartialEq, Serialize, Deserialize)]
//! #[serde(rename_all = "camelCase")]
//! struct Hello {
//!     phase: String,
//!     #[serde(skip_serializing_if = "Option::is_none")]
//!     waiting: Option<u32>,
//! }
//!
//! #[derive(Debug, PartialEq, Serialize, Deserialize)]
//! #[serde(rename_all = "camelCase")]
//! struct Doc {
//!     connection_hello: Hello,
//! }
//!
//! let doc = Doc { connection_hello: Hello { phase: "ready".into(), waiting: Some(60_000) } };
//! let json = eebus_json::to_string(&doc).unwrap();
//! assert_eq!(json, r#"{"connectionHello":[{"phase":"ready"},{"waiting":60000}]}"#);
//! assert_eq!(eebus_json::from_str::<Doc>(&json).unwrap(), doc);
//! ```
#![doc(html_logo_url = "https://raw.githubusercontent.com/fran1215/eebus-rs/main/assets/logo.svg")]
#![forbid(unsafe_code)]

extern crate alloc;

mod de;

pub use de::Deserializer;
pub use serde_json::Error;

use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Map, Value};

/// Result type of this crate.
pub type Result<T> = core::result::Result<T, Error>;

/// Serializes a *document* to an EEBUS JSON value.
///
/// A document is a value whose top-level object keys are root tags, such as
/// `{"connectionHello": ...}` or `{"datagram": ...}`. The top-level object is kept as
/// an object; everything below it is converted with [`element_to_eebus`].
///
/// # Errors
///
/// Fails if `T`'s [`Serialize`] implementation fails or produces a map with
/// non-string keys.
pub fn to_value<T: Serialize + ?Sized>(document: &T) -> Result<Value> {
    serde_json::to_value(document).map(document_to_eebus)
}

/// Serializes a single *element* (the content below a root tag) to EEBUS JSON.
///
/// # Errors
///
/// As [`to_value`].
pub fn to_element_value<T: Serialize + ?Sized>(element: &T) -> Result<Value> {
    serde_json::to_value(element).map(element_to_eebus)
}

/// Serializes a document to EEBUS JSON bytes (JSON-UTF8).
///
/// # Errors
///
/// As [`to_value`].
pub fn to_vec<T: Serialize + ?Sized>(document: &T) -> Result<Vec<u8>> {
    serde_json::to_vec(&to_value(document)?)
}

/// Serializes a document to an EEBUS JSON string.
///
/// # Errors
///
/// As [`to_value`].
pub fn to_string<T: Serialize + ?Sized>(document: &T) -> Result<String> {
    serde_json::to_string(&to_value(document)?)
}

/// Deserializes a type from an EEBUS JSON value.
///
/// # Errors
///
/// Fails if the value does not match `T` (see [`Deserializer`] for what is accepted).
pub fn from_value<T: DeserializeOwned>(value: Value) -> Result<T> {
    T::deserialize(Deserializer::new(value))
}

/// Deserializes a type from EEBUS JSON bytes (JSON-UTF8).
///
/// # Errors
///
/// Fails if `bytes` is not valid JSON or does not match `T`.
pub fn from_slice<T: DeserializeOwned>(bytes: &[u8]) -> Result<T> {
    from_value(serde_json::from_slice(bytes)?)
}

/// Deserializes a type from an EEBUS JSON string.
///
/// # Errors
///
/// Fails if `json` is not valid JSON or does not match `T`.
pub fn from_str<T: DeserializeOwned>(json: &str) -> Result<T> {
    from_value(serde_json::from_str(json)?)
}

/// Converts a plain-JSON document to EEBUS JSON, keeping the top-level object (the
/// root tags) as an object.
#[must_use]
pub fn document_to_eebus(document: Value) -> Value {
    match document {
        Value::Object(roots) => Value::Object(
            roots
                .into_iter()
                .map(|(tag, element)| (tag, element_to_eebus(element)))
                .collect(),
        ),
        other @ (Value::Null
        | Value::Bool(_)
        | Value::Number(_)
        | Value::String(_)
        | Value::Array(_)) => element_to_eebus(other),
    }
}

/// Converts a plain-JSON element to EEBUS JSON: every object becomes an array of
/// single-key objects (in member order), recursively.
#[must_use]
pub fn element_to_eebus(element: Value) -> Value {
    match element {
        Value::Object(members) => Value::Array(
            members
                .into_iter()
                .map(|(name, value)| {
                    let mut member = Map::with_capacity(1);
                    member.insert(name, element_to_eebus(value));
                    Value::Object(member)
                })
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.into_iter().map(element_to_eebus).collect()),
        scalar @ (Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_)) => scalar,
    }
}
