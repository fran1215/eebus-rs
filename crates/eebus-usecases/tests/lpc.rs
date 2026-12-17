//! Limitation of Power Consumption between an Energy Guard and a Controllable System.
#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::wildcard_enum_match_arm,
    reason = "tests panic to fail and pick the events they check"
)]

#[path = "support/link.rs"]
mod link;

use core::time::Duration;

use eebus_spine::model::{
    DataChoiceGroup, DeviceTypeType, EntityTypeType, FeatureTypeType, FunctionType, RoleType,
    ScaledNumberType,
};
use eebus_spine::{ErrorNumber, Event, FeatureAddress, LocalDevice, LocalEntity, LocalFeature};
use eebus_usecases::lpc::{
    Approval, CsEvent, CsLpc, CsLpcConfig, EgEvent, EgLpc, EgLpcConfig, LoadLimit, LpcError,
    LpcState,
};
use eebus_usecases::{RemoteEntityId, UseCaseEvent};
use link::Link;

const HOURS: u64 = 3_600;

fn energy_guard() -> (LocalDevice, EgLpc) {
    let mut device = LocalDevice::new(
        "d:_n:EEBUSRS_EG",
        Some(DeviceTypeType::ElectricitySupplySystem),
    );
    device
        .add_entity(vec![1], LocalEntity::new(EntityTypeType::GridGuard))
        .unwrap();
    let eg = EgLpc::new(&mut device, &[1], &EgLpcConfig::default()).unwrap();
    (device, eg)
}

fn heat_pump(config: CsLpcConfig) -> (LocalDevice, CsLpc) {
    let mut device = LocalDevice::new(
        "d:_n:EEBUSRS_HP",
        Some(DeviceTypeType::HeatGenerationSystem),
    );
    device
        .add_entity(vec![1], LocalEntity::new(EntityTypeType::HeatPumpAppliance))
        .unwrap();
    let cs = CsLpc::new(&mut device, &[1], config).unwrap();
    (device, cs)
}

fn config() -> CsLpcConfig {
    let mut config = CsLpcConfig::new(4_200.0);
    config.nominal_max = Some(9_000.0);
    config
}

/// [`config`] changed by `change`.
fn config_with(change: impl FnOnce(&mut CsLpcConfig)) -> CsLpcConfig {
    let mut config = config();
    change(&mut config);
    config
}

fn limit(watts: f64, duration: Option<Duration>) -> LoadLimit {
    LoadLimit {
        value: watts,
        active: true,
        duration,
    }
}

/// The CS as the EG sees it.
fn system(link: &Link<EgLpc, CsLpc>) -> RemoteEntityId {
    link.a
        .use_cases
        .controllable_systems()
        .next()
        .expect("the CS is found through its use cases")
        .clone()
}

/// The result of request `counter` at the EG.
fn result(link: &mut Link<EgLpc, CsLpc>, counter: u64) -> ErrorNumber {
    link.a
        .take_spine_events()
        .into_iter()
        .find_map(|event| match event {
            Event::Result { request, error, .. } if request == counter => Some(error),
            _ => None,
        })
        .expect("a result")
}

fn cs_events(link: &mut Link<EgLpc, CsLpc>) -> Vec<CsEvent> {
    link.b
        .take_events()
        .into_iter()
        .filter_map(|event| match event {
            UseCaseEvent::CsLpc(event) => Some(event),
            _ => None,
        })
        .collect()
}

fn write_limit(link: &mut Link<EgLpc, CsLpc>, limit: LoadLimit) -> ErrorNumber {
    let system = system(link);
    let now = link.now;
    let counter = link
        .a
        .with(|spine, eg| eg.write_limit(spine, &system, limit, now))
        .unwrap();
    link.run();
    result(link, counter)
}

