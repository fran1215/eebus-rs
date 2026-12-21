<img src="../../assets/logo.svg" alt="eebus-rs logo" width="80" align="right">

# eebus-ship-tokio

[![crates.io](https://img.shields.io/crates/v/eebus-ship-tokio.svg)](https://crates.io/crates/eebus-ship-tokio)
[![docs.rs](https://img.shields.io/docsrs/eebus-ship-tokio)](https://docs.rs/eebus-ship-tokio)
[![CI](https://github.com/fran1215/eebus-rs/actions/workflows/ci.yml/badge.svg)](https://github.com/fran1215/eebus-rs/actions/workflows/ci.yml)

SHIP 1.0.1, the EEBUS transport, over the network with [tokio](https://tokio.rs).

`ShipNode` is a complete SHIP node. It listens, announces itself, finds and connects to
the nodes you trust, reconnects, and resolves double connections and connection limits.
It also offers the SHIP Pairing Service: trust from a QR code scan, without exchanging
SKIs by hand. Under it:

- **Discovery:** mDNS/DNS-SD `_ship._tcp` with the SHIP TXT record, on every network
  interface or only on those you select.
- **TLS 1.2** with OpenSSL: mutual authentication with self-signed ECDSA P-256
  certificates, both SHIP cipher suites, 1024-byte records and session resumption.
- **WebSocket** with the subprotocol `ship` and keepalive.
- **Identity:** the node certificate, its SKI and its fingerprint.

It is part of **[eebus-rs](https://github.com/fran1215/eebus-rs)**, the EEBUS protocol
stack for Rust. The protocol itself is in [`eebus-ship`](https://crates.io/crates/eebus-ship);
to run SPINE and use cases on the connections, use
[`eebus-tokio`](https://crates.io/crates/eebus-tokio).

## Example

```rust
use eebus_ship_tokio::{Identity, NodeConfig, NodeEvent, ShipNode};

// Generate once, then store and reload it: peers trust its SKI.
let identity = Identity::generate("example")?;
let mut node = ShipNode::start(NodeConfig::new(identity, "EXAMPLE-NODE-1", "Example")).await?;
node.register(trusted);
while let Some(event) = node.next_event().await {
    if let NodeEvent::Connected { mut connection, .. } = event {
        tokio::spawn(async move {
            while let Some(event) = connection.next_event().await {
                println!("{event:?}");
            }
        });
    }
}
```

## Features

- `vendored`: build OpenSSL from source instead of linking the system library, e.g. when
  cross-compiling. Without it, building needs the OpenSSL development files (`libssl-dev`
  and `pkg-config` on Debian and Ubuntu).

## License

Licensed under either of [Apache License, Version 2.0](../../LICENSE-APACHE) or
[MIT license](../../LICENSE-MIT) at your option.

EEBUS is a trademark of EEBus Initiative e.V. eebus-rs is an independent project, not
affiliated with or endorsed by the EEBus Initiative.
