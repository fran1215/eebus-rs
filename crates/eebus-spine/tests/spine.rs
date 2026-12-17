//! Two SPINE engines talk to each other through EEBUS JSON, with a simulated clock.
#![expect(clippy::unwrap_used, reason = "test helpers panic to fail the test")]

use core::num::NonZeroUsize;
use core::time::Duration;
use std::time::Instant;

use eebus_spine::model::{
    DataChoiceGroup, Datagram, DatagramType, DeviceTypeType, EntityTypeType, FeatureTypeType,
    FunctionType, LoadControlLimitDataType, LoadControlLimitListDataType, MeasurementDataType,
    MeasurementListDataType, ResultDataType, RoleType, ScaledNumberType,
    UseCaseInformationDataType, UseCaseSupportType,
};
use eebus_spine::{
    BindingPolicy, ErrorNumber, Event, FeatureAddress, LocalDevice, LocalEntity, LocalFeature,
    Operations, Output, Relation, RemoteId, Spine, SpineConfig,
};

const CEM: &str = "d:_n:EEBUSRS_CEM";
const EVSE: &str = "d:_n:EEBUSRS_EVSE";

/// An energy manager with client features.
fn cem() -> LocalDevice {
    let mut device = LocalDevice::new(CEM, Some(DeviceTypeType::EnergyManagementSystem));
    let entity = LocalEntity::new(EntityTypeType::Cem)
        .with_feature(
            1,
            LocalFeature::new(FeatureTypeType::Measurement, RoleType::Client),
        )
        .with_feature(
            2,
            LocalFeature::new(FeatureTypeType::LoadControl, RoleType::Client),
        );
    device.add_entity(vec![1], entity).unwrap();
    device
}