#[test]
fn energy_guard_controls_the_consumption() {
    let mut link = Link::new(energy_guard(), heat_pump(config()));
    let system = system(&link);
    let eg_events = link.a.take_events();
    assert!(eg_events.contains(&UseCaseEvent::EgLpc(EgEvent::Connected(system.clone()))));
    assert!(eg_events.contains(&UseCaseEvent::EgLpc(EgEvent::LimitUpdated(system.clone()))));
    assert!(
        cs_events(&mut link)
            .iter()
            .any(|event| matches!(event, CsEvent::EnergyGuardConnected(_)))
    );

    // After the start, the failsafe limit applies.
    assert_eq!(link.b.use_cases.state(), LpcState::Init);
    assert_eq!(link.b.use_cases.power_limit(), Some(4_200.0));
    // The EG sees the CS's data.
    let eg = &link.a.use_cases;
    let spine = &link.a.spine;
    assert_eq!(
        eg.limit(spine, &system),
        Some(LoadLimit {
            value: 0.0,
            active: false,
            duration: None
        })
    );
    assert_eq!(eg.limit_changeable(spine, &system), Some(true));
    assert_eq!(eg.failsafe_limit(spine, &system), Some(4_200.0));
    assert_eq!(
        eg.failsafe_duration(spine, &system),
        Some(Duration::from_secs(2 * HOURS))
    );
    assert_eq!(eg.nominal_max(spine, &system), Some(9_000.0));

    // Scenario 1: a limit for ten minutes.
    let ten_minutes = Duration::from_secs(600);
    assert_eq!(
        write_limit(&mut link, limit(5_000.0, Some(ten_minutes))),
        ErrorNumber::NoError
    );
    assert_eq!(link.b.use_cases.state(), LpcState::Limited);
    assert_eq!(link.b.use_cases.power_limit(), Some(5_000.0));
    let events = cs_events(&mut link);
    assert!(events.contains(&CsEvent::LimitChanged(limit(5_000.0, Some(ten_minutes)))));
    assert!(events.contains(&CsEvent::StateChanged {
        state: LpcState::Limited,
        power_limit: Some(5_000.0)
    }));
    assert_eq!(
        link.a.use_cases.limit(&link.a.spine, &system),
        Some(limit(5_000.0, Some(ten_minutes)))
    );

    // Scenario 2: new failsafe values.
    let now = link.now;
    let counters = link.a.with(|spine, eg| {
        [
            eg.write_failsafe_limit(spine, &system, 3_000.0, now)
                .unwrap(),
            eg.write_failsafe_duration(spine, &system, Duration::from_secs(3 * HOURS), now)
                .unwrap(),
        ]
    });
    link.run();
    let results: Vec<_> = link.a.take_spine_events();
    for counter in counters {
        assert!(results.iter().any(|event| matches!(
            event,
            Event::Result { request, error: ErrorNumber::NoError, .. } if *request == counter
        )));
    }
    let events = cs_events(&mut link);
    assert!(events.contains(&CsEvent::FailsafeLimitChanged(3_000.0)));
    assert!(
        events.contains(&CsEvent::FailsafeDurationChanged(Duration::from_secs(
            3 * HOURS
        )))
    );
    assert_eq!(
        link.a.use_cases.failsafe_limit(&link.a.spine, &system),
        Some(3_000.0)
    );

    // The limit's duration ends: control continues without a limit (LPC-TS-025),
    // as heartbeats keep coming.
    link.advance(ten_minutes + Duration::from_secs(1));
    assert_eq!(link.b.use_cases.state(), LpcState::UnlimitedControlled);
    assert_eq!(link.b.use_cases.power_limit(), None);
    let after = link.a.use_cases.limit(&link.a.spine, &system).unwrap();
    assert!(!after.active);

    // The EG's heartbeat stops: the CS goes to its failsafe state (LPC-TS-028).
    link.a.sending = false;
    link.advance(Duration::from_secs(121));
    assert_eq!(link.b.use_cases.state(), LpcState::Failsafe);
    assert_eq!(link.b.use_cases.power_limit(), Some(3_000.0));

    // After the failsafe duration minimum, it continues on its own (LPC-TS-022/3).
    link.advance(Duration::from_secs(3 * HOURS));
    assert_eq!(link.b.use_cases.state(), LpcState::UnlimitedAutonomous);
    assert_eq!(link.b.use_cases.power_limit(), None);

    // The EG is back: a heartbeat and a limit restore control (LPC-TS-032).
    link.a.sending = true;
    link.advance(Duration::from_secs(30));
    assert_eq!(
        write_limit(&mut link, limit(6_000.0, None)),
        ErrorNumber::NoError
    );
    assert_eq!(link.b.use_cases.state(), LpcState::Limited);
    assert_eq!(link.b.use_cases.power_limit(), Some(6_000.0));
}

