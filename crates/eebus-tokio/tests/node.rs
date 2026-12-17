//! Two EEBUS nodes on localhost: SHIP connection, SPINE discovery, read and notify.
#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test helpers panic to fail the test"
)]

use core::net::{IpAddr, Ipv4Addr};
use core::time::Duration;

use eebus_ship::peers::Endpoint;
use eebus_ship_tokio::{Identity, NodeConfig};
use eebus_spine::model::{
    DataChoiceGroup, DeviceTypeType, EntityTypeType, FeatureTypeType, FunctionType,
    MeasurementDataType, MeasurementListDataType, RoleType, ScaledNumberType,
};
use eebus_spine::{
    Event, FeatureAddress, LocalDevice, LocalEntity, LocalFeature, Operations, RemoteId,
};
use eebus_tokio::{EebusConfig, EebusEvent, EebusNode};
use tokio::time::timeout;

const WAIT: Duration = Duration::from_secs(10);

async fn node(address: &str, device_type: DeviceTypeType, feature: LocalFeature) -> EebusNode {
    let identity = Identity::generate("test").unwrap();
    let mut device = LocalDevice::new(address, Some(device_type));
    device
        .add_entity(
            vec![1],
            LocalEntity::new(EntityTypeType::Cem).with_feature(1, feature),
        )
        .unwrap();
    let mut ship = NodeConfig::new(identity, address.replace(':', "-"), "test");
    ship.listen = "127.0.0.1:0".parse().unwrap();
    ship.mdns = None;
    EebusNode::start(EebusConfig::new(ship, device))
        .await
        .unwrap()
}

fn measurement(value: i64) -> DataChoiceGroup {
    DataChoiceGroup::MeasurementListData(MeasurementListDataType {
        measurement_data: vec![MeasurementDataType {
            measurement_id: Some(1),
            value: Some(ScaledNumberType {
                number: Some(value),
                scale: Some(0),
            }),
            ..MeasurementDataType::default()
        }],
    })
}

async fn until<T>(node: &mut EebusNode, mut wanted: impl FnMut(EebusEvent) -> Option<T>) -> T {
    timeout(WAIT, async {
        loop {
            if let Some(found) = wanted(node.next_event().await.expect("node stopped")) {
                return found;
            }
        }
    })
    .await
    .expect("event not seen")
}

/// A CEM and a sensor, connected: the CEM's remote id for the sensor and the
/// sensor's measurement server.
async fn pair() -> (EebusNode, EebusNode, RemoteId, FeatureAddress) {
    let client = LocalFeature::new(FeatureTypeType::Measurement, RoleType::Client);
    let server = LocalFeature::new(FeatureTypeType::Measurement, RoleType::Server)
        .with_function(FunctionType::MeasurementListData, Operations::READ);
    let mut cem = node(
        "d:_n:TEST_CEM",
        DeviceTypeType::EnergyManagementSystem,
        client,
    )
    .await;
    let sensor = node("d:_n:TEST_SENSOR", DeviceTypeType::Generic, server).await;
    let sensor_port = sensor.local_addr().port();

    sensor
        .spine(|spine, _| spine.set_data(&FeatureAddress::local([1], 1), measurement(230)))
        .await
        .unwrap()
        .unwrap();
    cem.register(sensor.ski());
    sensor.register(cem.ski());
    cem.set_endpoint(
        sensor.ski(),
        Endpoint {
            host: "localhost".to_owned(),
            port: sensor_port,
            addresses: vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
            path: "/ship/".to_owned(),
        },
    );

    // SHIP connects, then SPINE discovers the sensor.
    let remote: RemoteId = until(&mut cem, |event| {
        if let EebusEvent::Spine(Event::Discovered(remote)) = event {
            Some(remote)
        } else {
            None
        }
    })
    .await;
    let server = cem
        .spine(move |spine, _| {
            spine
                .remote(remote)
                .unwrap()
                .find_features(&FeatureTypeType::Measurement, RoleType::Server)
                .next()
        })
        .await
        .unwrap()
        .expect("the sensor's measurement server");
    (cem, sensor, remote, server)
}

#[tokio::test]
async fn nodes_discover_each_other_and_exchange_spine_data() {
    let (mut cem, sensor, remote, server) = pair().await;

    // Subscribe and read.
    let client = FeatureAddress::local([1], 1);
    let target = server.clone();
    let read = cem
        .spine(move |spine, now| {
            spine.subscribe(remote, &client, &target, now).unwrap();
            spine
                .read(
                    remote,
                    &client,
                    &target,
                    &FunctionType::MeasurementListData,
                    now,
                )
                .unwrap()
        })
        .await
        .unwrap();
    let data = until(&mut cem, |event| {
        if let EebusEvent::Spine(Event::Reply { request, data, .. }) = event {
            (request == read).then_some(data)
        } else {
            None
        }
    })
    .await;
    assert_eq!(*data, measurement(230));

    // A change on the sensor is notified to the subscribed client.
    sensor
        .spine(|spine, _| spine.set_data(&FeatureAddress::local([1], 1), measurement(231)))
        .await
        .unwrap()
        .unwrap();
    let notified = until(&mut cem, |event| {
        if let EebusEvent::Spine(Event::Notify { data, .. }) = event {
            Some(data)
        } else {
            None
        }
    })
    .await;
    assert_eq!(*notified, measurement(231));
}

#[tokio::test]
async fn a_peer_that_cannot_keep_up_is_disconnected() {
    let (mut cem, sensor, remote, server) = pair().await;

    // Far more datagrams at once than the connection may queue.
    let client = FeatureAddress::local([1], 1);
    cem.spine(move |spine, now| {
        for _ in 0..2_000 {
            spine
                .read(
                    remote,
                    &client,
                    &server,
                    &FunctionType::MeasurementListData,
                    now,
                )
                .unwrap();
        }
    })
    .await
    .unwrap();
    let ski = until(&mut cem, |event| {
        if let EebusEvent::Disconnected { ski, .. } = event {
            Some(ski)
        } else {
            None
        }
    })
    .await;
    assert_eq!(ski, sensor.ski());
}