/// A charging station with a measurement server and a load control server that
/// accepts writes from bound clients only.
fn evse() -> LocalDevice {
    let mut device = LocalDevice::new(EVSE, Some(DeviceTypeType::ChargingStation));
    let mut load_control = LocalFeature::new(FeatureTypeType::LoadControl, RoleType::Server)
        .with_function(
            FunctionType::LoadControlLimitListData,
            Operations::READ_WRITE,
        );
    load_control.binding = BindingPolicy {
        required_for_write: true,
        max_bindings: Some(1),
    };
    let entity = LocalEntity::new(EntityTypeType::Evse)
        .with_feature(
            1,
            LocalFeature::new(FeatureTypeType::Measurement, RoleType::Server)
                .with_function(FunctionType::MeasurementListData, Operations::READ),
        )
        .with_feature(2, load_control);
    device.add_entity(vec![1], entity).unwrap();
    device.use_cases = vec![UseCaseInformationDataType {
        actor: Some("EVSE".to_owned()),
        use_case_support: vec![UseCaseSupportType {
            use_case_name: Some("evseCommissioningAndConfiguration".to_owned()),
            use_case_version: Some("1.0.0".to_owned()),
            ..UseCaseSupportType::default()
        }],
        ..UseCaseInformationDataType::default()
    }];
    device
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

fn limit(watts: i64) -> DataChoiceGroup {
    DataChoiceGroup::LoadControlLimitListData(LoadControlLimitListDataType {
        load_control_limit_data: vec![LoadControlLimitDataType {
            limit_id: Some(1),
            value: Some(ScaledNumberType {
                number: Some(watts),
                scale: Some(0),
            }),
            ..LoadControlLimitDataType::default()
        }],
    })
}

struct Node {
    spine: Spine,
    /// This node's id for the other one.
    remote: RemoteId,
    sent: Vec<String>,
    events: Vec<Event>,
}

impl Node {
    fn take_events(&mut self) -> Vec<Event> {
        core::mem::take(&mut self.events)
    }
}

struct Pair {
    now: Instant,
    cem: Node,
    evse: Node,
    /// Applied to the JSON of every datagram in transit.
    rewrite: fn(String) -> String,
}

fn encode(datagram: &DatagramType) -> String {
    eebus_json::to_string(&Datagram {
        datagram: datagram.clone(),
    })
    .unwrap()
}

fn decode(json: &str) -> DatagramType {
    eebus_json::from_str::<Datagram>(json).unwrap().datagram
}

impl Pair {
    fn new(config: &SpineConfig) -> Self {
        Self::rewriting(config, core::convert::identity)
    }

    /// A pair whose datagrams are changed by `rewrite` on the way.
    fn rewriting(config: &SpineConfig, rewrite: fn(String) -> String) -> Self {
        let now = Instant::now();
        let mut cem = Spine::new(cem(), config.clone());
        let mut evse = Spine::new(evse(), config.clone());
        let cem_remote = cem.connected(now);
        let evse_remote = evse.connected(now);
        let mut pair = Self {
            now,
            cem: Node {
                spine: cem,
                remote: cem_remote,
                sent: Vec::new(),
                events: Vec::new(),
            },
            evse: Node {
                spine: evse,
                remote: evse_remote,
                sent: Vec::new(),
                events: Vec::new(),
            },
            rewrite,
        };
        pair.pump();
        pair
    }

    /// Delivers datagrams in both directions until nothing is left.
    #[expect(clippy::panic, reason = "an endless conversation fails the test")]
    fn pump(&mut self) {
        let rewrite = self.rewrite;
        for _ in 0..1_000 {
            let mut progress = false;
            for (from, to) in [(0, 1), (1, 0)] {
                let (sender, receiver) = if from == 0 {
                    (&mut self.cem, &mut self.evse)
                } else {
                    (&mut self.evse, &mut self.cem)
                };
                while let Some(output) = sender.spine.poll_output() {
                    progress = true;
                    match output {
                        Output::Send { datagram, .. } => {
                            let json = rewrite(encode(&datagram));
                            receiver.spine.handle_datagram(
                                receiver.remote,
                                decode(&json),
                                self.now,
                            );
                            sender.sent.push(json);
                        }
                        Output::Event(event) => sender.events.push(event),
                    }
                }
                let _ = to;
            }
            if !progress {
                return;
            }
        }
        panic!("the devices do not stop talking");
    }
}

fn evse_feature(feature: u32) -> FeatureAddress {
    FeatureAddress::new(EVSE, [1], feature)
}

fn cem_feature(feature: u32) -> FeatureAddress {
    FeatureAddress::local([1], feature)
}

/// The datagrams `node` sends, as they arrive at the other side; its events are kept.
fn sent(node: &mut Node) -> Vec<DatagramType> {
    let mut sent = Vec::new();
    while let Some(output) = node.spine.poll_output() {
        match output {
            Output::Send { datagram, .. } => sent.push(decode(&encode(&datagram))),
            Output::Event(event) => node.events.push(event),
        }
    }
    sent
}

/// Delivers what the CEM sent to the EVSE, and returns the EVSE's answers.
fn exchange(pair: &mut Pair) -> Vec<DatagramType> {
    for datagram in sent(&mut pair.cem) {
        pair.evse
            .spine
            .handle_datagram(pair.evse.remote, datagram, pair.now);
    }
    sent(&mut pair.evse)
}

fn result_of(events: &[Event], request: u64) -> Option<ErrorNumber> {
    events.iter().find_map(|event| {
        if let Event::Result {
            request: r, error, ..
        } = event
        {
            (*r == request).then_some(*error)
        } else {
            None
        }
    })
}

#[test]
fn discovery_learns_the_remote_device_and_use_cases() {
    let pair = Pair::new(&SpineConfig::default());

    // The first message is the detailed discovery read, encoded like eebus-go's.
    assert_eq!(
        pair.cem.sent[0],
        r#"{"datagram":[{"header":[{"specificationVersion":"1.3.0"},{"addressSource":[{"device":"d:_n:EEBUSRS_CEM"},{"entity":[0]},{"feature":0}]},{"addressDestination":[{"entity":[0]},{"feature":0}]},{"msgCounter":1},{"cmdClassifier":"read"}]},{"payload":[{"cmd":[[{"nodeManagementDetailedDiscoveryData":[]}]]}]}]}"#
    );

    let remote = pair.cem.spine.remote(pair.cem.remote).unwrap();
    assert_eq!(remote.address.as_deref(), Some(EVSE));
    assert_eq!(remote.device_type, Some(DeviceTypeType::ChargingStation));
    let measurements: Vec<FeatureAddress> = remote
        .find_features(&FeatureTypeType::Measurement, RoleType::Server)
        .collect();
    assert_eq!(measurements, [evse_feature(1)]);
    let feature = remote.feature(&evse_feature(2)).unwrap();
    assert_eq!(
        feature
            .functions
            .get(&FunctionType::LoadControlLimitListData),
        Some(&Operations::READ_WRITE)
    );
    assert_eq!(remote.use_cases.len(), 1);
    assert!(
        pair.cem
            .events
            .contains(&Event::Discovered(pair.cem.remote))
    );
    assert!(pair.cem.events.contains(&Event::UseCases(pair.cem.remote)));

    // Both subscribed to each other's NodeManagement to learn about changes.
    let node_management = Relation {
        client: FeatureAddress::node_management(Some(CEM.to_owned())),
        server: FeatureAddress::node_management(None),
    };
    assert!(
        pair.evse
            .spine
            .subscriptions()
            .any(|r| *r == node_management)
    );
    assert_eq!(pair.cem.spine.own_subscriptions().count(), 1);
}

#[test]
fn reads_get_replies_or_errors() {
    let mut pair = Pair::new(&SpineConfig::default());
    pair.evse
        .spine
        .set_data(&cem_feature(1), measurement(230))
        .unwrap();
    let (now, remote) = (pair.now, pair.cem.remote);

    let read = pair
        .cem
        .spine
        .read(
            remote,
            &cem_feature(1),
            &evse_feature(1),
            &FunctionType::MeasurementListData,
            now,
        )
        .unwrap();
    pair.pump();
    let reply = pair.cem.take_events().into_iter().find_map(|event| {
        if let Event::Reply {
            request,
            data,
            from,
            ..
        } = event
        {
            (request == read).then_some((from, data))
        } else {
            None
        }
    });
    assert_eq!(reply, Some((evse_feature(1), Box::new(measurement(230)))));

    // A function the feature does not have is refused with a result.
    let read = pair
        .cem
        .spine
        .read(
            remote,
            &cem_feature(1),
            &evse_feature(1),
            &FunctionType::MeasurementDescriptionListData,
            now,
        )
        .unwrap();
    pair.pump();
    assert_eq!(
        result_of(&pair.cem.events, read),
        Some(ErrorNumber::CommandNotSupported)
    );
}

#[test]
fn subscribers_are_notified_of_changes() {
    let mut pair = Pair::new(&SpineConfig::default());
    let (now, remote) = (pair.now, pair.cem.remote);
    let subscribe = pair
        .cem
        .spine
        .subscribe(remote, &cem_feature(1), &evse_feature(1), now)
        .unwrap();
    pair.pump();
    assert_eq!(
        result_of(&pair.cem.events, subscribe),
        Some(ErrorNumber::NoError)
    );
    let relation = Relation {
        client: FeatureAddress::new(CEM, [1], 1),
        server: FeatureAddress::local([1], 1),
    };
    assert!(
        pair.evse
            .events
            .contains(&Event::Subscribed(pair.evse.remote, relation))
    );

    pair.cem.take_events();
    pair.evse
        .spine
        .set_data(&cem_feature(1), measurement(231))
        .unwrap();
    pair.pump();
    assert_eq!(
        pair.cem.take_events(),
        [Event::Notify {
            remote,
            from: evse_feature(1),
            to: cem_feature(1),
            data: Box::new(measurement(231)),
            restricted: false,
        }]
    );

    let unsubscribe = pair
        .cem
        .spine
        .unsubscribe(remote, &cem_feature(1), &evse_feature(1), now)
        .unwrap();
    pair.pump();
    assert_eq!(
        result_of(&pair.cem.events, unsubscribe),
        Some(ErrorNumber::NoError)
    );
    pair.evse
        .spine
        .set_data(&cem_feature(1), measurement(232))
        .unwrap();
    pair.pump();
    assert!(
        !pair
            .cem
            .events
            .iter()
            .any(|event| matches!(event, Event::Notify { .. }))
    );
}

#[test]
fn writes_need_a_binding_and_the_owner_s_approval() {
    let mut pair = Pair::new(&SpineConfig::default());
    let (now, remote) = (pair.now, pair.cem.remote);

    let write = pair
        .cem
        .spine
        .write(remote, &cem_feature(2), &evse_feature(2), limit(4200), now)
        .unwrap();
    pair.pump();
    assert_eq!(
        result_of(&pair.cem.events, write),
        Some(ErrorNumber::BindingIsNecessaryForThisCommand)
    );

    let bind = pair
        .cem
        .spine
        .bind(remote, &cem_feature(2), &evse_feature(2), now)
        .unwrap();
    pair.pump();
    assert_eq!(
        result_of(&pair.cem.events, bind),
        Some(ErrorNumber::NoError)
    );
    assert_eq!(pair.cem.spine.own_bindings().count(), 1);

    let write = pair
        .cem
        .spine
        .write(remote, &cem_feature(2), &evse_feature(2), limit(4200), now)
        .unwrap();
    pair.pump();
    assert_eq!(
        result_of(&pair.cem.events, write),
        None,
        "waits for the owner"
    );
    let (request, data) = pair
        .evse
        .take_events()
        .into_iter()
        .find_map(|event| {
            if let Event::WriteRequest {
                request,
                data,
                filters,
            } = event
            {
                filters.is_empty().then_some((request, data))
            } else {
                None
            }
        })
        .unwrap();
    assert_eq!(*data, limit(4200));
    pair.evse.spine.accept_write(&request, *data).unwrap();
    pair.pump();
    assert_eq!(
        result_of(&pair.cem.events, write),
        Some(ErrorNumber::NoError)
    );

    // The written data is now the server's.
    let read = pair
        .cem
        .spine
        .read(
            remote,
            &cem_feature(2),
            &evse_feature(2),
            &FunctionType::LoadControlLimitListData,
            now,
        )
        .unwrap();
    pair.pump();
    assert!(pair.cem.events.iter().any(|event| matches!(
        event,
        Event::Reply { request, data, .. } if *request == read && **data == limit(4200)
    )));
}

#[test]
fn a_second_binding_is_rejected() {
    let mut pair = Pair::new(&SpineConfig::default());
    let (now, remote) = (pair.now, pair.cem.remote);
    pair.cem
        .spine
        .bind(remote, &cem_feature(2), &evse_feature(2), now)
        .unwrap();
    pair.pump();
    // Another client feature of the same device: max_bindings is 1.
    let second = pair
        .cem
        .spine
        .bind(remote, &cem_feature(1), &evse_feature(2), now)
        .unwrap();
    pair.pump();
    assert_eq!(
        result_of(&pair.cem.events, second),
        Some(ErrorNumber::CommandRejected)
    );
}

#[test]
fn subscriptions_and_bindings_beyond_the_limits_are_rejected() {
    let mut per_device = SpineConfig::default();
    per_device.max_relations_per_device = NonZeroUsize::new(2);
    let mut total = SpineConfig::default();
    total.max_relations = NonZeroUsize::new(2);
    for config in [per_device, total] {
        let mut pair = Pair::new(&config);
        let (now, remote) = (pair.now, pair.cem.remote);
        // The discovery subscribed the CEM's NodeManagement: one relation is held.
        assert_eq!(pair.evse.spine.subscriptions().count(), 1);
        let subscribe = |pair: &mut Pair| {
            let request = pair
                .cem
                .spine
                .subscribe(remote, &cem_feature(1), &evse_feature(1), now)
                .unwrap();
            pair.pump();
            result_of(&pair.cem.events, request)
        };
        assert_eq!(subscribe(&mut pair), Some(ErrorNumber::NoError));
        let bind = pair
            .cem
            .spine
            .bind(remote, &cem_feature(2), &evse_feature(2), now)
            .unwrap();
        pair.pump();
        assert_eq!(
            result_of(&pair.cem.events, bind),
            Some(ErrorNumber::CommandRejected),
            "{config:?}"
        );
        assert_eq!(pair.evse.spine.bindings().count(), 0);
        // A relation already held can be asked for again.
        assert_eq!(subscribe(&mut pair), Some(ErrorNumber::NoError));
    }
}

#[test]
fn only_the_device_asked_answers_a_request() {
    let mut pair = Pair::new(&SpineConfig::default());
    let (now, remote) = (pair.now, pair.cem.remote);
    // Another device is connected to the CEM.
    let other = pair.cem.spine.connected(now);
    drop(sent(&mut pair.cem));
    let deliver = |pair: &mut Pair, from: RemoteId, datagrams: &[DatagramType]| {
        for datagram in datagrams {
            pair.cem.spine.handle_datagram(from, datagram.clone(), now);
        }
        drop(sent(&mut pair.cem));
        pair.cem.take_events()
    };

    // A reply to a read.
    let read = pair
        .cem
        .spine
        .read(
            remote,
            &cem_feature(1),
            &evse_feature(1),
            &FunctionType::MeasurementListData,
            now,
        )
        .unwrap();
    let reply = exchange(&mut pair);
    let replied = |events: &[Event]| {
        events
            .iter()
            .any(|event| matches!(event, Event::Reply { request, .. } if *request == read))
    };
    assert!(!replied(&deliver(&mut pair, other, &reply)));
    assert!(replied(&deliver(&mut pair, remote, &reply)));
    assert!(
        !replied(&deliver(&mut pair, remote, &reply)),
        "answered once"
    );

    // A result: the write needs a binding.
    let write = pair
        .cem
        .spine
        .write(remote, &cem_feature(2), &evse_feature(2), limit(1), now)
        .unwrap();
    let result = exchange(&mut pair);
    assert_eq!(result_of(&deliver(&mut pair, other, &result), write), None);
    assert_eq!(
        result_of(&deliver(&mut pair, remote, &result), write),
        Some(ErrorNumber::BindingIsNecessaryForThisCommand)
    );
    assert_eq!(result_of(&deliver(&mut pair, remote, &result), write), None);
    assert_eq!(result_of(&deliver(&mut pair, remote, &[]), 9_999), None);

    // A result without an error number is no success.
    let write = pair
        .cem
        .spine
        .write(remote, &cem_feature(2), &evse_feature(2), limit(1), now)
        .unwrap();
    let mut result = exchange(&mut pair);
    result[0].payload.cmd[0].data = Some(DataChoiceGroup::ResultData(ResultDataType::default()));
    assert_eq!(
        result_of(&deliver(&mut pair, remote, &result), write),
        Some(ErrorNumber::GeneralError)
    );
}

#[test]
fn requests_without_answer_time_out() {
    let mut pair = Pair::new(&SpineConfig::default());
    let (now, remote) = (pair.now, pair.cem.remote);
    let read = pair
        .cem
        .spine
        .read(
            remote,
            &cem_feature(1),
            &evse_feature(1),
            &FunctionType::MeasurementListData,
            now,
        )
        .unwrap();
    // The read is never delivered.
    while pair.cem.spine.poll_output().is_some() {}
    let deadline = pair.cem.spine.poll_timeout().unwrap();
    assert_eq!(
        deadline,
        now + Duration::from_secs(12),
        "10 s response delay + 2 s latency"
    );
    pair.cem.spine.handle_timeout(deadline);
    assert_eq!(
        pair.cem.spine.poll_output(),
        Some(Output::Event(Event::Timeout {
            remote,
            request: read
        }))
    );
}

#[test]
fn a_response_delay_beyond_the_clock_means_no_timeout() {
    // The EVSE's server features announce about 300 billion years.
    let mut pair = Pair::rewriting(&SpineConfig::default(), |json| {
        json.replace(
            r#"{"role":"server"}"#,
            r#"{"role":"server"},{"maxResponseDelay":"PT10000000000000000000S"}"#,
        )
    });
    let (now, remote) = (pair.now, pair.cem.remote);
    let announced = pair
        .cem
        .spine
        .remote(remote)
        .and_then(|device| device.feature(&evse_feature(1)))
        .and_then(|feature| feature.max_response_delay);
    assert_eq!(
        announced,
        Some(Duration::from_secs(10_000_000_000_000_000_000))
    );
    pair.cem
        .spine
        .read(
            remote,
            &cem_feature(1),
            &evse_feature(1),
            &FunctionType::MeasurementListData,
            now,
        )
        .unwrap();
    // The read is never delivered, and never times out.
    while pair.cem.spine.poll_output().is_some() {}
    assert_eq!(pair.cem.spine.poll_timeout(), None);
    pair.cem
        .spine
        .handle_timeout(now + Duration::from_secs(365 * 86_400));
    assert_eq!(pair.cem.spine.poll_output(), None);
}

#[test]
fn entity_changes_reach_the_subscribed_remote() {
    let mut pair = Pair::new(&SpineConfig::default());
    let feature = LocalFeature::new(FeatureTypeType::Measurement, RoleType::Server)
        .with_function(FunctionType::MeasurementListData, Operations::READ);
    pair.evse
        .spine
        .add_entity(
            vec![2],
            LocalEntity::new(EntityTypeType::Evse).with_feature(1, feature),
        )
        .unwrap();
    pair.pump();
    let remote = pair.cem.spine.remote(pair.cem.remote).unwrap();
    assert!(remote.feature(&FeatureAddress::new(EVSE, [2], 1)).is_some());

    pair.evse.spine.remove_entity(&[2]).unwrap();
    pair.pump();
    let remote = pair.cem.spine.remote(pair.cem.remote).unwrap();
    assert!(!remote.entities.contains_key(&vec![2]));
    assert!(remote.entities.contains_key(&vec![1]));
}

#[test]
fn remote_descriptions_are_limited() {
    /// Entities and features the CEM knows of the EVSE.
    fn known(pair: &Pair) -> (usize, usize) {
        let remote = pair.cem.spine.remote(pair.cem.remote).unwrap();
        (remote.entities.len(), remote.features().count())
    }
    fn add_entity(pair: &mut Pair) {
        let feature = LocalFeature::new(FeatureTypeType::Measurement, RoleType::Server);
        pair.evse
            .spine
            .add_entity(
                vec![2],
                LocalEntity::new(EntityTypeType::Evse).with_feature(1, feature),
            )
            .unwrap();
        pair.pump();
    }
    let mut pair = Pair::new(&SpineConfig::default());
    let (entities, features) = known(&pair);
    add_entity(&mut pair);
    assert_eq!(known(&pair), (entities + 1, features + 1));

    let mut config = SpineConfig::default();
    config.max_remote_entities = NonZeroUsize::new(entities);
    config.max_remote_features = NonZeroUsize::new(features - 1);
    let mut pair = Pair::new(&config);
    assert_eq!(known(&pair), (entities, features - 1));
    // An entity added later comes with a partial notification, and does not fit.
    add_entity(&mut pair);
    assert_eq!(known(&pair), (entities, features - 1));
}

#[test]
fn a_device_with_the_same_address_is_a_conflict() {
    let now = Instant::now();
    let mut a = Spine::new(cem(), SpineConfig::default());
    let mut b = Spine::new(cem(), SpineConfig::default());
    let a_remote = a.connected(now);
    let b_remote = b.connected(now);
    // Only what B makes of A's discovery read matters.
    while b.poll_output().is_some() {}
    while let Some(output) = a.poll_output() {
        if let Output::Send { datagram, .. } = output {
            b.handle_datagram(b_remote, *datagram, now);
        }
    }
    assert_eq!(
        b.poll_output(),
        Some(Output::Event(Event::AddressConflict(b_remote)))
    );
    let _ = a_remote;
}

#[test]
fn messages_for_another_device_are_ignored() {
    let now = Instant::now();
    let mut evse = Spine::new(evse(), SpineConfig::default());
    let remote = evse.connected(now);
    while evse.poll_output().is_some() {}
    let mut misaddressed = decode(&encode(&discovery_read("d:_n:SOMEONE_ELSE")));
    misaddressed.header.msg_counter = Some(7);
    evse.handle_datagram(remote, misaddressed, now);
    assert_eq!(evse.poll_output(), None);

    evse.handle_datagram(remote, discovery_read(EVSE), now);
    assert!(matches!(evse.poll_output(), Some(Output::Send { .. })));
}

fn discovery_read(destination: &str) -> DatagramType {
    decode(&format!(
        r#"{{"datagram":[{{"header":[{{"specificationVersion":"1.3.0"}},{{"addressSource":[{{"device":"d:_n:OTHER"}},{{"entity":[0]}},{{"feature":0}}]}},{{"addressDestination":[{{"device":"{destination}"}},{{"entity":[0]}},{{"feature":0}}]}},{{"msgCounter":1}},{{"cmdClassifier":"read"}}]}},{{"payload":[{{"cmd":[[{{"nodeManagementDetailedDiscoveryData":[]}}]]}}]}}]}}"#
    ))
}
