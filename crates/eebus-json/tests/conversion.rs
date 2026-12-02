//! Conversion between plain JSON and EEBUS JSON, in both directions.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Items {
    item: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct ItemsDoc {
    items: Items,
}

/// SHIP TS v1.0.1, section 11.4.7: `xs:sequence` with an unbounded element.
#[test]
fn spec_example_sequence_with_list() {
    let doc = ItemsDoc {
        items: Items {
            item: vec![1, 2, 3],
        },
    };
    let expected = json!({"items": [{"item": [1, 2, 3]}]});

    assert_eq!(eebus_json::to_value(&doc).unwrap(), expected);
    assert_eq!(eebus_json::from_value::<ItemsDoc>(expected).unwrap(), doc);
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Measurement {
    measurement_id: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    value: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct MeasurementList {
    measurement_data: Vec<Measurement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct MeasurementDoc {
    measurement_list_data: MeasurementList,
}

/// A list of complex types is an array of arrays; members keep declaration order.
#[test]
fn list_of_complex_types_is_array_of_arrays() {
    let doc = MeasurementDoc {
        measurement_list_data: MeasurementList {
            measurement_data: vec![
                Measurement {
                    measurement_id: 1,
                    value: Some(230.5),
                },
                Measurement {
                    measurement_id: 2,
                    value: None,
                },
            ],
        },
    };
    let json = eebus_json::to_string(&doc).unwrap();
    assert_eq!(
        json,
        r#"{"measurementListData":[{"measurementData":[[{"measurementId":1},{"value":230.5}],[{"measurementId":2}]]}]}"#
    );
    assert_eq!(eebus_json::from_str::<MeasurementDoc>(&json).unwrap(), doc);
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Empty {}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EmptyDoc {
    access_methods_request: Empty,
}

/// Rule 4: empty elements get an empty JSON array as value.
#[test]
fn empty_element_is_empty_array() {
    let doc = EmptyDoc {
        access_methods_request: Empty {},
    };
    let expected = json!({"accessMethodsRequest": []});
    assert_eq!(eebus_json::to_value(&doc).unwrap(), expected);
    assert_eq!(eebus_json::from_value::<EmptyDoc>(expected).unwrap(), doc);
    // Lenient: a plain empty object is accepted as well.
    assert_eq!(
        eebus_json::from_value::<EmptyDoc>(json!({"accessMethodsRequest": {}})).unwrap(),
        doc
    );
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Phase {
    Pending,
    Ready,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Root {
    ConnectionHello(Hello),
    AccessMethodsRequest(Empty),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Hello {
    phase: Phase,
}

/// The root tag of a document selects the enum variant.
#[test]
fn root_tag_selects_enum_variant() {
    let hello = Root::ConnectionHello(Hello {
        phase: Phase::Ready,
    });
    let json = eebus_json::to_value(&hello).unwrap();
    assert_eq!(json, json!({"connectionHello": [{"phase": "ready"}]}));
    assert_eq!(eebus_json::from_value::<Root>(json).unwrap(), hello);

    let request = eebus_json::from_value::<Root>(json!({"accessMethodsRequest": []})).unwrap();
    assert_eq!(request, Root::AccessMethodsRequest(Empty {}));
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Choice {
    value: Root,
}

/// A choice nested inside a sequence arrives as an array holding one object.
#[test]
fn nested_choice() {
    let choice = Choice {
        value: Root::ConnectionHello(Hello {
            phase: Phase::Pending,
        }),
    };
    let json = eebus_json::to_element_value(&choice).unwrap();
    assert_eq!(
        json,
        json!([{"value": [{"connectionHello": [{"phase": "pending"}]}]}])
    );
    assert_eq!(eebus_json::from_value::<Choice>(json).unwrap(), choice);
}

/// Default structure extensibility: unknown (newer) elements are ignored.
#[test]
fn unknown_elements_are_ignored() {
    let json = json!({"connectionHello": [{"phase": "ready"}, {"futureElement": [{"x": 1}]}]});
    assert_eq!(
        eebus_json::from_value::<Root>(json).unwrap(),
        Root::ConnectionHello(Hello {
            phase: Phase::Ready
        })
    );
}

/// Plain JSON objects are accepted, which helps with lenient peers and test fixtures.
#[test]
fn plain_objects_are_accepted() {
    let json = json!({"measurementListData": {"measurementData": [{"measurementId": 7}]}});
    let doc: MeasurementDoc = eebus_json::from_value(json).unwrap();
    assert_eq!(
        doc.measurement_list_data.measurement_data[0].measurement_id,
        7
    );
}

#[test]
fn duplicate_elements_are_rejected() {
    let json = json!({"items": [{"item": [1]}, {"item": [2]}]});
    let err = eebus_json::from_value::<ItemsDoc>(json).unwrap_err();
    assert!(
        err.to_string().contains("duplicate element `item`"),
        "{err}"
    );
}

#[test]
fn missing_mandatory_element_is_rejected() {
    let json = json!({"measurementListData": [{"measurementData": [[{"value": 1.0}]]}]});
    let err = eebus_json::from_value::<MeasurementDoc>(json).unwrap_err();
    assert!(err.to_string().contains("measurementId"), "{err}");
}

#[derive(Debug, Deserialize)]
struct Opaque {
    header: Items,
    payload: Value,
}

/// A `serde_json::Value` field keeps the raw EEBUS JSON (used for SHIP `data.payload`).
#[test]
fn value_fields_receive_raw_json() {
    let payload = json!({"datagram": [{"header": [{"specificationVersion": "1.3.0"}]}]});
    let json = json!([{"header": [{"item": [1]}]}, {"payload": payload.clone()}]);
    let opaque: Opaque = eebus_json::from_value(json).unwrap();
    assert_eq!(opaque.header.item, vec![1]);
    assert_eq!(opaque.payload, payload);
}
