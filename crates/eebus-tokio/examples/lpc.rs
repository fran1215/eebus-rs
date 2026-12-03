//! Limitation and monitoring of power consumption (LPC, MPC) over SHIP, for trying
//! the use cases against other implementations, e.g. eebus-go's `hems` (a
//! Controllable System) and `controlbox` (an Energy Guard).
//!
//! ```sh
//! cargo run -p eebus-tokio --example lpc -- eg <port> <state-dir> [<trusted SKI>...]
//! cargo run -p eebus-tokio --example lpc -- cs <port> <state-dir> [<trusted SKI>...]
//! ```
//!
//! - `eg`: a control box, Energy Guard and Monitoring Appliance. It limits every
//!   Controllable System it finds to 4 kW for two minutes, sets its failsafe values,
//!   and prints what the systems report.
//! - `cs`: a heat pump, Controllable System and Monitored Unit. It accepts limits,
//!   prints its LPC state and reports a made-up power every 10 seconds.
#![expect(clippy::print_stdout, reason = "the example reports to the terminal")]

use core::error::Error;
use core::time::Duration;
use std::collections::HashSet;
use std::fs;
use std::path::Path;

use eebus_ship::Ski;
use eebus_ship_tokio::{Identity, NodeConfig, NodeEvent};
use eebus_spine::model::{DeviceTypeType, EntityTypeType};
use eebus_spine::{LocalDevice, LocalEntity, SpineConfig};
use eebus_tokio::{EebusConfig, EebusEvent, EebusNode};
use eebus_usecases::UseCaseEvent;
use eebus_usecases::lpc::{CsEvent, CsLpc, CsLpcConfig, EgEvent, EgLpc, EgLpcConfig, LoadLimit};
use eebus_usecases::mpc::{
    BetweenPhases, MaEvent, MaMpc, Measurand, Measurements, MuMpc, MuMpcConfig, PerPhase, Phases,
};

const USAGE: &str = "usage: lpc <eg|cs> <port> <state-dir> [<trusted SKI>...]";

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args().skip(1);
    let role = args.next().ok_or(USAGE)?;
    let port: u16 = args.next().ok_or(USAGE)?.parse()?;
    let state_dir = args.next().ok_or(USAGE)?;
    let trusted = args
        .map(|ski| ski.parse())
        .collect::<Result<Vec<Ski>, _>>()?;

    let identity = load_or_generate(Path::new(&state_dir))?;
    let short = identity.ski().to_string()[..8].to_owned();
    let mut ship = NodeConfig::new(
        identity,
        format!("EEBUSRS-LPC-{short}"),
        format!("eebus-rs {role} {short}"),
    );
    ship.listen.set_port(port);
    let address = format!("d:_n:EEBUSRS_{short}");
    match role.as_str() {
        "eg" => energy_guard(ship, &address, trusted).await,
        "cs" => controllable_system(ship, &address, trusted).await,
        _ => Err(USAGE.into()),
    }
}

async fn energy_guard(
    ship: NodeConfig,
    address: &str,
    trusted: Vec<Ski>,
) -> Result<(), Box<dyn Error>> {
    let mut device = LocalDevice::new(address, Some(DeviceTypeType::ElectricitySupplySystem));
    device.add_entity(vec![1], LocalEntity::new(EntityTypeType::GridGuard))?;
    let eg = EgLpc::new(&mut device, &[1], &EgLpcConfig::default())?;
    let ma = MaMpc::new(&mut device, &[1])?;
    let mut node = start(ship, device, (eg, ma), trusted).await?;
    let mut limited = HashSet::new();
    let mut with_failsafe = HashSet::new();
    let mut seen = HashSet::new();
    while let Some(event) = node.next_event().await {
        #[expect(
            clippy::wildcard_enum_match_arm,
            reason = "the other events are only printed"
        )]
        match event {
            EebusEvent::UseCase(UseCaseEvent::EgLpc(event)) => {
                println!("EG {event:?}");
                let (EgEvent::LimitUpdated(system) | EgEvent::FailsafeUpdated(system)) = event
                else {
                    continue;
                };
                // Each write once, as soon as the data it needs has arrived. Failsafe
                // values follow the limit: a CS accepts them only under control.
                let (limit_due, failsafe_due) =
                    (!limited.contains(&system), !with_failsafe.contains(&system));
                let target = system.clone();
                let (report, limit_sent, failsafe_sent) = node
                    .use_cases(move |spine, (eg, _), now| {
                        let system = target;
                        let mut report = format!(
                            "  limit {:?}, failsafe {:?} W for {:?}, nominal max {:?} W",
                            eg.limit(spine, &system),
                            eg.failsafe_limit(spine, &system),
                            eg.failsafe_duration(spine, &system),
                            eg.nominal_max(spine, &system),
                        );
                        let mut limit_sent = !limit_due;
                        if limit_due {
                            let limit = LoadLimit {
                                value: 4_000.0,
                                active: true,
                                duration: Some(Duration::from_secs(120)),
                            };
                            let result = eg.write_limit(spine, &system, limit, now);
                            limit_sent = result.is_ok();
                            report = format!("{report}\n  writing 4 kW for 2 minutes: {result:?}");
                        }
                        let mut failsafe_sent = !failsafe_due;
                        if failsafe_due && limit_sent {
                            let results = [
                                eg.write_failsafe_limit(spine, &system, 3_800.0, now),
                                eg.write_failsafe_duration(
                                    spine,
                                    &system,
                                    Duration::from_secs(2 * 3_600),
                                    now,
                                ),
                            ];
                            failsafe_sent = results.iter().all(Result::is_ok);
                            report = format!(
                                "{report}\n  writing failsafe 3.8 kW for 2 hours: {results:?}"
                            );
                        }
                        (report, limit_sent, failsafe_sent)
                    })
                    .await?;
                if limit_sent {
                    limited.insert(system.clone());
                }
                if failsafe_sent {
                    with_failsafe.insert(system);
                }
                println!("{report}");
            }
            EebusEvent::UseCase(UseCaseEvent::MaMpc(MaEvent::Updated { unit, measurands })) => {
                let values = node
                    .use_cases(move |spine, (_, ma), _| {
                        (ma.power(spine, &unit), ma.energy_consumed(spine, &unit))
                    })
                    .await?;
                println!("MA {measurands:?}: power, energy consumed {values:?}");
            }
            event => report(&event, &mut seen),
        }
    }
    Ok(())
}

