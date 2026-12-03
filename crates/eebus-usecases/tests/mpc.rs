//! Monitoring of Power Consumption between a Monitoring Appliance and a Monitored
//! Unit, and use cases sharing an entity.
#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::wildcard_enum_match_arm,
    reason = "tests panic to fail and pick the events they check"
)]

#[path = "support/link.rs"]
#[expect(dead_code, reason = "these tests need no timers")]
mod link;

use eebus_spine::model::{DeviceTypeType, EntityTypeType, FeatureTypeType, RoleType};
use eebus_spine::{LocalDevice, LocalEntity};
use eebus_usecases::lpc::{CsLpc, CsLpcConfig};
use eebus_usecases::mpc::{
    BetweenPhases, MaEvent, MaMpc, Measurand, Measurements, MpcError, MuMpc, MuMpcConfig, PerPhase,
    Phases,
};
use eebus_usecases::{RemoteEntityId, SetupError, UseCaseEvent};
use link::Link;

fn energy_manager() -> (LocalDevice, MaMpc) {
    let mut device = LocalDevice::new(
        "d:_n:EEBUSRS_CEM",
        Some(DeviceTypeType::EnergyManagementSystem),
    );
    device
        .add_entity(vec![1], LocalEntity::new(EntityTypeType::Cem))
        .unwrap();
    let ma = MaMpc::new(&mut device, &[1]).unwrap();
    (device, ma)
}

fn heat_pump(config: MuMpcConfig) -> (LocalDevice, MuMpc) {
    let mut device = LocalDevice::new(
        "d:_n:EEBUSRS_HP",
        Some(DeviceTypeType::HeatGenerationSystem),
    );
    device
        .add_entity(vec![1], LocalEntity::new(EntityTypeType::HeatPumpAppliance))
        .unwrap();
    let mu = MuMpc::new(&mut device, &[1], config).unwrap();
    (device, mu)
}

fn everything() -> MuMpcConfig {
    Measurand::ALL
        .into_iter()
        .fold(MuMpcConfig::new(Phases::Abc), MuMpcConfig::with)
}

fn per_phase(a: f64, b: f64, c: f64) -> PerPhase {
    PerPhase {
        a: Some(a),
        b: Some(b),
        c: Some(c),
    }
}

fn updates(link: &mut Link<MaMpc, MuMpc>) -> Vec<Vec<Measurand>> {
    link.a
        .take_events()
        .into_iter()
        .filter_map(|event| match event {
            UseCaseEvent::MaMpc(MaEvent::Updated { measurands, .. }) => Some(measurands),
            _ => None,
        })
        .collect()
}

#[test]
fn monitoring_appliance_follows_the_values() {
    let mut link = Link::new(energy_manager(), heat_pump(everything()));
    let unit: RemoteEntityId = link.a.use_cases.monitored_units().next().unwrap().clone();
    assert!(
        link.a
            .take_events()
            .contains(&UseCaseEvent::MaMpc(MaEvent::Connected(unit.clone())))
    );
    assert_eq!(
        link.a.use_cases.scenarios(&unit),
        Some(&[1, 2, 3, 4, 5][..])
    );
    assert_eq!(link.a.use_cases.power(&link.a.spine, &unit), None);

    let values = Measurements {
        power: Some(3_000.0),
        power_per_phase: per_phase(1_000.0, 1_100.0, 900.0),
        energy_consumed: Some(12_345.6),
        energy_produced: Some(0.0),
        current_per_phase: per_phase(4.3, 4.8, 3.9),
        voltage_per_phase: per_phase(230.1, 229.8, 231.0),
        voltage_between_phases: BetweenPhases {
            ab: Some(400.0),
            bc: Some(399.5),
            ca: Some(401.0),
        },
        frequency: Some(50.01),
    };
    link.b.with(|spine, mu| mu.update(spine, &values)).unwrap();
    link.run();
    assert_eq!(updates(&mut link), vec![Measurand::ALL.to_vec()]);

    let ma = &link.a.use_cases;
    let spine = &link.a.spine;
    assert_eq!(ma.power(spine, &unit), Some(3_000.0));
    assert_eq!(ma.power_per_phase(spine, &unit), values.power_per_phase);
    assert_eq!(ma.energy_consumed(spine, &unit), Some(12_345.6));
    assert_eq!(ma.energy_produced(spine, &unit), Some(0.0));
    assert_eq!(ma.current_per_phase(spine, &unit), values.current_per_phase);
    assert_eq!(ma.voltage_per_phase(spine, &unit), values.voltage_per_phase);
    assert_eq!(
        ma.voltage_between_phases(spine, &unit),
        values.voltage_between_phases
    );
    assert_eq!(ma.frequency(spine, &unit), Some(50.01));

    // Only the power changes; the rest stays.
    let power = Measurements {
        power: Some(2_500.0),
        ..Measurements::default()
    };
    link.b.with(|spine, mu| mu.update(spine, &power)).unwrap();
    link.run();
    assert_eq!(updates(&mut link), vec![Measurand::ALL.to_vec()]);
    assert_eq!(link.a.use_cases.power(&link.a.spine, &unit), Some(2_500.0));
    assert_eq!(
        link.a.use_cases.frequency(&link.a.spine, &unit),
        Some(50.01)
    );
}

