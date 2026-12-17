//! Two `ShipNode`s on localhost, without mDNS: connecting, trust, reconnection and
//! double connections.
#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test helpers panic to fail the test"
)]

use alloc::sync::Arc;
use core::net::{IpAddr, Ipv4Addr};
use core::num::NonZeroUsize;
use core::sync::atomic::{AtomicUsize, Ordering};
use core::time::Duration;

extern crate alloc;

use eebus_ship::PROTOCOL_ID_SPINE;
use eebus_ship::connection::{CloseReason, Event};
use eebus_ship::model::ConnectionCloseReason;
use eebus_ship::peers::{Endpoint, PeerTrust};
use eebus_ship_tokio::{
    Identity, NodeConfig, NodeEvent, ShipConnection, ShipConnector, ShipNode, TransportError,
};
use serde_json::json;
use tokio::net::TcpStream;
use tokio::time::timeout;

const WAIT: Duration = Duration::from_secs(10);

fn config() -> NodeConfig {
    let identity = Identity::generate("test node").unwrap();
    let ship_id = format!("TEST-{}", &identity.ski().to_string()[..8]);
    let millis = Duration::from_millis;
    let mut config = NodeConfig::new(identity, ship_id, "test");
    config.listen = "127.0.0.1:0".parse().unwrap();
    config.mdns = None;
    config.peers.retry_delays = vec![millis(0)..millis(50), millis(50)..millis(100)];
    config
}

async fn node() -> ShipNode {
    ShipNode::start(config()).await.unwrap()
}

fn endpoint(node: &ShipNode) -> Endpoint {
    Endpoint {
        host: "localhost".to_owned(),
        port: node.local_addr().port(),
        addresses: vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
        path: "/ship/".to_owned(),
    }
}

async fn connected(node: &mut ShipNode) -> (ShipConnection, PeerTrust) {
    timeout(WAIT, async {
        loop {
            if let NodeEvent::Connected { connection, trust } = node.next_event().await.unwrap() {
                return (connection, trust);
            }
        }
    })
    .await
    .expect("no connection")
}

async fn until(connection: &mut ShipConnection, wanted: impl Fn(&Event) -> bool) -> Event {
    timeout(WAIT, async {
        loop {
            let event = connection.next_event().await.expect("connection ended");
            if wanted(&event) {
                return event;
            }
        }
    })
    .await
    .expect("event not seen")
}

async fn ready(connection: &mut ShipConnection) {
    until(connection, |event| {
        matches!(event, Event::DataExchangeReady(_))
    })
    .await;
}

#[tokio::test]
async fn registered_nodes_connect_and_exchange_data() {
    let (mut a, mut b) = (node().await, node().await);
    a.register(b.ski());
    a.set_endpoint(b.ski(), endpoint(&b));
    b.register(a.ski());

    let ((mut at_a, trust_a), (mut at_b, trust_b)) =
        tokio::join!(connected(&mut a), connected(&mut b));
    assert_eq!(
        (trust_a, trust_b),
        (PeerTrust::Registered, PeerTrust::Registered)
    );
    assert_eq!(at_a.peer_ski(), b.ski());
    assert_eq!(at_b.peer_ski(), a.ski());
    ready(&mut at_a).await;
    ready(&mut at_b).await;

    at_a.sender()
        .send_data(PROTOCOL_ID_SPINE, json!({"datagram": []}))
        .await
        .unwrap();
    until(&mut at_b, |event| matches!(event, Event::Data(_))).await;
}

#[tokio::test]
async fn unknown_node_waits_until_registered() {
    let (mut a, mut b) = (node().await, node().await);
    a.register(b.ski());
    a.set_endpoint(b.ski(), endpoint(&b));

    let ((mut at_a, _), (mut at_b, trust)) = tokio::join!(connected(&mut a), connected(&mut b));
    assert_eq!(trust, PeerTrust::Unknown);
    // The user accepts the node: the waiting Hello completes.
    b.register(a.ski());
    ready(&mut at_a).await;
    ready(&mut at_b).await;
}

#[tokio::test]
async fn dropping_a_connection_closes_it() {
    let (mut a, mut b) = (node().await, node().await);
    a.register(b.ski());
    a.set_endpoint(b.ski(), endpoint(&b));
    b.register(a.ski());
    let ((mut at_a, _), (mut at_b, _)) = tokio::join!(connected(&mut a), connected(&mut b));
    ready(&mut at_a).await;
    ready(&mut at_b).await;

    // The application drops the connection instead of closing it: the node does not
    // keep it open.
    drop(at_b);
    until(&mut at_a, |event| matches!(event, Event::Closed(_))).await;
}

