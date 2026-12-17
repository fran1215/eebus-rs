//! SHIP Pairing Service between two `ShipNode`s on localhost: a node asks another one
//! for trust with the data of its QR code.
#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::wildcard_enum_match_arm,
    reason = "test helpers panic to fail the test, and wait for the events they need"
)]

use core::net::{IpAddr, Ipv4Addr};
use core::time::Duration;

use eebus_ship::connection::Event;
use eebus_ship::pairing::{Curve, PairingSecret, PairingTarget, QrCode, Rejection};
use eebus_ship::peers::{Endpoint, PeerTrust, PeersConfig};
use eebus_ship_tokio::{
    Identity, MdnsConfig, NodeConfig, NodeEvent, PairingConfig, ShipConnection, ShipNode,
};
use tokio::time::timeout;

const WAIT: Duration = Duration::from_secs(10);

fn secret() -> PairingSecret {
    "7A37DCF81BDB50F8E92CFA4160CCB3DE".parse().unwrap()
}

fn config(name: &str, mdns: bool) -> NodeConfig {
    let identity = Identity::generate("test node").unwrap();
    let ship_id = format!("{name}-{}", &identity.ski().to_string()[..8]);
    let millis = Duration::from_millis;
    NodeConfig {
        listen: "127.0.0.1:0".parse().unwrap(),
        mdns: mdns.then(|| MdnsConfig {
            instance: ship_id.clone(),
            brand: None,
            device_type: None,
            model: None,
        }),
        peers: {
            let mut peers = PeersConfig::default();
            peers.retry_delays = vec![millis(0)..millis(50), millis(50)..millis(100)];
            peers
        },
        ..NodeConfig::new(identity, ship_id, "test")
    }
}

/// devA: the node asked to trust, with a secret.
async fn dev_a(mdns: bool) -> (ShipNode, String) {
    let mut config = config("DEVA", mdns);
    config.pairing = PairingConfig {
        secret: Some(secret()),
        ..PairingConfig::default()
    };
    let ship_id = config.ship_id.clone();
    (ShipNode::start(config).await.unwrap(), ship_id)
}

/// The QR code of devA, as devZ's administrator scans it.
fn qr_code(dev_a: &ShipNode, ship_id: &str) -> String {
    QrCode {
        ship_id: Some(ship_id.to_owned()),
        fingerprints: vec![(Curve::Secp256r1, dev_a.fingerprint())],
        secret: Some(secret()),
        ..QrCode::new(dev_a.ski())
    }
    .encode()
    .unwrap()
}

fn endpoint(node: &ShipNode) -> Endpoint {
    Endpoint {
        host: "localhost".to_owned(),
        port: node.local_addr().port(),
        addresses: vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
        path: "/ship/".to_owned(),
    }
}

