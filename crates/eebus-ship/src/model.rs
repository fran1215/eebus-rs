//! SHIP message structures from `SHIP_TS_TransferProtocol.xsd` (SHIP TS 13.4).
//!
//! Field names follow the XSD element names; see the table referenced on each type.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Content of a `control` message (`MessageType` 1), selected by its root tag.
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
    /// The sender's Hello sub-state.
    pub phase: ConnectionHelloPhase,
    /// Remaining time in milliseconds granted by the sender.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waiting: Option<u32>,
    /// `true` if the sender asks the receiver to extend its Wait-For-Ready timer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prolongation_request: Option<bool>,
}

/// Values of `connectionHello.phase`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ConnectionHelloPhase {
    /// The sender does not trust the receiver yet.
    Pending,
    /// The sender trusts the receiver.
    Ready,
    /// The sender aborts the connection.
    Aborted,
}

// --- Protocol handshake (13.4.4.2) -------------------------------------------------

/// SME "protocol handshake" message (Table 15).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageProtocolHandshake {
    /// Proposal of the client or selection of the server.
    pub handshake_type: ProtocolHandshakeType,
    /// Highest supported version (proposal) or the selected version.
    pub version: ProtocolVersion,
    /// Supported formats (proposal) or the one selected format.
    pub formats: MessageProtocolFormats,
}

/// Values of `messageProtocolHandshake.handshakeType`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ProtocolHandshakeType {
    /// The client announces its highest version and its formats.
    AnnounceMax,
    /// The server selects (and the client confirms) a version and a format.
    Select,
}

/// SHIP specification version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ProtocolVersion {
    /// Major version.
    pub major: u8,
    /// Minor version.
    pub minor: u8,
}

/// List of message formats, e.g. [`FORMAT_JSON_UTF8`](crate::FORMAT_JSON_UTF8).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageProtocolFormats {
    /// Format names, e.g. `JSON-UTF8`.
    pub format: Vec<String>,
}

/// SME "protocol handshake error" message (Table 16).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageProtocolHandshakeError {
    /// Why the handshake failed.
    pub error: HandshakeErrorCode,
}

/// Values of `messageProtocolHandshakeError.error` (Table 17).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(from = "u8", into = "u8")]
pub enum HandshakeErrorCode {
    /// 1: no answer in time.
    Timeout,
    /// 2: a message that does not fit the handshake.
    UnexpectedMessage,
    /// 3: no common version or format, or a selection that was not offered.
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
    /// The sender's PIN requirement towards the receiver.
    pub pin_state: PinState,
    /// MUST be present if `pin_state` is `Required` or `Optional`, absent otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_permission: Option<PinInputPermission>,
}

/// Values of `connectionPinState.pinState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PinState {
    /// No data exchange until the receiver sent the sender's valid PIN.
    Required,
    /// Restricted data exchange until the receiver sent the sender's valid PIN.
    Optional,
    /// The receiver already sent the valid PIN; unrestricted data exchange.
    PinOk,
    /// The sender has no PIN; unrestricted data exchange.
    None,
}

/// Values of `connectionPinState.inputPermission`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PinInputPermission {
    /// PINs are currently not accepted (a penalty is running).
    Busy,
    /// PINs are accepted.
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
    /// Why the PIN was rejected.
    pub error: PinErrorCode,
}

/// Values of `connectionPinError.error` (Table 21).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(from = "u8", into = "u8")]
pub enum PinErrorCode {
    /// 1: the PIN is wrong.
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

/// Access via DNS-SD/mDNS (no content).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DnsSdMdns {}

/// Access via unicast DNS.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccessMethodsDns {
    /// A `wss://` URI.
    pub uri: String,
}

// --- Data (13.4.5) ----------------------------------------------------------------

/// SHIP "data" message (Table 22), `MessageType` 2.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Data {
    /// Identifies the protocol of the payload.
    pub header: DataHeader,
    /// Protocol-specific content, kept as received. For [`PROTOCOL_ID_SPINE`] this is
    /// the SPINE document, e.g. `{"datagram":[...]}`.
    ///
    /// [`PROTOCOL_ID_SPINE`]: crate::PROTOCOL_ID_SPINE
    pub payload: Value,
    /// Manufacturer-specific extension.
    #[serde(default)]
    pub extension: Option<DataExtension>,
}

/// Header of a "data" message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DataHeader {
    /// Protocol of the payload, e.g. [`PROTOCOL_ID_SPINE`](crate::PROTOCOL_ID_SPINE).
    pub protocol_id: String,
}

/// Manufacturer-specific extension of a "data" message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DataExtension {
    /// Identifies the kind of extension.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extension_id: Option<String>,
    /// `xs:hexBinary` content.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub binary: Option<String>,
    /// Text content.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub string: Option<String>,
}

// --- Close (13.4.7) ---------------------------------------------------------------

/// SME "close" message (Table 25), `MessageType` 3.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionClose {
    /// Announcement or confirmation.
    pub phase: ConnectionClosePhase,
    /// Remaining time in milliseconds granted by the sender.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_time: Option<u32>,
    /// Why the connection is closed (announcement only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<ConnectionCloseReason>,
}

/// Values of `connectionClose.phase`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ConnectionClosePhase {
    /// The sender wants to close the connection.
    Announce,
    /// The sender agrees to the announced closing.
    Confirm,
}

/// Values of `connectionClose.reason`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ConnectionCloseReason {
    /// No particular reason; the peer may reconnect.
    Unspecific,
    /// The user removed the pairing; the peer should not reconnect.
    RemovedConnection,
}
