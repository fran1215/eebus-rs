//! An EEBUS node (SHIP + SPINE) for trying the stack against other implementations,
//! e.g. eebus-go.
//!
//! ```sh
//! cargo run -p eebus-tokio --example eebus_node -- <port> <state-dir> [<trusted SKI>...]
//! ```
//!
//! The node is an energy management system with a few client features. It prints what
//! it learns about the devices it connects to: their entities and features, their use
//! cases, and every SPINE message.
#![expect(clippy::print_stdout, reason = "the example reports to the terminal")]

use core::error::Error;
use std::fs;
use std::path::Path;

use eebus_ship::Ski;
use eebus_ship_tokio::{Identity, NodeConfig, NodeEvent};
use eebus_spine::model::{DeviceTypeType, EntityTypeType, FeatureTypeType, RoleType};
use eebus_spine::{Event, LocalDevice, LocalEntity, LocalFeature, RemoteDevice, SpineConfig};
use eebus_tokio::{EebusConfig, EebusEvent, EebusNode};

const USAGE: &str = "usage: eebus_node <port> <state-dir> [<trusted SKI>...]";

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args().skip(1);
    let port: u16 = args.next().ok_or(USAGE)?.parse()?;
    let state_dir = args.next().ok_or(USAGE)?;
    let trusted = args
        .map(|ski| ski.parse())
        .collect::<Result<Vec<Ski>, _>>()?;

    let identity = load_or_generate(Path::new(&state_dir))?;
    let short = identity.ski().to_string()[..8].to_owned();
    let mut ship = NodeConfig::new(
        identity,
        format!("EEBUSRS-EXAMPLE-{short}"),
        format!("eebus-rs example {short}"),
    );
    ship.listen.set_port(port);

    let mut device = LocalDevice::new(
        format!("d:_n:EEBUSRS_{short}"),
        Some(DeviceTypeType::EnergyManagementSystem),
    );
    let mut cem = LocalEntity::new(EntityTypeType::Cem);
    for (address, feature_type) in [
        (1, FeatureTypeType::DeviceClassification),
        (2, FeatureTypeType::DeviceDiagnosis),
        (3, FeatureTypeType::Measurement),
        (4, FeatureTypeType::LoadControl),
    ] {
        cem = cem.with_feature(address, LocalFeature::new(feature_type, RoleType::Client));
    }
    device.add_entity(vec![1], cem)?;

    let mut node = EebusNode::start(EebusConfig {
        ship,
        device,
        spine: SpineConfig::default(),
    })
    .await?;
    println!(
        "SKI {} on {}",
        node.ski().to_user_string(),
        node.local_addr()
    );
    for peer in trusted {
        node.register(peer);
    }

    let mut seen = std::collections::HashSet::new();
    while let Some(event) = node.next_event().await {
        #[expect(
            clippy::wildcard_enum_match_arm,
            reason = "the example ignores the other events"
        )]
        match event {
            EebusEvent::Connected { ski, remote, .. } => {
                println!("SPINE started with {} as {remote}", ski.to_user_string());
            }
            EebusEvent::Disconnected { ski, .. } => {
                println!("disconnected from {}", ski.to_user_string());
            }
            EebusEvent::Spine(Event::Discovered(remote)) => {
                if let Ok(Some(device)) = node
                    .spine(move |spine, _| spine.remote(remote).cloned())
                    .await
                {
                    print_device(&device);
                }
            }
            EebusEvent::Spine(Event::UseCases(remote)) => {
                if let Ok(Some(device)) = node
                    .spine(move |spine, _| spine.remote(remote).cloned())
                    .await
                {
                    for actor in &device.use_cases {
                        let names: Vec<_> = actor
                            .use_case_support
                            .iter()
                            .filter_map(|support| support.use_case_name.as_deref())
                            .collect();
                        println!("  use cases of {:?}: {}", actor.actor, names.join(", "));
                    }
                }
            }
            EebusEvent::Spine(event) => println!("SPINE {event:?}"),
            // mDNS reports a node again for every address it learns.
            EebusEvent::Ship(NodeEvent::Discovered(found)) if seen.insert(found.txt.ski) => {
                println!(
                    "discovered {} ({})",
                    found.txt.id,
                    found.txt.ski.to_user_string()
                );
            }
            // SHIP details (PIN states, mDNS renames, ...) are not shown.
            _ => {}
        }
    }
    Ok(())
}

fn print_device(device: &RemoteDevice) {
    println!(
        "discovered device {} ({:?})",
        device.address.as_deref().unwrap_or("?"),
        device.device_type
    );
    for (address, entity) in &device.entities {
        println!("  entity {address:?}: {:?}", entity.entity_type);
        for (feature, remote) in &entity.features {
            println!(
                "    feature {feature}: {:?} {:?}, {} functions",
                remote.feature_type,
                remote.role,
                remote.functions.len()
            );
        }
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
