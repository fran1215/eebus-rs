//! SPINE datagrams in EEBUS JSON, as carried in SHIP `data.payload`, must parse into
//! the generated model and encode back to the same bytes.

use eebus_spine_model::*;

#[expect(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test helper: a failure fails the calling test"
)]
fn roundtrip(json: &str) -> Datagram {
    let datagram: Datagram = eebus_json::from_str(json).expect("datagram parses");
    assert_eq!(eebus_json::to_string(&datagram).unwrap(), json);
    datagram
}

fn address(device: &str, entity: &[u32], feature: u32) -> FeatureAddressType {
    FeatureAddressType {
        device: Some(device.to_owned()),
        entity: entity.to_vec(),
        feature: Some(feature),
    }
}

#[test]
fn detailed_discovery_read() {
    let json = concat!(
        r#"{"datagram":[{"header":[{"specificationVersion":"1.3.0"},"#,
        r#"{"addressSource":[{"device":"d:_n:EEBUS_RS_HEMS"},{"entity":[0]},{"feature":0}]},"#,
        r#"{"addressDestination":[{"device":"d:_i:47859_Wallbox"},{"entity":[0]},{"feature":0}]},"#,
        r#"{"msgCounter":1},{"cmdClassifier":"read"}]},"#,
        r#"{"payload":[{"cmd":[[{"nodeManagementDetailedDiscoveryData":[]}]]}]}]}"#,
    );
    let datagram = roundtrip(json);

    let expected = Datagram {
        datagram: DatagramType {
            header: HeaderType {
                specification_version: Some(SPECIFICATION_VERSION.to_owned()),
                address_source: Some(address("d:_n:EEBUS_RS_HEMS", &[0], 0)),
                address_destination: Some(address("d:_i:47859_Wallbox", &[0], 0)),
                msg_counter: Some(1),
                cmd_classifier: Some(CmdClassifierType::Read),
                ..Default::default()
            },
            payload: PayloadType {
                cmd: vec![CmdType {
                    data: Some(DataChoiceGroup::NodeManagementDetailedDiscoveryData(
                        NodeManagementDetailedDiscoveryDataType::default(),
                    )),
                    ..Default::default()
                }],
            },
        },
    };
    assert_eq!(datagram, expected);
}

#[test]
fn detailed_discovery_reply() {
    let json = concat!(
        r#"{"datagram":[{"header":[{"specificationVersion":"1.3.0"},"#,
        r#"{"addressSource":[{"device":"d:_i:47859_Wallbox"},{"entity":[0]},{"feature":0}]},"#,
        r#"{"addressDestination":[{"device":"d:_n:EEBUS_RS_HEMS"},{"entity":[0]},{"feature":0}]},"#,
        r#"{"msgCounter":5},{"msgCounterReference":1},{"cmdClassifier":"reply"}]},"#,
        r#"{"payload":[{"cmd":[[{"nodeManagementDetailedDiscoveryData":["#,
        r#"{"specificationVersionList":[{"specificationVersion":["1.3.0"]}]},"#,
        r#"{"deviceInformation":[{"description":[{"deviceAddress":[{"device":"d:_i:47859_Wallbox"}]},"#,
        r#"{"deviceType":"ChargingStation"},{"networkFeatureSet":"simple"}]}]},"#,
        r#"{"entityInformation":[[{"description":[{"entityAddress":[{"entity":[1]}]},{"entityType":"EVSE"}]}]]},"#,
        r#"{"featureInformation":[[{"description":[{"featureAddress":[{"entity":[1]},{"feature":1}]},"#,
        r#"{"featureType":"Measurement"},{"role":"server"},"#,
        r#"{"supportedFunction":[[{"function":"measurementListData"},{"possibleOperations":[{"read":[]}]}]]}]}]]}"#,
        r#"]}]]}]}]}"#,
    );
    let datagram = roundtrip(json);

    let cmd = &datagram.datagram.payload.cmd[0];
    let Some(DataChoiceGroup::NodeManagementDetailedDiscoveryData(discovery)) = &cmd.data else {
        panic!("unexpected data {:?}", cmd.data);
    };
    let device = discovery
        .device_information
        .as_ref()
        .unwrap()
        .description
        .as_ref()
        .unwrap();
    assert_eq!(device.device_type, Some(DeviceTypeType::ChargingStation));
    assert_eq!(
        device.network_feature_set,
        Some(NetworkManagementFeatureSetType::Simple)
    );

    let feature = discovery.feature_information[0]
        .description
        .as_ref()
        .unwrap();
    assert_eq!(feature.feature_type, Some(FeatureTypeType::Measurement));
    assert_eq!(feature.role, Some(RoleType::Server));
    assert_eq!(
        feature.supported_function[0].function,
        Some(FunctionType::MeasurementListData)
    );
}

#[test]
fn measurement_notify_with_unknown_extension_value() {
    let json = concat!(
        r#"{"datagram":[{"header":[{"specificationVersion":"1.3.0"},"#,
        r#"{"addressSource":[{"device":"d:_i:47859_Wallbox"},{"entity":[1]},{"feature":1}]},"#,
        r#"{"addressDestination":[{"device":"d:_n:EEBUS_RS_HEMS"},{"entity":[1]},{"feature":2}]},"#,
        r#"{"msgCounter":9},{"cmdClassifier":"notify"}]},"#,
        r#"{"payload":[{"cmd":[[{"function":"measurementListData"},{"filter":[[{"cmdControl":[{"partial":[]}]}]]},"#,
        r#"{"measurementListData":[{"measurementData":["#,
        r#"[{"measurementId":0},{"valueType":"value"},{"value":[{"number":2305},{"scale":-1}]},{"valueSource":"measuredValue"}],"#,
        r#"[{"measurementId":1},{"valueType":"_i:47859_peakValue"},{"value":[{"number":16}]}]"#,
        r#"]}]}]]}]}]}"#,
    );
    let datagram = roundtrip(json);

    let cmd = &datagram.datagram.payload.cmd[0];
    assert_eq!(cmd.function, Some(FunctionType::MeasurementListData));
    assert!(
        cmd.filter[0]
            .cmd_control
            .as_ref()
            .unwrap()
            .partial
            .is_some()
    );
    let Some(DataChoiceGroup::MeasurementListData(list)) = &cmd.data else {
        panic!("unexpected data {:?}", cmd.data);
    };
    let [voltage, peak] = list.measurement_data.as_slice() else {
        panic!("expected two measurements");
    };
    assert_eq!(voltage.value_type, Some(MeasurementValueTypeType::Value));
    assert_eq!(
        voltage.value,
        Some(ScaledNumberType {
            number: Some(2305),
            scale: Some(-1)
        })
    );
    // A manufacturer-specific enumeration value (EnumExtendType) is preserved.
    assert_eq!(
        peak.value_type,
        Some(MeasurementValueTypeType::Extension(
            "_i:47859_peakValue".to_owned()
        ))
    );
}

/// Elements from newer SPINE versions are skipped, also next to a choice.
#[test]
fn unknown_elements_are_ignored() {
    let json = concat!(
        r#"{"datagram":[{"header":[{"cmdClassifier":"read"},{"futureHeaderElement":7}]},"#,
        r#"{"payload":[{"cmd":[[{"futureFunctionData":[]},{"deviceClassificationManufacturerData":[]}]]}]}]}"#,
    );
    let datagram: Datagram = eebus_json::from_str(json).unwrap();
    assert_eq!(
        datagram.datagram.payload.cmd[0].data,
        Some(DataChoiceGroup::DeviceClassificationManufacturerData(
            DeviceClassificationManufacturerDataType::default()
        ))
    );
}