#[test]
fn a_limit_longer_than_the_clock_has_no_end() {
    let mut link = Link::new(energy_guard(), heat_pump(config()));
    // About 300 billion years, more than `Instant` can count.
    let forever = Duration::from_secs(10_000_000_000_000_000_000);
    assert_eq!(
        write_limit(&mut link, limit(5_000.0, Some(forever))),
        ErrorNumber::NoError
    );
    assert_eq!(link.b.use_cases.state(), LpcState::Limited);
    link.advance(Duration::from_secs(24 * HOURS));
    assert_eq!(link.b.use_cases.state(), LpcState::Limited);
    assert_eq!(link.b.use_cases.power_limit(), Some(5_000.0));
}

#[test]
fn failsafe_state_ends_when_the_heartbeat_returns_without_a_limit() {
    let mut link = Link::new(energy_guard(), heat_pump(config()));
    assert_eq!(
        write_limit(&mut link, limit(5_000.0, None)),
        ErrorNumber::NoError
    );
    link.a.sending = false;
    link.advance(Duration::from_secs(121));
    assert_eq!(link.b.use_cases.state(), LpcState::Failsafe);
    // The heartbeat is back, but no limit follows within 120 s (LPC-TS-022/2).
    link.a.sending = true;
    link.advance(Duration::from_secs(150));
    assert_eq!(link.b.use_cases.state(), LpcState::UnlimitedAutonomous);
}

#[test]
fn start_without_energy_guard_becomes_autonomous() {
    let mut link = Link::new(energy_guard(), heat_pump(config()));
    link.a.sending = false;
    link.advance(Duration::from_secs(119));
    assert_eq!(link.b.use_cases.state(), LpcState::Init);
    link.advance(Duration::from_secs(2));
    assert_eq!(link.b.use_cases.state(), LpcState::UnlimitedAutonomous);

    // Without the autonomous state, the CS stays in "init".
    let mut link = Link::new(
        energy_guard(),
        heat_pump(config_with(|config| config.autonomous = false)),
    );
    link.a.sending = false;
    link.advance(Duration::from_secs(600));
    assert_eq!(link.b.use_cases.state(), LpcState::Init);
    assert_eq!(link.b.use_cases.power_limit(), Some(4_200.0));
}

#[test]
fn application_approves_or_rejects_limits() {
    let mut link = Link::new(
        energy_guard(),
        heat_pump(config_with(|config| {
            config.approval = Approval::Application;
        })),
    );
    drop(cs_events(&mut link));
    let system = system(&link);
    let now = link.now;
    let counter = link
        .a
        .with(|spine, eg| eg.write_limit(spine, &system, limit(5_000.0, None), now))
        .unwrap();
    link.run();
    let pending = cs_events(&mut link)
        .into_iter()
        .find_map(|event| match event {
            CsEvent::LimitRequested(pending) => Some(pending),
            _ => None,
        })
        .expect("the limit waits for approval");
    assert_eq!(pending.limit, limit(5_000.0, None));
    assert_eq!(link.b.use_cases.pending_limits().count(), 1);

    // Rejected in "init": control starts without a limit (LPC-TS-018).
    let now = link.now;
    link.b
        .with(|spine, cs| cs.reject(spine, pending.id, Some("too low".to_owned()), now))
        .unwrap();
    link.run();
    assert_eq!(result(&mut link, counter), ErrorNumber::CommandRejected);
    assert_eq!(link.b.use_cases.state(), LpcState::UnlimitedControlled);

    // Approved: limited.
    let counter = link
        .a
        .with(|spine, eg| eg.write_limit(spine, &system, limit(7_000.0, None), now))
        .unwrap();
    link.run();
    let id = link.b.use_cases.pending_limits().next().unwrap().id;
    link.b.with(|spine, cs| cs.approve(spine, id, now)).unwrap();
    link.run();
    assert_eq!(result(&mut link, counter), ErrorNumber::NoError);
    assert_eq!(link.b.use_cases.state(), LpcState::Limited);
    assert_eq!(link.b.use_cases.power_limit(), Some(7_000.0));
    assert!(link.b.with(|spine, cs| cs.approve(spine, id, now)).is_err());
}

