//! SHIP Pairing Service ("comfort pairing") between two nodes, for trying it against
//! other implementations, e.g. NIBE's openeebus.
//!
//! ```sh
//! # devA, the node asked to trust: prints its QR code and accepts one request.
//! cargo run -p eebus-ship-tokio --example pairing -- listen <port> <state-dir>
//! # devZ, the node that asks for trust, with the QR code of devA:
//! cargo run -p eebus-ship-tokio --example pairing -- announce <port> <state-dir> '<QR code>'
//! # ... or with devA's SHIP ID, certificate fingerprint and secret:
//! cargo run -p eebus-ship-tokio --example pairing -- announce <port> <state-dir> <ship-id> <fingerprint> <secret>
//! ```
//!
//! Each node keeps its certificate in `<state-dir>`; devA also its secret. Both
//! announce themselves via mDNS; no SKI has to be entered. Node and SHIP events are
//! printed.
#![expect(clippy::print_stdout, reason = "the example reports to the terminal")]

#[path = "support/state.rs"]
mod state;
#[path = "support/terminal.rs"]
mod terminal;

use core::error::Error;
use std::path::Path;

use eebus_ship::connection::Event;
use eebus_ship::pairing::{Curve, PairingTarget, QrCode};
use eebus_ship_tokio::{NodeConfig, NodeEvent, PairingConfig, ShipNode};

const USAGE: &str = "usage: pairing listen <port> <state-dir>\n       \
    pairing announce <port> <state-dir> <QR code>\n       \
    pairing announce <port> <state-dir> <ship-id> <fingerprint> <secret>";

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [mode, port, state_dir, rest @ ..] = args.as_slice() else {
        return Err(USAGE.into());
    };
    let port: u16 = port.parse()?;
    let dir = Path::new(state_dir);
    let identity = state::identity(dir)?;
    let short = identity.ski().to_string()[..8].to_owned();
    let ship_id = state::ship_id(&identity);
    let mut config = NodeConfig::new(
        identity,
        ship_id.clone(),
        format!("eebus-rs {mode} {short}"),
    );
    config.listen.set_port(port);

    let node = match (mode.as_str(), rest) {
        ("listen", []) => {
            let secret = state::secret(dir)?;
            config.pairing = PairingConfig {
                secret: Some(secret.clone()),
                ..PairingConfig::default()
            };
            let node = ShipNode::start(config).await?;
            let qr = QrCode {
                ship_id: Some(ship_id.clone()),
                fingerprints: vec![(Curve::Secp256r1, node.fingerprint())],
                secret: Some(secret.clone()),
                ..QrCode::new(node.ski())
            };
            println!("SHIP ID:     {ship_id}");
            println!("SKI:         {}", node.ski().to_user_string());
            println!("Fingerprint: {}", node.fingerprint());
            println!("Secret:      {}", secret.to_hex());
            let text = qr.encode()?;
            println!("QR code:     {text}");
            print!("{}", terminal::draw(&terminal::encode(&text)?));
            node
        }
        ("announce", [qr]) => {
            let target = qr
                .parse::<QrCode>()?
                .pairing_target()
                .ok_or("the QR code has no SHIP ID, fingerprint or secret")?;
            announce(config, target).await?
        }
        ("announce", [target_id, fingerprint, secret]) => {
            let target = PairingTarget {
                ship_id: target_id.clone(),
                fingerprint: fingerprint.parse()?,
                secret: secret.parse()?,
                ski: None,
            };
            announce(config, target).await?
        }
        _ => return Err(USAGE.into()),
    };
    println!(
        "SKI {} on {}",
        node.ski().to_user_string(),
        node.local_addr()
    );
    run(node).await;
    Ok(())
}

async fn announce(config: NodeConfig, target: PairingTarget) -> Result<ShipNode, Box<dyn Error>> {
    let node = ShipNode::start(config).await?;
    let request = node.pair_with(target)?;
    println!("announcing a request for {}", request.for_id);
    println!("  nonce:  {}", request.nonce);
    println!("  digest: {}", request.digest);
    Ok(node)
}

async fn run(mut node: ShipNode) {
    while let Some(event) = node.next_event().await {
        #[expect(
            clippy::wildcard_enum_match_arm,
            reason = "other events are printed as they are"
        )]
        match event {
            // mDNS reports nodes again for every address; not shown.
            NodeEvent::Discovered(_) | NodeEvent::Lost(_) => {}
            NodeEvent::Connected {
                mut connection,
                trust,
            } => {
                println!(
                    "{:?} connection with {}, trust: {trust:?}",
                    connection.role(),
                    connection.peer_ski().to_user_string(),
                );
                tokio::spawn(async move {
                    while let Some(event) = connection.next_event().await {
                        match event {
                            Event::Data(data) => {
                                println!("data ({} bytes)", data.payload.to_string().len());
                            }
                            event => println!("  {event:?}"),
                        }
                    }
                });
            }
            event => println!("{event:?}"),
        }
    }
}
