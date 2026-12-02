//! A SHIP node for trying the transport against other implementations, e.g. eebus-go.
//!
//! ```sh
//! cargo run -p eebus-ship-tokio --example ship_node -- <port> <state-dir> [--connect] [<trusted SKI>...]
//! ```
//!
//! The node keeps its certificate in `<state-dir>` (created on first start), announces
//! itself via mDNS and accepts SHIP connections; peers whose SKI is given are trusted.
//! With `--connect` it also connects to trusted nodes it discovers. Every SHIP event
//! is printed.
#![expect(
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "the example reports to the terminal"
)]

extern crate alloc;

use alloc::sync::Arc;
use core::error::Error;
use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::sync::{Mutex, PoisonError};

use eebus_ship::Ski;
use eebus_ship::connection::{Config, Event};
use eebus_ship::discovery::TxtRecord;
use eebus_ship_tokio::{
    Announcement, Discovery, DiscoveryEvent, Identity, PendingConnection, ShipConnector,
    ShipListener,
};

const USAGE: &str = "usage: ship_node <port> <state-dir> [--connect] [<trusted SKI>...]";

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args().skip(1);
    let port: u16 = args.next().ok_or(USAGE)?.parse()?;
    let state_dir = args.next().ok_or(USAGE)?;
    let (mut connect, mut trusted) = (false, HashSet::new());
    for arg in args {
        if arg == "--connect" {
            connect = true;
        } else {
            trusted.insert(arg.parse::<Ski>()?);
        }
    }

    let identity = load_or_generate(Path::new(&state_dir))?;
    let ski = identity.ski();
    let ship_id = format!("EEBUSRS-EXAMPLE-{}", &ski.to_string()[..8]);
    println!("SKI {}", ski.to_user_string());
    println!("SHIP ID {ship_id}, listening on port {port}");

    let listener = ShipListener::bind(("0.0.0.0", port), &identity).await?;
    let discovery = Discovery::new()?;
    discovery.announce(&Announcement {
        instance: format!("eebus-rs example {}", &ski.to_string()[..8]),
        host: ship_id.clone(),
        port,
        txt: TxtRecord {
            id: ship_id.clone(),
            path: "/ship/".to_owned(),
            ski,
            register: false,
            brand: Some("eebus-rs".to_owned()),
            device_type: Some("Example".to_owned()),
            model: None,
        },
    })?;

    let node = Arc::new(Node {
        ship_id,
        trusted,
        connected: Mutex::new(HashSet::new()),
    });

    let mut browser = discovery.browse()?;
    let connector = ShipConnector::new(&identity)?;
    let browsing = Arc::clone(&node);
    tokio::spawn(async move {
        // mDNS reports a node again for every address it learns; handle it once.
        let mut seen = HashSet::new();
        while let Some(event) = browser.next().await {
            let DiscoveryEvent::Found(found) = event else {
                continue;
            };
            let peer = found.txt.ski;
            if !seen.insert(peer) {
                continue;
            }
            println!(
                "discovered {} ({}) at {}:{}{}",
                found.txt.id,
                peer.to_user_string(),
                found.host,
                found.port,
                found.txt.path
            );
            if !connect || !browsing.trusted.contains(&peer) {
                continue;
            }
            let Some(address) = found.addresses.iter().find(|ip| ip.is_ipv4()).copied() else {
                continue;
            };
            let address = (address, found.port).into();
            match connector
                .connect(address, &found.host, &found.txt.path)
                .await
            {
                Ok(pending) => {
                    tokio::spawn(Arc::clone(&browsing).run(pending));
                }
                Err(error) => eprintln!("connecting to {address} failed: {error:?}"),
            }
        }
    });

    loop {
        let incoming = listener.accept().await?;
        let node = Arc::clone(&node);
        tokio::spawn(async move {
            match incoming.handshake().await {
                Ok(pending) => node.run(pending).await,
                Err(error) => eprintln!("handshake failed: {error:?}"),
            }
        });
    }
}

struct Node {
    ship_id: String,
    trusted: HashSet<Ski>,
    connected: Mutex<HashSet<Ski>>,
}

impl Node {
    async fn run(self: Arc<Self>, pending: PendingConnection) {
        let peer = pending.peer_ski();
        let fresh = self
            .connected
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(peer);
        if !fresh {
            println!("already connected to {}", peer.to_user_string());
            return;
        }
        let trusted = self.trusted.contains(&peer);
        println!(
            "{:?} connection with {} ({}), cipher {}, trusted: {trusted}",
            pending.role(),
            peer.to_user_string(),
            pending.peer_addr(),
            pending.cipher_suite().unwrap_or("?"),
        );
        let mut connection = pending.start(Config {
            trusted,
            ..Config::new(self.ship_id.clone())
        });
        while let Some(event) = connection.next_event().await {
            if let Event::Data(data) = &event {
                let payload = serde_json::to_string(&data.payload).unwrap_or_default();
                println!("data ({}): {payload}", data.header.protocol_id);
            } else {
                println!("{event:?}");
            }
        }
        self.connected
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&peer);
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