#[test]
fn unit_reports_only_its_measurands() {
    let config = MuMpcConfig::new(Phases::A).with(Measurand::CurrentPerPhase);
    let mut link = Link::new(energy_manager(), heat_pump(config));
    let unit = link.a.use_cases.monitored_units().next().unwrap().clone();
    assert_eq!(link.a.use_cases.scenarios(&unit), Some(&[1, 3][..]));

    // Phase B is not connected; the frequency is not reported.
    let wrong = [
        Measurements {
            current_per_phase: per_phase(1.0, 2.0, 3.0),
            ..Measurements::default()
        },
        Measurements {
            frequency: Some(50.0),
            ..Measurements::default()
        },
    ];
    for values in wrong {
        assert!(matches!(
            link.b.with(|spine, mu| mu.update(spine, &values)),
            Err(MpcError::NotReported(_))
        ));
    }
    let values = Measurements {
        power: Some(-1_500.0),
        current_per_phase: PerPhase {
            a: Some(-6.5),
            ..PerPhase::default()
        },
        ..Measurements::default()
    };
    link.b.with(|spine, mu| mu.update(spine, &values)).unwrap();
    link.run();
    let ma = &link.a.use_cases;
    assert_eq!(ma.power(&link.a.spine, &unit), Some(-1_500.0));
    assert_eq!(
        ma.current_per_phase(&link.a.spine, &unit),
        values.current_per_phase
    );

    // Voltages between phases need two phases.
    let mut device = LocalDevice::new("d:_n:EEBUSRS_X", None);
    device
        .add_entity(vec![1], LocalEntity::new(EntityTypeType::Generic))
        .unwrap();
    let config = MuMpcConfig::new(Phases::A).with(Measurand::VoltageBetweenPhases);
    assert!(matches!(
        MuMpc::new(&mut device, &[1], config),
        Err(SetupError::Invalid(_))
    ));
}

#[test]
fn use_cases_share_the_features_of_an_entity() {
    let mut device = LocalDevice::new(
        "d:_n:EEBUSRS_HP",
        Some(DeviceTypeType::HeatGenerationSystem),
    );
    device
        .add_entity(vec![1], LocalEntity::new(EntityTypeType::HeatPumpAppliance))
        .unwrap();
    let lpc = CsLpc::new(&mut device, &[1], CsLpcConfig::new(4_200.0)).unwrap();
    let mpc = MuMpc::new(&mut device, &[1], MuMpcConfig::new(Phases::Abc)).unwrap();
    let entity = device.entity(&[1]).unwrap();
    let servers = |feature_type: FeatureTypeType| {
        entity
            .features
            .values()
            .filter(|feature| {
                feature.feature_type == feature_type && feature.role == RoleType::Server
            })
            .count()
    };
    assert_eq!(servers(FeatureTypeType::ElectricalConnection), 1);
    assert_eq!(servers(FeatureTypeType::DeviceDiagnosis), 1);
    // Both use cases are announced for the entity.
    let names: Vec<_> = device
        .use_cases
        .iter()
        .flat_map(|information| &information.use_case_support)
        .filter_map(|support| support.use_case_name.as_deref())
        .collect();
    assert_eq!(
        names,
        [
            "limitationOfPowerConsumption",
            "monitoringOfPowerConsumption"
        ]
    );

    // A Monitoring Appliance reads the unit next to the LPC data.
    let mut link = Link::new(energy_manager(), (device, (lpc, mpc)));
    let unit = link.a.use_cases.monitored_units().next().unwrap().clone();
    link.b
        .with(|spine, (_, mpc)| {
            mpc.update(
                spine,
                &Measurements {
                    power: Some(800.0),
                    ..Measurements::default()
                },
            )
        })
        .unwrap();
    link.run();
    assert_eq!(link.a.use_cases.power(&link.a.spine, &unit), Some(800.0));
}