async fn event<T>(node: &mut ShipNode, mut wanted: impl FnMut(NodeEvent) -> Option<T>) -> T {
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

async fn data_exchange(connection: &mut ShipConnection) {
    timeout(WAIT, async {
        loop {
            match connection.next_event().await.expect("connection ended") {
                Event::DataExchangeReady(_) => return,
                Event::Closed(reason) => panic!("closed: {reason:?}"),
                _ => {}
            }
        }
    })
    .await
    .expect("no data exchange");
}

#[tokio::test]
async fn a_pairing_request_establishes_trust() {
    let (mut dev_a, a_id) = dev_a(false).await;
    let mut dev_z = ShipNode::start(config("DEVZ", false)).await.unwrap();

    // devZ asks for trust with what devA's QR code holds, and connects.
    let target: PairingTarget = qr_code(&dev_a, &a_id)
        .parse::<QrCode>()
        .unwrap()
        .pairing_target()
        .unwrap();
    dev_z.set_endpoint(dev_a.ski(), endpoint(&dev_a));
    let request = dev_z.pair_with(target).unwrap();
    let (mut z_connection, z_trust) = event(&mut dev_z, |event| match event {
        NodeEvent::Connected { connection, trust } => Some((connection, trust)),
        _ => None,
    })
    .await;
    assert_eq!(z_trust, PeerTrust::Registered);
    // devA does not know devZ yet: the connection waits in the SHIP Hello.
    let (mut a_connection, a_trust) = event(&mut dev_a, |event| match event {
        NodeEvent::Connected { connection, trust } => Some((connection, trust)),
        _ => None,
    })
    .await;
    assert_eq!(a_trust, PeerTrust::Unknown);

    // devA receives the request (here without mDNS) and accepts it.
    dev_a.submit_pairing_request(request.clone());
    let (node, history) = event(&mut dev_a, |event| match event {
        NodeEvent::PairingAccepted {
            node,
            history,
            replaced: None,
        } => Some((node, history)),
        _ => None,
    })
    .await;
    assert_eq!(node.fingerprint, dev_z.fingerprint());
    assert!(history.is_paired());
    let identified = event(&mut dev_a, |event| match event {
        NodeEvent::PairedNodeIdentified(node) => Some(node),
        _ => None,
    })
    .await;
    assert_eq!(identified.ski, Some(dev_z.ski()));
    // The waiting connection is trusted now.
    data_exchange(&mut a_connection).await;
    data_exchange(&mut z_connection).await;

    // Once paired, requests are ignored; asked to process them again, a replay is
    // recognized.
    dev_a.allow_pairing();
    dev_a.submit_pairing_request(request);
    let reason = event(&mut dev_a, |event| match event {
        NodeEvent::PairingRejected { reason, .. } => Some(reason),
        _ => None,
    })
    .await;
    assert_eq!(reason, Rejection::AlreadySeen);
}

#[tokio::test]
async fn a_request_with_the_wrong_secret_is_rejected() {
    let (mut dev_a, a_id) = dev_a(false).await;
    let dev_z = ShipNode::start(config("DEVZ", false)).await.unwrap();
    let mut target = qr_code(&dev_a, &a_id)
        .parse::<QrCode>()
        .unwrap()
        .pairing_target()
        .unwrap();
    target.secret = PairingSecret::from_bytes([7; 16]);
    let request = dev_z.pair_with(target).unwrap();
    dev_a.submit_pairing_request(request);
    let reason = event(&mut dev_a, |event| match event {
        NodeEvent::PairingRejected { reason, .. } => Some(reason),
        _ => None,
    })
    .await;
    assert_eq!(reason, Rejection::DigestMismatch);
}

#[tokio::test]
async fn the_paired_certificate_is_required() {
    let (dev_a, a_id) = dev_a(false).await;
    let mut dev_z = ShipNode::start(config("DEVZ", false)).await.unwrap();
    // A QR code naming another certificate for devA's SKI.
    let mut target = qr_code(&dev_a, &a_id)
        .parse::<QrCode>()
        .unwrap()
        .pairing_target()
        .unwrap();
    target.fingerprint = dev_z.fingerprint();
    dev_z.set_endpoint(dev_a.ski(), endpoint(&dev_a));
    dev_z.pair_with(target).unwrap();
    let connected = timeout(Duration::from_secs(2), async {
        loop {
            if let NodeEvent::Connected { .. } = dev_z.next_event().await.unwrap() {
                return;
            }
        }
    })
    .await;
    assert!(connected.is_err(), "devZ accepted devA's certificate");
}

/// Needs multicast networking: `cargo test -p eebus-ship-tokio -- --ignored`.
#[tokio::test]
#[ignore = "needs multicast networking for mDNS"]
async fn pairing_over_mdns() {
    let (mut dev_a, a_id) = dev_a(true).await;
    let dev_z = ShipNode::start(config("DEVZ", true)).await.unwrap();
    // Without the SKI, devZ finds devA by its SHIP ID.
    let mut target = qr_code(&dev_a, &a_id)
        .parse::<QrCode>()
        .unwrap()
        .pairing_target()
        .unwrap();
    target.ski = None;
    dev_z.pair_with(target).unwrap();
    // devZ may connect before or after devA accepted the request.
    let (mut accepted, mut connection) = (None, None);
    while accepted.is_none() || connection.is_none() {
        match event(&mut dev_a, Some).await {
            NodeEvent::PairingAccepted { node, .. } => accepted = Some(node),
            NodeEvent::Connected {
                connection: found, ..
            } => connection = Some(found),
            _ => {}
        }
    }
    assert_eq!(accepted.unwrap().fingerprint, dev_z.fingerprint());
    let mut connection = connection.unwrap();
    data_exchange(&mut connection).await;
}