async fn controllable_system(
    ship: NodeConfig,
    address: &str,
    trusted: Vec<Ski>,
) -> Result<(), Box<dyn Error>> {
    let mut device = LocalDevice::new(address, Some(DeviceTypeType::HeatGenerationSystem));
    device.add_entity(vec![1], LocalEntity::new(EntityTypeType::HeatPumpAppliance))?;
    let cs = CsLpc::new(
        &mut device,
        &[1],
        CsLpcConfig {
            nominal_max: Some(9_000.0),
            ..CsLpcConfig::new(4_200.0)
        },
    )?;
    let all = Measurand::ALL
        .into_iter()
        .fold(MuMpcConfig::new(Phases::Abc), MuMpcConfig::with);
    let mu = MuMpc::new(&mut device, &[1], all)?;
    let mut node = start(ship, device, (cs, mu), trusted).await?;
    let mut tick = tokio::time::interval(Duration::from_secs(10));
    let mut seen = HashSet::new();
    let mut energy = 0.0;
    loop {
        tokio::select! {
            event = node.next_event() => match event {
                Some(EebusEvent::UseCase(UseCaseEvent::CsLpc(event))) => {
                    if let CsEvent::StateChanged { state, power_limit } = &event {
                        println!("CS state {state:?}, keep below {power_limit:?} W");
                    } else {
                        println!("CS {event:?}");
                    }
                }
                Some(event) => report(&event, &mut seen),
                None => return Ok(()),
            },
            _ = tick.tick() => {
                // A made-up consumption below the limit.
                let limit = node.use_cases(|_, (cs, _), _| cs.power_limit()).await?;
                let power = limit.unwrap_or(6_000.0).min(6_000.0) * 0.9;
                energy += power / 360.0;
                let phase = power / 3.0;
                let values = Measurements {
                    power: Some(power),
                    power_per_phase: PerPhase { a: Some(phase), b: Some(phase), c: Some(phase) },
                    energy_consumed: Some(energy),
                    energy_produced: Some(0.0),
                    current_per_phase: PerPhase {
                        a: Some(phase / 230.0),
                        b: Some(phase / 230.0),
                        c: Some(phase / 230.0),
                    },
                    voltage_per_phase: PerPhase { a: Some(230.0), b: Some(231.0), c: Some(229.0) },
                    voltage_between_phases: BetweenPhases {
                        ab: Some(400.0),
                        bc: Some(401.0),
                        ca: Some(399.0),
                    },
                    frequency: Some(50.0),
                };
                node.use_cases(move |spine, (_, mu), _| mu.update(spine, &values)).await??;
            }
        }
    }
}

async fn start<U>(
    ship: NodeConfig,
    device: LocalDevice,
    use_cases: U,
    trusted: Vec<Ski>,
) -> Result<EebusNode<U>, Box<dyn Error>>
where
    U: eebus_usecases::UseCase<Event = UseCaseEvent> + Send + 'static,
{
    let node = EebusNode::with_use_cases(
        EebusConfig {
            ship,
            device,
            spine: SpineConfig::default(),
        },
        use_cases,
    )
    .await?;
    println!(
        "SKI {} on {}",
        node.ski().to_user_string(),
        node.local_addr()
    );
    for peer in trusted {
        node.register(peer);
    }
    Ok(node)
}

/// Prints connections, discoveries (once per node; mDNS repeats them for every
/// address) and SPINE results; the rest is left out.
fn report(event: &EebusEvent<UseCaseEvent>, seen: &mut HashSet<Ski>) {
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "the example shows a few events"
    )]
    match event {
        EebusEvent::Connected { ski, .. } => {
            println!("SPINE started with {}", ski.to_user_string());
        }
        EebusEvent::Disconnected { ski, .. } => {
            println!("disconnected from {}", ski.to_user_string());
        }
        EebusEvent::Ship(NodeEvent::Discovered(found)) if seen.insert(found.txt.ski) => {
            println!(
                "discovered {} ({})",
                found.txt.id,
                found.txt.ski.to_user_string()
            );
        }
        EebusEvent::Spine(eebus_spine::Event::Result {
            request,
            error,
            description,
            ..
        }) => {
            println!("result of {request}: {error:?} {description:?}");
        }
        _ => {}
    }
}

/// Loads the identity from `dir`, or creates and stores a new one.
fn load_or_generate(dir: &Path) -> Result<Identity, Box<dyn Error>> {
    let (certificate, key) = (dir.join("cert.pem"), dir.join("key.pem"));
    if certificate.exists() {
        return Ok(Identity::from_pem(
            &fs::read(certificate)?,
            &fs::read(key)?,
        )?);
    }
    fs::create_dir_all(dir)?;
    let identity = Identity::generate("eebus-rs example")?;
    fs::write(certificate, identity.certificate_pem()?)?;
    fs::write(key, identity.private_key_pem()?)?;
    Ok(identity)
}