#[test]
fn only_energy_guards_write_limits() {
    // The EG's device has a second entity with a LoadControl client of its own.
    let (mut device, eg) = energy_guard();
    let client = LocalFeature::new(FeatureTypeType::LoadControl, RoleType::Client);
    device
        .add_entity(
            vec![2],
            LocalEntity::new(EntityTypeType::Generic).with_feature(1, client),
        )
        .unwrap();
    let mut link = Link::new((device, eg), heat_pump(config()));
    assert_eq!(
        write_limit(&mut link, limit(5_000.0, None)),
        ErrorNumber::NoError
    );

    // It binds and writes the same limit function with another value.
    let (peer, now) = (link.a.peer, link.now);
    let function = FunctionType::LoadControlLimitListData;
    let remote = link.a.spine.remote(peer).unwrap();
    let server = remote
        .find_features(&FeatureTypeType::LoadControl, RoleType::Server)
        .next()
        .unwrap();
    let Some(DataChoiceGroup::LoadControlLimitListData(mut list)) = remote
        .feature(&server)
        .and_then(|feature| feature.data(&function))
        .cloned()
    else {
        panic!("the EG knows the limit");
    };
    list.load_control_limit_data[0].value = Some(ScaledNumberType {
        number: Some(1_000),
        scale: Some(0),
    });
    let client = FeatureAddress::local([2], 1);
    link.a
        .with(|spine, _| spine.bind(peer, &client, &server, now))
        .unwrap();
    link.run();
    let data = DataChoiceGroup::LoadControlLimitListData(list);
    let counter = link
        .a
        .with(|spine, _| spine.write(peer, &client, &server, data, now))
        .unwrap();
    link.run();
    assert_eq!(result(&mut link, counter), ErrorNumber::CommandRejected);
    assert_eq!(link.b.use_cases.power_limit(), Some(5_000.0));
}

#[test]
fn limits_waiting_for_approval_are_withdrawn() {
    let mut link = Link::new(
        energy_guard(),
        heat_pump(config_with(|config| {
            config.approval = Approval::Application;
        })),
    );
    drop(cs_events(&mut link));
    let system = system(&link);
    let request = |link: &mut Link<EgLpc, CsLpc>| {
        let now = link.now;
        let counter = link
            .a
            .with(|spine, eg| eg.write_limit(spine, &system, limit(5_000.0, None), now))
            .unwrap();
        link.run();
        counter
    };
    let requested = |link: &mut Link<EgLpc, CsLpc>| {
        cs_events(link)
            .into_iter()
            .find_map(|event| match event {
                CsEvent::LimitRequested(pending) => Some(pending.id),
                _ => None,
            })
            .expect("the limit waits for approval")
    };

    // Not answered within the response delay: the EG gets a timeout, and control
    // starts without a limit, as after a rejection (LPC-TS-018).
    let counter = request(&mut link);
    let id = requested(&mut link);
    link.advance(Duration::from_secs(10));
    assert!(cs_events(&mut link).contains(&CsEvent::LimitRequestWithdrawn(id)));
    assert_eq!(result(&mut link, counter), ErrorNumber::Timeout);
    assert_eq!(link.b.use_cases.pending_limits().count(), 0);
    assert_eq!(link.b.use_cases.state(), LpcState::UnlimitedControlled);
    let now = link.now;
    assert!(link.b.with(|spine, cs| cs.approve(spine, id, now)).is_err());

    // Only a few wait at once.
    let counters: Vec<u64> = (0..17).map(|_| request(&mut link)).collect();
    assert_eq!(link.b.use_cases.pending_limits().count(), 16);
    assert_eq!(result(&mut link, counters[16]), ErrorNumber::Overload);

    // The EG disconnects: nobody waits for the results any more.
    drop(cs_events(&mut link));
    let peer = link.b.peer;
    link.b.spine.disconnected(peer);
    link.run();
    let withdrawn = cs_events(&mut link)
        .into_iter()
        .filter(|event| matches!(event, CsEvent::LimitRequestWithdrawn(_)))
        .count();
    assert_eq!(withdrawn, 16);
    assert_eq!(link.b.use_cases.pending_limits().count(), 0);
}

