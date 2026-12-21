//! A node announced with mDNS is found by browsing on the same machine.
//!
//! Needs working multicast on a network interface; run with `--ignored`.
#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers panic to fail the test"
)]

use core::net::IpAddr;
use core::time::Duration;

use eebus_ship::discovery::TxtRecord;
use eebus_ship_tokio::{
    Announcement, DiscoveredNode, Discovery, DiscoveryEvent, Interface, Interfaces, ServiceName,
};

/// The TXT record of a test node; `name` keeps the tests apart.
fn txt(name: &str) -> TxtRecord {
    TxtRecord {
        id: format!("EEBUSRS-TEST-{name}-{}", std::process::id()),
        path: "/ship/".to_owned(),
        ski: "1234AAAAFFFF1111CCCC3333EEEEDDDD99992222".parse().unwrap(),
        register: false,
        brand: Some("eebus-rs".to_owned()),
        device_type: Some("Test".to_owned()),
        model: None,
    }
}

/// Announces a test node with `txt` on `discovery`.
fn announce(discovery: &Discovery, txt: &TxtRecord) -> ServiceName {
    discovery
        .announce(&Announcement {
            instance: format!("eebus-rs test {}", txt.id),
            host: txt.id.clone(),
            port: 4711,
            txt: txt.clone(),
        })
        .unwrap()
}

/// Browses on `discovery` until the node announced as `name` is found.
async fn find(discovery: &Discovery, name: &ServiceName) -> DiscoveredNode {
    let mut browser = discovery.browse().unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match browser.next().await {
                Some(DiscoveryEvent::Found(node)) if node.name == *name => break node,
                Some(_) => {}
                None => panic!("mDNS stopped"),
            }
        }
    })
    .await
    .expect("announcement not found within 10 s")
}

/// Every address of the node announced as `name` that `discovery` finds within
/// `window`. A node is reported once its first address is resolved, and again as the
/// others arrive.
async fn addresses(discovery: &Discovery, name: &ServiceName, window: Duration) -> Vec<IpAddr> {
    let mut browser = discovery.browse().unwrap();
    let deadline = tokio::time::Instant::now() + window;
    let mut addresses = Vec::new();
    while let Ok(event) = tokio::time::timeout_at(deadline, browser.next()).await {
        match event {
            Some(DiscoveryEvent::Found(node)) if node.name == *name => {
                addresses.extend(node.addresses);
            }
            Some(_) => {}
            None => panic!("mDNS stopped"),
        }
    }
    addresses
}

#[tokio::test]
#[ignore = "needs multicast networking"]
async fn announced_node_is_found() {
    let discovery = Discovery::new().unwrap();
    let txt = txt("all");
    let name = announce(&discovery, &txt);

    let found = find(&discovery, &name).await;
    assert_eq!(found.txt, txt);
    assert_eq!(found.port, 4711);
    assert_eq!(found.host, format!("{}.local.", txt.id));

    discovery.withdraw(&name).unwrap();
    discovery.shutdown().unwrap();
}

#[tokio::test]
#[ignore = "needs multicast networking"]
async fn node_announced_on_ipv4_is_found_with_ipv4_addresses_only() {
    let announcer = Discovery::with_interfaces(&Interfaces::Only(vec![Interface::Ipv4])).unwrap();
    let name = announce(&announcer, &txt("ipv4"));

    // The browser uses every interface, so it would see IPv6 addresses if there were
    // any in the announcement.
    let browser = Discovery::new().unwrap();
    let found = addresses(&browser, &name, Duration::from_secs(3)).await;
    assert!(!found.is_empty(), "announcement not found within 3 s");
    assert!(found.iter().all(IpAddr::is_ipv4), "{found:?}");

    announcer.withdraw(&name).unwrap();
    announcer.shutdown().unwrap();
    browser.shutdown().unwrap();
}
