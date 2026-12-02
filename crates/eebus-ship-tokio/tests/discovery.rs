//! A node announced with mDNS is found by browsing on the same machine.
//!
//! Needs working multicast on a network interface; run with `--ignored`.

use core::time::Duration;

use eebus_ship::discovery::TxtRecord;
use eebus_ship_tokio::{Announcement, Discovery, DiscoveryEvent};

#[tokio::test]
#[ignore = "needs multicast networking"]
async fn announced_node_is_found() {
    let discovery = Discovery::new().unwrap();
    let txt = TxtRecord {
        id: format!("EEBUSRS-TEST-{}", std::process::id()),
        path: "/ship/".to_owned(),
        ski: "1234AAAAFFFF1111CCCC3333EEEEDDDD99992222".parse().unwrap(),
        register: false,
        brand: Some("eebus-rs".to_owned()),
        device_type: Some("Test".to_owned()),
        model: None,
    };
    let name = discovery
        .announce(&Announcement {
            instance: format!("eebus-rs test {}", std::process::id()),
            host: txt.id.clone(),
            port: 4711,
            txt: txt.clone(),
        })
        .unwrap();

    let mut browser = discovery.browse().unwrap();
    let found = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match browser.next().await {
                Some(DiscoveryEvent::Found(node)) if node.name == name => break node,
                Some(_) => {}
                None => panic!("mDNS stopped"),
            }
        }
    })
    .await
    .expect("announcement not found within 10 s");

    assert_eq!(found.txt, txt);
    assert_eq!(found.port, 4711);
    assert_eq!(found.host, format!("{}.local.", txt.id));

    discovery.withdraw(&name).unwrap();
    discovery.shutdown().unwrap();
}
