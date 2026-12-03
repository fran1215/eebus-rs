//! A SHIP node for trying the transport against other implementations, e.g. eebus-go.
//!
//! ```sh
//! cargo run -p eebus-ship-tokio --example ship_node -- <port> <state-dir> [<trusted SKI>...]
//! ```
//!
//! The node keeps its certificate in `<state-dir>` (created on first start), announces
//! itself via mDNS, and connects to the trusted nodes it finds (and they to it). Every
//! node and SHIP event is printed.
#![expect(clippy::print_stdout, reason = "the example reports to the terminal")]

use core::error::Error;
use std::fs;
use std::path::Path;

use eebus_ship::Ski;
use eebus_ship::connection::Event;
use eebus_ship_tokio::{Identity, NodeConfig, NodeEvent, ShipNode};

const USAGE: &str = "usage: ship_node <port> <state-dir> [<trusted SKI>...]";

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args().skip(1);
    let port: u16 = args.next().ok_or(USAGE)?.parse()?;
    let state_dir = args.next().ok_or(USAGE)?;
    let trusted = args
        .map(|ski| ski.parse())
        .collect::<Result<Vec<Ski>, _>>()?;

    let identity = load_or_generate(Path::new(&state_dir))?;
    let ski = identity.ski();
    let ship_id = format!("EEBUSRS-EXAMPLE-{}", &ski.to_string()[..8]);
    let instance = format!("eebus-rs example {}", &ski.to_string()[..8]);
    let mut config = NodeConfig::new(identity, ship_id.clone(), instance);
    config.listen.set_port(port);
    if let Some(mdns) = &mut config.mdns {
        mdns.brand = Some("eebus-rs".to_owned());
        mdns.device_type = Some("Example".to_owned());
    }

    let mut node = ShipNode::start(config).await?;
    println!("SKI {}", ski.to_user_string());
    println!("SHIP ID {ship_id}, listening on {}", node.local_addr());
    for peer in trusted {
        node.register(peer);
    }

    while let Some(event) = node.next_event().await {
        #[expect(
            clippy::wildcard_enum_match_arm,
            reason = "other events are printed as they are"
        )]
        match event {
            NodeEvent::Discovered(found) => println!(
                "discovered {} ({}) at {}:{}{}",
                found.txt.id,
                found.txt.ski.to_user_string(),
                found.host,
                found.port,
                found.txt.path
            ),
            NodeEvent::Connected {
                mut connection,
                trust,
            } => {
                println!(
                    "{:?} connection with {} ({}), trust: {trust:?}",
                    connection.role(),
                    connection.peer_ski().to_user_string(),
                    connection.peer_addr(),
                );
                tokio::spawn(async move {
                    while let Some(event) = connection.next_event().await {
                        if let Event::Data(data) = &event {
                            let payload = serde_json::to_string(&data.payload).unwrap_or_default();
                            println!("data ({}): {payload}", data.header.protocol_id);
                        } else {
                            println!("{event:?}");
                        }
                    }
                });
            }
            NodeEvent::Lost(name) => println!("lost {}", name.as_str()),
            NodeEvent::Registered(peer) => println!("registered {}", peer.to_user_string()),
            NodeEvent::RemovedByPeer(peer) => println!("removed by {}", peer.to_user_string()),
            NodeEvent::Renamed(rename) => {
                println!("renamed {} to {}", rename.original, rename.new);
            }
            event => println!("{event:?}"),
        }
    }
    Ok(())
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