#[test]
fn writes_without_a_recent_heartbeat_are_not_evaluated() {
    let mut link = Link::new(energy_guard(), heat_pump(config()));
    // The heartbeats after the one at the connection get lost.
    link.a.sending = false;
    link.advance(Duration::from_secs(61));
    link.a.sending = true;
    assert_eq!(
        write_limit(&mut link, limit(5_000.0, None)),
        ErrorNumber::CommandRejected
    );
    assert_eq!(link.b.use_cases.state(), LpcState::Init);

    // Failsafe values need control first (LPC-TS-037).
    let system = system(&link);
    let now = link.now;
    let counter = link
        .a
        .with(|spine, eg| eg.write_failsafe_limit(spine, &system, 1_000.0, now))
        .unwrap();
    link.run();
    assert_eq!(result(&mut link, counter), ErrorNumber::CommandRejected);
    // Unchanged: still the configured value.
    assert_eq!(Some(link.b.use_cases.failsafe_limit()), Some(4_200.0));
}

#[test]
fn invalid_values_are_refused() {
    let mut link = Link::new(
        energy_guard(),
        heat_pump(config_with(|config| {
            config.failsafe_duration_max = Duration::from_secs(6 * HOURS);
        })),
    );
    let system = system(&link);
    let now = link.now;
    // The EG checks the use case's ranges itself.
    let errors = link.a.with(|spine, eg| {
        [
            eg.write_limit(spine, &system, limit(-1.0, None), now),
            eg.write_failsafe_duration(spine, &system, Duration::from_secs(HOURS), now),
        ]
    });
    for error in errors {
        assert!(matches!(error, Err(LpcError::Invalid(_))));
    }
    // A failsafe duration above the CS's maximum is rejected, and the maximum
    // applies then (LPC-TS-016).
    assert_eq!(
        write_limit(&mut link, limit(5_000.0, None)),
        ErrorNumber::NoError
    );
    drop(cs_events(&mut link));
    let counter = link
        .a
        .with(|spine, eg| {
            eg.write_failsafe_duration(spine, &system, Duration::from_secs(10 * HOURS), now)
        })
        .unwrap();
    link.run();
    assert_eq!(result(&mut link, counter), ErrorNumber::CommandRejected);
    let six_hours = Duration::from_secs(6 * HOURS);
    assert_eq!(link.b.use_cases.failsafe_duration(), six_hours);
    assert!(cs_events(&mut link).contains(&CsEvent::FailsafeDurationChanged(six_hours)));
    assert_eq!(
        link.a.use_cases.failsafe_duration(&link.a.spine, &system),
        Some(six_hours)
    );
}

#[test]
fn energy_guard_notices_a_missing_heartbeat() {
    let mut link = Link::new(energy_guard(), heat_pump(config()));
    let system = system(&link);
    drop(link.a.take_events());
    link.b.sending = false;
    link.advance(Duration::from_secs(121));
    assert!(
        link.a
            .take_events()
            .contains(&UseCaseEvent::EgLpc(EgEvent::HeartbeatMissing(
                system.clone()
            )))
    );
    link.b.sending = true;
    link.advance(Duration::from_secs(30));
    assert!(
        link.a
            .take_events()
            .contains(&UseCaseEvent::EgLpc(EgEvent::HeartbeatResumed(system)))
    );
}

#[test]
fn configuration_is_checked() {
    let mut device = LocalDevice::new("d:_n:EEBUSRS_HP", None);
    device
        .add_entity(vec![1], LocalEntity::new(EntityTypeType::HeatPumpAppliance))
        .unwrap();
    let invalid = [
        CsLpcConfig::new(-1.0),
        config_with(|config| config.failsafe_duration = Duration::from_secs(HOURS)),
        config_with(|config| config.heartbeat_interval = Duration::from_secs(61)),
    ];
    for config in invalid {
        assert!(CsLpc::new(&mut device, &[1], config).is_err());
    }
    assert!(CsLpc::new(&mut device, &[2], config()).is_err());
}