#[tokio::test]
async fn handshakes_beyond_the_limit_wait() {
    let mut config = config();
    config.max_handshakes = NonZeroUsize::MIN;
    let node = ShipNode::start(config).await.unwrap();
    let connector = ShipConnector::new(&Identity::generate("client").unwrap()).unwrap();
    let address = node.local_addr();

    // A peer that opens a TCP connection and never starts TLS takes the only place.
    let silent = TcpStream::connect(address).await.unwrap();
    let waiting = timeout(
        Duration::from_millis(500),
        connector.connect(address, "localhost", "/ship/"),
    )
    .await;
    assert!(waiting.is_err(), "the handshake should wait");
    // Once it leaves, the next one is served.
    drop(silent);
    let served: Result<_, TransportError> =
        timeout(WAIT, connector.connect(address, "localhost", "/ship/"))
            .await
            .expect("the handshake should be served");
    served.unwrap();
}

#[tokio::test]
async fn reconnects_after_the_peer_closed() {
    let (mut a, mut b) = (node().await, node().await);
    a.register(b.ski());
    a.set_endpoint(b.ski(), endpoint(&b));
    b.register(a.ski());
    let ((mut at_a, _), (mut at_b, _)) = tokio::join!(connected(&mut a), connected(&mut b));
    ready(&mut at_a).await;
    ready(&mut at_b).await;

    at_b.sender()
        .close(ConnectionCloseReason::Unspecific)
        .await
        .unwrap();
    until(&mut at_a, |event| matches!(event, Event::Closed(_))).await;
    // A connects again (after a short delay, SHIP TS 13.4.7).
    let ((mut at_a, _), (mut at_b, _)) = tokio::join!(connected(&mut a), connected(&mut b));
    ready(&mut at_a).await;
    ready(&mut at_b).await;
}

#[tokio::test]
async fn removed_node_does_not_reconnect() {
    let (mut a, mut b) = (node().await, node().await);
    a.register(b.ski());
    a.set_endpoint(b.ski(), endpoint(&b));
    b.register(a.ski());
    let ((mut at_a, _), (mut at_b, _)) = tokio::join!(connected(&mut a), connected(&mut b));
    ready(&mut at_a).await;
    ready(&mut at_b).await;

    b.unregister(a.ski());
    let closed = until(&mut at_a, |event| matches!(event, Event::Closed(_))).await;
    assert_eq!(
        closed,
        Event::Closed(CloseReason::Terminated {
            reason: ConnectionCloseReason::RemovedConnection,
            local: false
        })
    );
    let removed = timeout(WAIT, a.next_event()).await.unwrap().unwrap();
    assert!(matches!(removed, NodeEvent::RemovedByPeer(ski) if ski == b.ski()));
    // No new connection follows.
    assert!(
        timeout(Duration::from_millis(500), a.next_event())
            .await
            .is_err()
    );
}

/// Counts the connections of a node that are still open.
fn track(mut node: ShipNode) -> (Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
    let open = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&open);
    let task = tokio::spawn(async move {
        while let Some(event) = node.next_event().await {
            if let NodeEvent::Connected { mut connection, .. } = event {
                let open = Arc::clone(&counter);
                open.fetch_add(1, Ordering::SeqCst);
                tokio::spawn(async move {
                    while let Some(event) = connection.next_event().await {
                        if matches!(event, Event::Closed(_)) {
                            open.fetch_sub(1, Ordering::SeqCst);
                        }
                    }
                });
            }
        }
    });
    (open, task)
}

#[tokio::test]
async fn simultaneous_connections_settle_on_one() {
    let (a, b) = (node().await, node().await);
    // Both know each other's address, so both connect at about the same time.
    a.register(b.ski());
    a.set_endpoint(b.ski(), endpoint(&b));
    b.register(a.ski());
    b.set_endpoint(a.ski(), endpoint(&a));
    let ((open_a, task_a), (open_b, task_b)) = (track(a), track(b));

    // SHIP TS 12.2.2 settles it within the grace time and the ping round.
    let settled = timeout(Duration::from_secs(20), async {
        loop {
            tokio::time::sleep(Duration::from_millis(100)).await;
            let counts = (open_a.load(Ordering::SeqCst), open_b.load(Ordering::SeqCst));
            if counts == (1, 1) {
                // Still one each a while later: no reconnection loop.
                tokio::time::sleep(Duration::from_secs(1)).await;
                let later = (open_a.load(Ordering::SeqCst), open_b.load(Ordering::SeqCst));
                if later == (1, 1) {
                    return;
                }
            }
        }
    })
    .await;
    task_a.abort();
    task_b.abort();
    settled.expect("double connections were not resolved");
}
