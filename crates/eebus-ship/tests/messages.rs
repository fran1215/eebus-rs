//! Wire-format tests: each message is encoded to the exact bytes expected on the
//! WebSocket and decoded back.

use eebus_ship::model::*;
use eebus_ship::{
    DecodeError, FORMAT_JSON_UTF8, MessageType, PROTOCOL_ID_SPINE, SHIP_VERSION, ShipMessage,
};
use serde_json::json;

fn frame(message_type: u8, json: &str) -> Vec<u8> {
    let mut frame = vec![message_type];
    frame.extend_from_slice(json.as_bytes());
    frame
}

#[expect(clippy::unwrap_used, reason = "test helper: a failure fails the test")]
fn assert_wire(message: &ShipMessage, expected: &[u8]) {
    assert_eq!(
        String::from_utf8_lossy(&message.encode()),
        String::from_utf8_lossy(expected)
    );
    assert_eq!(&ShipMessage::decode(expected).unwrap(), message);
}

#[test]
fn cmi() {
    assert_wire(&ShipMessage::CMI, &[0x00, 0x00]);
    // CmiRemainder is reserved for future use and ignored.
    assert_eq!(
        ShipMessage::decode(&[0x00, 0x00, 0xff]).unwrap(),
        ShipMessage::CMI
    );
}

#[test]
fn connection_hello() {
    assert_wire(
        &ShipMessage::Control(ControlMessage::ConnectionHello(ConnectionHello {
            phase: ConnectionHelloPhase::Ready,
            waiting: Some(60_000),
            prolongation_request: None,
        })),
        &frame(
            1,
            r#"{"connectionHello":[{"phase":"ready"},{"waiting":60000}]}"#,
        ),
    );
    assert_wire(
        &ShipMessage::Control(ControlMessage::ConnectionHello(ConnectionHello {
            phase: ConnectionHelloPhase::Pending,
            waiting: None,
            prolongation_request: Some(true),
        })),
        &frame(
            1,
            r#"{"connectionHello":[{"phase":"pending"},{"prolongationRequest":true}]}"#,
        ),
    );
}

#[test]
fn protocol_handshake() {
    assert_wire(
        &ShipMessage::Control(ControlMessage::MessageProtocolHandshake(
            MessageProtocolHandshake {
                handshake_type: ProtocolHandshakeType::AnnounceMax,
                version: SHIP_VERSION,
                formats: MessageProtocolFormats {
                    format: vec![FORMAT_JSON_UTF8.to_owned()],
                },
            },
        )),
        &frame(
            1,
            r#"{"messageProtocolHandshake":[{"handshakeType":"announceMax"},{"version":[{"major":1},{"minor":0}]},{"formats":[{"format":["JSON-UTF8"]}]}]}"#,
        ),
    );
    assert_wire(
        &ShipMessage::Control(ControlMessage::MessageProtocolHandshakeError(
            MessageProtocolHandshakeError {
                error: HandshakeErrorCode::SelectionMismatch,
            },
        )),
        &frame(1, r#"{"messageProtocolHandshakeError":[{"error":3}]}"#),
    );
}

#[test]
fn pin_messages() {
    assert_wire(
        &ShipMessage::Control(ControlMessage::ConnectionPinState(ConnectionPinState {
            pin_state: PinState::None,
            input_permission: None,
        })),
        &frame(1, r#"{"connectionPinState":[{"pinState":"none"}]}"#),
    );
    assert_wire(
        &ShipMessage::Control(ControlMessage::ConnectionPinState(ConnectionPinState {
            pin_state: PinState::Required,
            input_permission: Some(PinInputPermission::Ok),
        })),
        &frame(
            1,
            r#"{"connectionPinState":[{"pinState":"required"},{"inputPermission":"ok"}]}"#,
        ),
    );
    assert_wire(
        &ShipMessage::Control(ControlMessage::ConnectionPinInput(ConnectionPinInput {
            pin: "12abc34d".to_owned(),
        })),
        &frame(1, r#"{"connectionPinInput":[{"pin":"12abc34d"}]}"#),
    );
    assert_wire(
        &ShipMessage::Control(ControlMessage::ConnectionPinError(ConnectionPinError {
            error: PinErrorCode::WrongPin,
        })),
        &frame(1, r#"{"connectionPinError":[{"error":1}]}"#),
    );
}

#[test]
fn access_methods() {
    assert_wire(
        &ShipMessage::Control(ControlMessage::AccessMethodsRequest(
            AccessMethodsRequest {},
        )),
        &frame(1, r#"{"accessMethodsRequest":[]}"#),
    );
    assert_wire(
        &ShipMessage::Control(ControlMessage::AccessMethods(AccessMethods {
            id: "Example-Heatpump-1234".to_owned(),
            dns_sd_mdns: Some(DnsSdMdns {}),
            dns: None,
        })),
        &frame(
            1,
            r#"{"accessMethods":[{"id":"Example-Heatpump-1234"},{"dnsSd_mDns":[]}]}"#,
        ),
    );
}

#[test]
fn data_payload_is_passed_through() {
    let payload = json!({"datagram": [
        {"header": [{"specificationVersion": "1.3.0"}, {"msgCounter": 1}]},
        {"payload": [{"cmd": [[{"nodeManagementDetailedDiscoveryData": []}]]}]}
    ]});
    assert_wire(
        &ShipMessage::Data(Data {
            header: DataHeader {
                protocol_id: PROTOCOL_ID_SPINE.to_owned(),
            },
            payload,
            extension: None,
        }),
        &frame(
            2,
            r#"{"data":[{"header":[{"protocolId":"ee1.0"}]},{"payload":{"datagram":[{"header":[{"specificationVersion":"1.3.0"},{"msgCounter":1}]},{"payload":[{"cmd":[[{"nodeManagementDetailedDiscoveryData":[]}]]}]}]}}]}"#,
        ),
    );
}

#[test]
fn connection_close() {
    assert_wire(
        &ShipMessage::End(ConnectionClose {
            phase: ConnectionClosePhase::Announce,
            max_time: Some(500),
            reason: Some(ConnectionCloseReason::RemovedConnection),
        }),
        &frame(
            3,
            r#"{"connectionClose":[{"phase":"announce"},{"maxTime":500},{"reason":"removedConnection"}]}"#,
        ),
    );
}

#[test]
fn decode_errors() {
    assert!(matches!(ShipMessage::decode(&[]), Err(DecodeError::Empty)));
    assert!(matches!(
        ShipMessage::decode(&[4, b'{', b'}']),
        Err(DecodeError::ReservedType(4))
    ));
    assert!(matches!(
        ShipMessage::decode(&[0]),
        Err(DecodeError::MissingCmiHead)
    ));
    assert!(matches!(
        ShipMessage::decode(&frame(1, r#"{"unknownRoot":[]}"#)),
        Err(DecodeError::Json {
            message_type: MessageType::Control,
            ..
        })
    ));
}
