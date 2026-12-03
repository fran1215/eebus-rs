//! Use cases over SHIP: an Energy Guard limits a heat pump that reports its power.
#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::wildcard_enum_match_arm,
    reason = "test helpers panic to fail the test, and pick the events they wait for"
)]

use core::net::{IpAddr, Ipv4Addr};
use core::time::Duration;

use eebus_ship::peers::Endpoint;
use eebus_ship_tokio::{Identity, NodeConfig};
use eebus_spine::model::{DeviceTypeType, EntityTypeType};
use eebus_spine::{LocalDevice, LocalEntity, SpineConfig};
use eebus_tokio::{EebusConfig, EebusEvent, EebusNode};
use eebus_usecases::lpc::{
    CsEvent, CsLpc, CsLpcConfig, EgEvent, EgLpc, EgLpcConfig, LoadLimit, LpcState,
};
use eebus_usecases::mpc::{MaEvent, MaMpc, Measurand, Measurements, MuMpc, MuMpcConfig, Phases};
use eebus_usecases::{UseCase, UseCaseEvent};
use tokio::time::timeout;

const WAIT: Duration = Duration::from_secs(10);

fn config(address: &str, device: LocalDevice) -> EebusConfig {
    let identity = Identity::generate("test").unwrap();
    EebusConfig {
        ship: NodeConfig {
            listen: "127.0.0.1:0".parse().unwrap(),
            mdns: None,
            ..NodeConfig::new(identity, address.replace(':', "-"), "test")
        },
        device,
        spine: SpineConfig::default(),
    }
}

async fn until<U, T>(
    node: &mut EebusNode<U>,
    mut wanted: impl FnMut(EebusEvent<UseCaseEvent>) -> Option<T>,
) -> T
where
    U: UseCase<Event = UseCaseEvent>,
{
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

#[tokio::test]
async fn energy_guard_limits_and_monitors_a_heat_pump() {
    // The control box: Energy Guard and Monitoring Appliance.
    let address = "d:_n:TEST_EG";
    let mut device = LocalDevice::new(address, Some(DeviceTypeType::ElectricitySupplySystem));
    device
        .add_entity(vec![1], LocalEntity::new(EntityTypeType::GridGuard))
        .unwrap();
    let eg = EgLpc::new(&mut device, &[1], &EgLpcConfig::default()).unwrap();
    let ma = MaMpc::new(&mut device, &[1]).unwrap();
    let mut control_box = EebusNode::with_use_cases(config(address, device), (eg, ma))
        .await
        .unwrap();

    // The heat pump: Controllable System and Monitored Unit.
    let address = "d:_n:TEST_HP";
    let mut device = LocalDevice::new(address, Some(DeviceTypeType::HeatGenerationSystem));
    device
        .add_entity(vec![1], LocalEntity::new(EntityTypeType::HeatPumpAppliance))
        .unwrap();
    let cs = CsLpc::new(&mut device, &[1], CsLpcConfig::new(4_200.0)).unwrap();
    let mu = MuMpc::new(
        &mut device,
        &[1],
        MuMpcConfig::new(Phases::Abc).with(Measurand::EnergyConsumed),
    )
    .unwrap();
    let mut heat_pump = EebusNode::with_use_cases(config(address, device), (cs, mu))
        .await
        .unwrap();

    control_box.register(heat_pump.ski());
    heat_pump.register(control_box.ski());
    control_box.set_endpoint(
        heat_pump.ski(),
        Endpoint {
            host: "localhost".to_owned(),
            port: heat_pump.local_addr().port(),
            addresses: vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
            path: "/ship/".to_owned(),
        },
    );

    // The EG has the CS's limit once SHIP, SPINE discovery and the reads are done.
    let system = until(&mut control_box, |event| match event {
        EebusEvent::UseCase(UseCaseEvent::EgLpc(EgEvent::LimitUpdated(system))) => Some(system),
        _ => None,
    })
    .await;
    let target = system.clone();
    control_box
        .use_cases(move |spine, (eg, _), now| {
            let limit = LoadLimit {
                value: 5_000.0,
                active: true,
                duration: None,
            };
            eg.write_limit(spine, &target, limit, now)
        })
        .await
        .unwrap()
        .unwrap();
    until(&mut heat_pump, |event| match event {
        EebusEvent::UseCase(UseCaseEvent::CsLpc(CsEvent::StateChanged {
            state: LpcState::Limited,
            power_limit,
        })) => power_limit,
        _ => None,
    })
    .await;

    // The heat pump reports its power to the Monitoring Appliance.
    let unit = control_box
        .use_cases(|_, (_, ma), _| ma.monitored_units().next().cloned())
        .await
        .unwrap()
        .expect("the heat pump is a Monitored Unit");
    heat_pump
        .use_cases(|spine, (_, mu), _| {
            mu.update(
                spine,
                &Measurements {
                    power: Some(4_800.0),
                    energy_consumed: Some(1_234.5),
                    ..Measurements::default()
                },
            )
        })
        .await
        .unwrap()
        .unwrap();
    until(&mut control_box, |event| match event {
        EebusEvent::UseCase(UseCaseEvent::MaMpc(MaEvent::Updated { .. })) => Some(()),
        _ => None,
    })
    .await;
    let (power, energy) = control_box
        .use_cases(move |spine, (_, ma), _| {
            (ma.power(spine, &unit), ma.energy_consumed(spine, &unit))
        })
        .await
        .unwrap();
    assert_eq!(power, Some(4_800.0));
    assert_eq!(energy, Some(1_234.5));
}
