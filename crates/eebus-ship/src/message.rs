//! SHIP message framing (SHIP TS 13.4.2): `Message = MessageType MessageValue`.
//!
//! One SHIP message is the payload of one WebSocket binary frame: a type octet
//! followed by the value, which is JSON-UTF8 for every message defined so far.

use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::model::{ConnectionClose, ControlMessage, Data};

/// `CmiHead` value that leads to "Connection data preparation" (SHIP TS 13.4.3).
pub const CMI_HEAD_CONNECTION_DATA_PREPARATION: u8 = 0;

/// The leading octet of a SHIP message (Table 13).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum MessageType {
    Init = 0,
    Control = 1,
    Data = 2,
    End = 3,
}

impl TryFrom<u8> for MessageType {
    type Error = DecodeError;

    fn try_from(octet: u8) -> Result<Self, DecodeError> {
        match octet {
            0 => Ok(Self::Init),
            1 => Ok(Self::Control),
            2 => Ok(Self::Data),
            3 => Ok(Self::End),
            other => Err(DecodeError::ReservedType(other)),
        }
    }
}

impl fmt::Display for MessageType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Init => "init",
            Self::Control => "control",
            Self::Data => "data",
            Self::End => "end",
        })
    }
}

/// A decoded SHIP message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShipMessage {
    /// Connection Mode Initialisation (SHIP TS 13.4.3). Only `CmiHead` is analysed;
    /// `CmiRemainder` is reserved for future use and dropped.
    Init { cmi_head: u8 },
    /// SME control message (hello, handshake, PIN, access methods).
    Control(ControlMessage),
    /// Application data, e.g. SPINE (SHIP TS 13.4.5).
    Data(Data),
    /// Connection termination (SHIP TS 13.4.7).
    End(ConnectionClose),
}

/// Error decoding a received SHIP message.
#[derive(Debug, thiserror::Error)]
pub enum DecodeError {
    #[error("empty SHIP message")]
    Empty,
    /// The receiver SHALL silently discard the message or close the channel.
    #[error("SHIP message type {0} is reserved for future use")]
    ReservedType(u8),
    #[error("SHIP init message without CmiHead")]
    MissingCmiHead,
    #[error("invalid SHIP {message_type} message: {source}")]
    Json {
        message_type: MessageType,
        #[source]
        source: serde_json::Error,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EndDocument {
    connection_close: ConnectionClose,
}

#[derive(Deserialize)]
struct DataDocument {
    data: Data,
}

impl ShipMessage {
    /// The CMI message both sides send first: `[0x00, 0x00]`.
    pub const CMI: Self = Self::Init {
        cmi_head: CMI_HEAD_CONNECTION_DATA_PREPARATION,
    };

    pub fn message_type(&self) -> MessageType {
        match self {
            Self::Init { .. } => MessageType::Init,
            Self::Control(_) => MessageType::Control,
            Self::Data(_) => MessageType::Data,
            Self::End(_) => MessageType::End,
        }
    }

    /// Encodes the message as a WebSocket binary frame payload (JSON-UTF8 format).
    pub fn encode(&self) -> Vec<u8> {
        let value = match self {
            Self::Init { cmi_head } => return vec![MessageType::Init as u8, *cmi_head],
            Self::Control(control) => eebus_json::to_value(control),
            Self::Data(data) => data_document(data),
            Self::End(close) => eebus_json::to_value(&EndDocument {
                connection_close: *close,
            }),
        }
        // SHIP types have string keys and derived impls only, so conversion cannot fail.
        .expect("SHIP message is always representable as JSON");

        let mut frame = vec![self.message_type() as u8];
        serde_json::to_writer(&mut frame, &value).expect("writing JSON to a Vec cannot fail");
        frame
    }

    /// Decodes a WebSocket binary frame payload.
    pub fn decode(frame: &[u8]) -> Result<Self, DecodeError> {
        let (&type_octet, value) = frame.split_first().ok_or(DecodeError::Empty)?;
        let message_type = MessageType::try_from(type_octet)?;
        let json_error = |source| DecodeError::Json {
            message_type,
            source,
        };

        Ok(match message_type {
            MessageType::Init => Self::Init {
                cmi_head: *value.first().ok_or(DecodeError::MissingCmiHead)?,
            },
            MessageType::Control => {
                Self::Control(eebus_json::from_slice(value).map_err(json_error)?)
            }
            MessageType::Data => Self::Data(
                eebus_json::from_slice::<DataDocument>(value)
                    .map_err(json_error)?
                    .data,
            ),
            MessageType::End => Self::End(
                eebus_json::from_slice::<EndDocument>(value)
                    .map_err(json_error)?
                    .connection_close,
            ),
        })
    }
}

/// Builds the `data` document by hand so that `payload` is sent exactly as given
/// rather than being rewritten into the EEBUS array form.
fn data_document(data: &Data) -> eebus_json::Result<Value> {
    let mut items = vec![
        json!({ "header": eebus_json::to_element_value(&data.header)? }),
        json!({ "payload": data.payload }),
    ];
    if let Some(extension) = &data.extension {
        items.push(json!({ "extension": eebus_json::to_element_value(extension)? }));
    }
    let mut document = Map::with_capacity(1);
    document.insert("data".to_owned(), Value::Array(items));
    Ok(Value::Object(document))
}
