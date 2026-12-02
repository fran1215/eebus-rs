//! SHIP message structures from `SHIP_TS_TransferProtocol.xsd` (SHIP TS 13.4).
//!
//! Field names follow the XSD element names; see the table referenced on each type.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Content of a `control` message (MessageType 1), selected by its root tag.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ControlMessage {
    /// Connection state "Hello" (Table 14).
    ConnectionHello(ConnectionHello),
    /// Connection state "Protocol handshake" (Table 15).
    MessageProtocolHandshake(MessageProtocolHandshake),
    /// Protocol handshake failure (Table 16).
    MessageProtocolHandshakeError(MessageProtocolHandshakeError),
    /// PIN requirement of the sender (Table 18).
    ConnectionPinState(ConnectionPinState),
    /// PIN of the receiver (Table 19).
    ConnectionPinInput(ConnectionPinInput),
    /// PIN verification failure (Table 20).
    ConnectionPinError(ConnectionPinError),
    /// Request for the receiver's access methods (Table 23).
    AccessMethodsRequest(AccessMethodsRequest),
    /// The sender's access methods (Table 24).
    AccessMethods(AccessMethods),
}

// --- Hello (13.4.4.1) ---------------------------------------------------------------

/// SME "hello" message (Table 14).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionHello {
    pub phase: ConnectionHelloPhase,
    /// Remaining time in milliseconds granted by the sender.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waiting: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prolongation_request: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ConnectionHelloPhase {
    Pending,
    Ready,
    Aborted,
}

// --- Protocol handshake (13.4.4.2) -------------------------------------------------

/// SME "protocol handshake" message (Table 15).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageProtocolHandshake {
    pub handshake_type: ProtocolHandshakeType,
    pub version: ProtocolVersion,
    pub formats: MessageProtocolFormats,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ProtocolHandshakeType {
    AnnounceMax,
    Select,
}

/// SHIP specification version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ProtocolVersion {
    pub major: u8,
    pub minor: u8,
}

/// List of message formats, e.g. [`FORMAT_JSON_UTF8`](crate::FORMAT_JSON_UTF8).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageProtocolFormats {
    pub format: Vec<String>,
}

/// SME "protocol handshake error" message (Table 16).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageProtocolHandshakeError {
    pub error: HandshakeErrorCode,
}

/// Values of `messageProtocolHandshakeError.error` (Table 17).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(from = "u8", into = "u8")]
pub enum HandshakeErrorCode {
    Timeout,
    UnexpectedMessage,
    SelectionMismatch,
    /// Reserved for future use (0, 4-255).
    Reserved(u8),
}

impl From<u8> for HandshakeErrorCode {
    fn from(code: u8) -> Self {
        match code {
            1 => Self::Timeout,
            2 => Self::UnexpectedMessage,
            3 => Self::SelectionMismatch,
            other => Self::Reserved(other),
        }
    }
}

impl From<HandshakeErrorCode> for u8 {
    fn from(code: HandshakeErrorCode) -> Self {
        match code {
            HandshakeErrorCode::Timeout => 1,
            HandshakeErrorCode::UnexpectedMessage => 2,
            HandshakeErrorCode::SelectionMismatch => 3,
            HandshakeErrorCode::Reserved(other) => other,
        }
    }
}

// --- PIN verification (13.4.4.3) --------------------------------------------------

/// SME "PIN state" message (Table 18).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionPinState {
    pub pin_state: PinState,
    /// MUST be present if `pin_state` is `Required` or `Optional`, absent otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_permission: Option<PinInputPermission>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PinState {
    Required,
    Optional,
    PinOk,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PinInputPermission {
    Busy,
    Ok,
}

/// SME "PIN input" message (Table 19).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectionPinInput {
    /// 8-16 hexadecimal characters without separators; compared case-insensitively.
    pub pin: String,
}

/// SME "PIN error" message (Table 20).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectionPinError {
    pub error: PinErrorCode,
}

/// Values of `connectionPinError.error` (Table 21).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(from = "u8", into = "u8")]
pub enum PinErrorCode {
    WrongPin,
    /// Reserved for future use (0, 2-255).
    Reserved(u8),
}

impl From<u8> for PinErrorCode {
    fn from(code: u8) -> Self {
        match code {
            1 => Self::WrongPin,
            other => Self::Reserved(other),
        }
    }
}

impl From<PinErrorCode> for u8 {
    fn from(code: PinErrorCode) -> Self {
        match code {
            PinErrorCode::WrongPin => 1,
            PinErrorCode::Reserved(other) => other,
        }
    }
}

// --- Access methods (13.4.6) ------------------------------------------------------

/// SME "access methods request" message (Table 23). Currently has no content.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccessMethodsRequest {}

/// SME "access methods" message (Table 24).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccessMethods {
    /// The sender's SHIP ID, or an empty string if it has none.
    pub id: String,
    /// Present if the sender announces its service via mDNS (chapter 7).
    #[serde(rename = "dnsSd_mDns", skip_serializing_if = "Option::is_none")]
    pub dns_sd_mdns: Option<DnsSdMdns>,
    /// Present if the sender provides its service via unicast DNS.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dns: Option<AccessMethodsDns>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DnsSdMdns {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccessMethodsDns {
    /// A `wss://` URI.
    pub uri: String,
}

// --- Data (13.4.5) ----------------------------------------------------------------

/// SHIP "data" message (Table 22), MessageType 2.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Data {
    pub header: DataHeader,
    /// Protocol-specific content, kept as received. For [`PROTOCOL_ID_SPINE`] this is
    /// the SPINE document, e.g. `{"datagram":[...]}`.
    ///
    /// [`PROTOCOL_ID_SPINE`]: crate::PROTOCOL_ID_SPINE
    pub payload: Value,
    #[serde(default)]
    pub extension: Option<DataExtension>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DataHeader {
    pub protocol_id: String,
}

/// Manufacturer-specific extension of a "data" message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DataExtension {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extension_id: Option<String>,
    /// `xs:hexBinary` content.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub binary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub string: Option<String>,
}

// --- Close (13.4.7) ---------------------------------------------------------------

/// SME "close" message (Table 25), MessageType 3.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionClose {
    pub phase: ConnectionClosePhase,
    /// Remaining time in milliseconds granted by the sender.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_time: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<ConnectionCloseReason>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ConnectionClosePhase {
    Announce,
    Confirm,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ConnectionCloseReason {
    Unspecific,
    RemovedConnection,
}
