<p align="center">
  <img src="assets/banner.webp" alt="eebus-rs: the EEBUS protocol stack for Rust" width="100%">
</p>

<p align="center">
  <a href="https://github.com/fran1215/eebus-rs/actions/workflows/ci.yml"><img src="https://github.com/fran1215/eebus-rs/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="https://github.com/fran1215/eebus-rs/releases/latest"><img src="https://img.shields.io/github/v/release/fran1215/eebus-rs?sort=semver&label=release" alt="Latest release"></a>
  <a href="#minimum-supported-rust-version"><img src="https://img.shields.io/badge/MSRV-1.87-orange" alt="MSRV 1.87"></a>
  <a href="#license"><img src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue" alt="License: MIT OR Apache-2.0"></a>
</p>

<p align="center">
  <a href="#features">Features</a> ·
  <a href="#quick-start">Quick start</a> ·
  <a href="#crates">Crates</a> ·
  <a href="#examples">Examples</a> ·
  <a href="#specification-coverage">Coverage</a> ·
  <a href="CONTRIBUTING.md">Contributing</a> ·
  <a href="CHANGELOG.md">Changelog</a>
</p>

---

**eebus-rs** implements [EEBUS](https://www.eebus.org), the protocol that lets energy
managers, heat pumps, wallboxes, batteries and grid control boxes talk to each other, in
Rust: **SHIP** (the secure transport), **SPINE** (the device and data model) and the
**use cases** built on them, such as limiting a heat pump's power consumption at the
request of the grid operator (§14a EnWG).

> [!NOTE]
> eebus-rs is in early development and its APIs will change. SHIP, SPINE and the LPC and
> MPC use cases work end to end and are tested against
> [eebus-go](https://github.com/enbility/eebus-go) and NIBE's openeebus.

## Features

- **Sans-IO protocol cores.** SHIP, SPINE and the use cases are deterministic state
  machines: bytes and timer events in, bytes and actions out. No sockets, clocks or
  threads, so they are testable without a network and portable to other runtimes and to
  embedded targets.
- **Batteries-included transport.** `eebus-tokio` runs the whole stack on tokio: mDNS
  discovery, TLS 1.2 with SKI-based trust (OpenSSL), WebSocket, reconnection, double
  connection resolution and connection limits.
- **SHIP 1.0.1.** Handshake, PIN verification in both directions (with persisted
  brute-force penalties), access methods, TLS session resumption, and the **SHIP Pairing
  Service** ("comfort pairing") with QR codes.
- **SPINE 1.3.0.** Every data type, generated from the official XSDs; detailed and use case
  discovery, subscriptions, bindings, write approval, and partial and delete updates
  (restricted function exchange).
- **Use cases.** Limitation of Power Consumption (LPC) and Monitoring of Power
  Consumption (MPC), both actors each, combinable on one device.
- **Everything the specifications allow, as options.** Optional features such as a PIN of
  your own or pairing are opt-in settings, not left out.

## Quick start

eebus-rs is not on crates.io yet; depend on a release tag:

```toml
[dependencies]
eebus-ship = { git = "https://github.com/fran1215/eebus-rs", tag = "v0.1.0" }
eebus-ship-tokio = { git = "https://github.com/fran1215/eebus-rs", tag = "v0.1.0" }
eebus-spine = { git = "https://github.com/fran1215/eebus-rs", tag = "v0.1.0" }
eebus-tokio = { git = "https://github.com/fran1215/eebus-rs", tag = "v0.1.0" }
eebus-usecases = { git = "https://github.com/fran1215/eebus-rs", tag = "v0.1.0" }
tokio = { version = "1", features = ["macros", "rt-multi-thread"] }
```

A heat pump whose power consumption a control box may limit (LPC, Controllable System),
from [`examples/heat_pump.rs`](crates/eebus-tokio/examples/heat_pump.rs):

```rust
// SHIP: the node's certificate, SHIP ID and mDNS name.
let identity = Identity::generate("Example heat pump")?;
let ship = NodeConfig::new(identity, "EXAMPLE-HP-0001", "Example heat pump");

// SPINE: a device with one heat pump entity, and the LPC actor on it. Without word
// from the control box, the heat pump keeps below the 4.2 kW failsafe limit.
let mut device = LocalDevice::new(
    "d:_n:EXAMPLE_HP-0001",
    Some(DeviceTypeType::HeatGenerationSystem),
);
device.add_entity(vec![1], LocalEntity::new(EntityTypeType::HeatPumpAppliance))?;
let lpc = CsLpc::new(&mut device, &[1], CsLpcConfig::new(4_200.0))?;

let config = EebusConfig { ship, device, spine: SpineConfig::default() };
let mut node = EebusNode::with_use_cases(config, lpc).await?;
node.register(control_box); // the SKI of the control box to trust

while let Some(event) = node.next_event().await {
    if let EebusEvent::UseCase(UseCaseEvent::CsLpc(CsEvent::StateChanged {
        state,
        power_limit,
    })) = event
    {
        println!("{state:?}: keep below {power_limit:?} W");
    }
}
```

Building needs Rust 1.87 or later and the OpenSSL development files (`libssl-dev` and
`pkg-config` on Debian and Ubuntu).

## Architecture

```text
                       your application
                              │
  eebus-tokio ─────────── EebusNode: SPINE over SHIP connections, with use cases   (tokio)
      │
  eebus-usecases ──────── LPC (Energy Guard, Controllable System),
      │                   MPC (Monitoring Appliance, Monitored Unit)              (sans-IO)
  eebus-spine ─────────── devices, entities, features, discovery, subscriptions,
      │                   bindings, partial updates                               (sans-IO)
  eebus-spine-model ───── SPINE 1.3.0 data types, generated from the XSDs
                              │  SPINE datagrams as SHIP `data`, protocolId "ee1.0"
  eebus-ship-tokio ────── ShipNode: mDNS, TCP, TLS 1.2, WebSocket, pairing        (tokio)
      │
  eebus-ship ──────────── SHIP messages, connection state machine, node policy,
      │                   Pairing Service                                         (sans-IO)
  eebus-json ──────────── EEBUS JSON encoding (SHIP TS chapter 11)
```

## Crates

| Crate | Purpose |
| ----- | ------- |
| [`eebus-tokio`](crates/eebus-tokio) | **Start here.** `EebusNode`: a SPINE device with use cases, talking over SHIP connections. |
| [`eebus-usecases`](crates/eebus-usecases) | Use case actors: LPC (Energy Guard; Controllable System with the full state machine and failsafe handling) and MPC (Monitoring Appliance, Monitored Unit). |
| [`eebus-spine`](crates/eebus-spine) | The SPINE engine: local device model, discovery, message counters and results, subscriptions, bindings, write approval, restricted function exchange, the data of remote devices. |
| [`eebus-spine-model`](crates/eebus-spine-model) | All SPINE 1.3.0 data types, generated from the XSDs by [`spine-codegen`](tools/spine-codegen). |
| [`eebus-ship-tokio`](crates/eebus-ship-tokio) | `ShipNode`: connection management and pairing over the network; node identity (certificate, SKI, fingerprint); TLS, WebSocket, keepalive, mDNS. |
| [`eebus-ship`](crates/eebus-ship) | SHIP messages and framing, SKI and PIN, TXT records, the connection state machine, the connection policy of a node, and the Pairing Service (requests, digests, QR codes). |
| [`eebus-json`](crates/eebus-json) | Serde support for EEBUS JSON, where every XSD complex type is an array of single-key objects. |

## Examples

| Example | What it shows |
| ------- | ------------- |
| [`heat_pump`](crates/eebus-tokio/examples/heat_pump.rs) | The quick start: a Controllable System that follows a control box's limits. |
| [`lpc`](crates/eebus-tokio/examples/lpc.rs) | Both sides of LPC and MPC: `eg`, a control box that limits every heat pump it finds, and `cs`, a heat pump that accepts limits and reports its power. |
| [`eebus_node`](crates/eebus-tokio/examples/eebus_node.rs) | A node that prints the devices, entities, features and use cases of every peer. |
| [`ship_node`](crates/eebus-ship-tokio/examples/ship_node.rs) | SHIP only: a `ShipNode` that prints every connection event. |
| [`pairing`](crates/eebus-ship-tokio/examples/pairing.rs) | The SHIP Pairing Service, either side: `listen` (devA, shows its QR code) and `announce` (devZ). |
| [`qr_code`](crates/eebus-ship-tokio/examples/qr_code.rs) | A node's SHIP QR code in the terminal, or as an SVG to print. |

<details>
<summary><b>Limiting a heat pump with eebus-go</b></summary>

The `lpc` example pairs with eebus-go's demos: `eg` with its `cmd/hems` (a Controllable
System), `cs` with its `cmd/controlbox` (an Energy Guard). Each side prints its SKI; give it
to the other, without spaces. `go run ./cmd/hems 4712` without further arguments prints a
certificate and key to use.

```sh
cargo run -p eebus-tokio --example lpc -- eg 4711 ./lpc-node <hems SKI>
go run ./cmd/hems 4712 <lpc SKI> hems.crt hems.key               # in eebus-go

cargo run -p eebus-tokio --example lpc -- cs 4711 ./lpc-node <controlbox SKI>
go run ./cmd/controlbox 4713 <lpc SKI> controlbox.crt controlbox.key
```

Both sides find each other via mDNS and connect; whichever connects first wins, and a
double connection is resolved as SHIP TS 12.2.2 describes. `ship_node` and `eebus_node`
take the same arguments without the role.

</details>

<details>
<summary><b>Pairing two devices with a QR code</b></summary>

`listen` is devA: it prints its QR code (SHIP ID, fingerprint, secret) and accepts one
pairing request. `announce` is devZ: it asks devA for trust with that QR code.

```sh
cargo run -p eebus-ship-tokio --example pairing -- listen 4721 ./pair-a
cargo run -p eebus-ship-tokio --example pairing -- announce 4722 ./pair-z '<QR code of devA>'
```

`qr_code` shows the QR code of the node in a state directory, black on white so phones can
scan it from the screen, and can write it as an SVG with the module size and quiet zone of
SHIP TS 12.6. `--text` shows any QR code text instead:

```sh
cargo run -p eebus-ship-tokio --example qr_code -- ./pair-a pair-a.svg
cargo run -p eebus-ship-tokio --example qr_code -- --text 'SHIP;SKI:...;ENDSHIP;'
```

</details>

## Specification coverage

| Specification | Version | Status |
| ------------- | ------- | ------ |
| SHIP TS *Smart Home IP* | 1.0.1 | ✅ Complete, except the 1.0.1 trust details below |
| SHIP *Pairing Service* | 1.0.0 | ✅ Complete, tested against the Annex A vectors |
| SPINE TS *Protocol Specification* | 1.3.0 | ✅ Complete, except persistence hooks |
| SPINE *Resource Specification* (data model) | 1.3.0 | ✅ Generated from the XSDs |
| Limitation of Power Consumption (LPC) | 1.0.0 | ✅ Both actors, per the LPC test specification 1.0.1 |
| Monitoring of Power Consumption (MPC) | 1.0.0 | ✅ Both actors, all five scenarios |

**Interoperability** is tested against eebus-go v0.7.0 (SHIP and SPINE in both roles; LPC
with its `hems` and `controlbox`; MPC) and NIBE's openeebus (pairing in both roles).

<details>
<summary><b>Detailed coverage</b></summary>

**SHIP**

- EEBUS JSON encoding, SHIP messages (Tables 13–25) and wire framing
- Connection state machine: CMI, Hello (with prolongation), protocol handshake, PIN
  verification, access methods, close
- PIN verification in both directions: the peer's PIN, and an optional PIN for this node
  (required or optional, brute-force penalties that the application persists, SHIP TS
  13.4.4.3.4)
- Self-signed node certificates, SKI derivation (RFC 3280 method 1)
- TLS 1.2 with both SHIP cipher suites (AES-128-CBC-SHA256 and AES-128-GCM-SHA256),
  1024-byte records, SKI-based trust, session resumption in both roles (SHIP TS 9.6)
- WebSocket subprotocol `ship`, ping/pong keepalive, mDNS announce and browse
- Node policy: registration and reconnection with growing random delays (SHIP TS 5, 6), retry
  rules after Hello abort and `removedConnection`, double connections by SKI (SHIP TS 12.2.2),
  connection limits (SHIP TS 8.1), auto accept (SHIP TS 12.3.1.1), mDNS TTL and name conflicts
  (SHIP TS 7)
- Pairing Service 1.0.0: QR codes (Annex A.1), `addCu` requests over mDNS
  (`_shippairing._tcp`) with HMAC-SHA256 digests, the devA evaluator with replay history and
  15-minute reactivation, trust by certificate fingerprint

**SPINE**

- Device, entity and feature model; message counters, acknowledgements, results, response
  timeouts
- Detailed discovery (with runtime changes), use case discovery, subscriptions with
  notifications, bindings, destination list
- Restricted function exchange (SPINE TS 5.3.4): partial and delete writes and notifications
  with selectors and elements, for any list function; partial reads are answered in full, as
  the specification permits

**Use cases**

- LPC 1.0.0: Energy Guard and Controllable System, with the CS state machine (init, limited,
  unlimited/controlled, failsafe, unlimited/autonomous), heartbeats, failsafe values and
  nominal maximum
- MPC 1.0.0: Monitoring Appliance and Monitored Unit

</details>

### Roadmap

- [ ] SHIP 1.0.1 trust details: auto accept as a user-triggered window of at most 2 minutes
      for one key (§12.3.1.1), trust levels (§12.3.2)
- [ ] SPINE persistence hooks for subscriptions and bindings
- [ ] More use cases: Limitation of Power Production (LPP), Monitoring of Grid Connection
      Point (MGCP), e-mobility (EVCC, EVCEM, OPEV, OSCEV, ...)
- [ ] Publishing to crates.io

## The specifications

eebus-rs follows SHIP TS 1.0.1, the SHIP Pairing Service 1.0.0, SPINE TS 1.3.0 and the use
case specifications named above. They are © EEBus Initiative e.V. and available from
[eebus.org](https://www.eebus.org/media-downloads/) under the EEBus terms of use, so this
repository does not include them. Building and testing do not need them; regenerating the
SPINE model needs the XSDs (see [CONTRIBUTING.md](CONTRIBUTING.md#regenerating-the-spine-model)).

## Minimum supported Rust version

Rust 1.87 (edition 2024). CI builds every change with it.

## Contributing

Bug reports, interoperability results and pull requests are welcome. See
[CONTRIBUTING.md](CONTRIBUTING.md) for building, testing, the commit convention and how
releases work, and [SECURITY.md](SECURITY.md) to report a vulnerability privately.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for
inclusion in this project by you, as defined in the Apache-2.0 license, shall be dual
licensed as above, without any additional terms or conditions.

EEBUS is a trademark of EEBus Initiative e.V. eebus-rs is an independent project, not
affiliated with or endorsed by the EEBus Initiative. The specifications and XSDs are not
part of this repository and not covered by this license.
