# eebus-rs

[![CI](https://github.com/fran1215/eebus-rs/actions/workflows/ci.yml/badge.svg)](https://github.com/fran1215/eebus-rs/actions/workflows/ci.yml)

A Rust implementation of the [EEBUS](https://www.eebus.org) protocol stack: **SHIP** (Smart Home IP,
the secure transport) and **SPINE** (the device/feature data model and datagram protocol).

> **Status:** early development. SHIP, the SPINE protocol and the first use cases (LPC and MPC)
> work end to end and have been tested against eebus-go. APIs will change.

## Design

The protocol logic is **sans-IO**: the SHIP and SPINE crates are deterministic state machines that
take bytes and timer events and return bytes and actions. They never touch sockets, clocks or
threads. A separate transport crate binds them to tokio, OpenSSL and mDNS. This keeps the protocol
logic testable without a network and portable to other runtimes or embedded targets (e.g.
ESP32 with esp-idf) later.

```text
                     application
                          │
  eebus-usecases ──── use case actors: LPC (Energy Guard, Controllable
      │               System), MPC (Monitoring Appliance, Monitored Unit)  (sans-IO)
  eebus-spine ─────── devices, entities, features, node management,
      │               bindings, subscriptions, partial updates  (sans-IO)
  eebus-spine-model ─ SPINE data types generated from the official XSDs
                          │  SPINE datagram as SHIP `data` payload, protocolId "ee1.0"
  eebus-ship ──────── SHIP messages + connection state machines  (sans-IO)
      │                CMI → Hello → Protocol handshake → PIN → data exchange / close
  eebus-ship-tokio ── mDNS (_ship._tcp), TCP, TLS 1.2 with SKI-based trust,
                      WebSocket subprotocol "ship"              (tokio)
  eebus-json ──────── EEBUS JSON encoding (SHIP TS chapter 11), used by SHIP and SPINE
```

## Crates

| Crate | Status | Purpose |
| ----- | ------ | ------- |
| [`eebus-json`](crates/eebus-json) | ✅ usable | Serde support for EEBUS JSON, where every XSD complex type is an array of single-key objects (`{"a":[{"b":1},{"c":2}]}`). |
| [`eebus-ship`](crates/eebus-ship) | ✅ sans-IO core | SHIP messages and framing, SKI and PIN types, TXT records, the connection state machine (CMI → Hello → handshake → PIN → data exchange → close), the connection policy of a node (`Peers`), and the SHIP Pairing Service (requests, digests, QR codes, the devA evaluator). |
| [`eebus-ship-tokio`](crates/eebus-ship-tokio) | ✅ usable | SHIP over the network: `ShipNode` (connection management, pairing), node identity (certificate, SKI, fingerprint), TLS 1.2 with OpenSSL, WebSocket, keepalive, mDNS announce/browse. |
| [`eebus-spine-model`](crates/eebus-spine-model) | ✅ generated | All SPINE 1.3.0 data types (datagram, commands, every function), generated from the XSDs. |
| [`eebus-spine`](crates/eebus-spine) | ✅ sans-IO core | SPINE engine: local device model, detailed and use case discovery, message counters and results, subscriptions, bindings, write approval, restricted function exchange (partial and delete), the data received from remote devices. |
| [`eebus-usecases`](crates/eebus-usecases) | 🚧 LPC, MPC | Use case actors on top of the engine: Limitation of Power Consumption (Energy Guard; Controllable System with the full state machine and failsafe handling) and Monitoring of Power Consumption (Monitoring Appliance, Monitored Unit). |
| [`eebus-tokio`](crates/eebus-tokio) | ✅ usable | `EebusNode`: SPINE over SHIP connections with the use cases, the full stack for applications. |
| [`spine-codegen`](tools/spine-codegen) | tool | Generates `eebus-spine-model` from the XSDs (not published). |

## Roadmap

**Milestone 1: SHIP link to a real peer.** Complete a SHIP connection with an existing
implementation (e.g. [eebus-go](https://github.com/enbility/eebus-go)) and exchange `data` frames.

- [x] EEBUS JSON encoding
- [x] SHIP messages (Tables 13–25) and wire framing
- [x] SKI and PIN parsing and formatting
- [x] Connection state machine: CMI, Hello (with prolongation), Protocol handshake, PIN
      verification, Access methods, Close
- [x] PIN verification in both directions: the peer's PIN, and an optional PIN for this node
      (required/optional, brute-force penalties that the application persists, SHIP TS 13.4.4.3.4)
- [x] Certificates: self-signed node certificate generation, SKI derivation (RFC 3280 method 1)
- [x] Transport: TLS 1.2 with both SHIP cipher suites (the mandatory AES-128-CBC-SHA256 and
      AES-128-GCM-SHA256), 1024-byte records, SKI-based trust, WebSocket subprotocol `ship`,
      ping/pong keepalive, mDNS announce/browse
- [x] Interop test against eebus-go (v0.7.0 `cmd/hems`): discovery both ways, TLS, SHIP up to data
      exchange in both roles, access methods, SPINE `data` frames, keepalive
- [x] Node: connection policy (`Peers`, sans-IO) and `ShipNode` — registration and reconnection
      with growing random delays (SHIP TS 5, 6), retry rules after Hello abort and
      `removedConnection`, double connections by SKI (SHIP TS 12.2.2), connection limits (SHIP TS
      8.1), auto accept (SHIP TS 12.3.1.1), mDNS TTL and name conflicts (SHIP TS 7)
- [x] TLS session resumption in both roles (SHIP TS 9.6)
- [x] SHIP Pairing Service 1.0.0 ("comfort pairing"): QR codes (Annex A.1), `addCu` requests over
      mDNS (`_shippairing._tcp`) with HMAC-SHA256 digests, the devA evaluator with replay history
      and 15-minute reactivation, trust by certificate fingerprint; tested against the Annex A
      vectors and against NIBE's openeebus in both roles
- [ ] SHIP 1.0.1 trust details: auto accept as a user-triggered window of at most 2 minutes for
      one key (§12.3.1.1), trust levels (§12.3.2)

**Milestone 2: SPINE basics.**

- [x] Data model generated from the SPINE 1.3.0 XSDs
- [x] Device/entity/feature model, message counters, acknowledgements, result handling, response
      timeouts
- [x] Detailed discovery (with runtime changes), use case discovery, subscriptions with
      notifications, bindings, destination list
- [x] `EebusNode`: SPINE over SHIP; tested against eebus-go (discovery and use cases in both
      directions, NodeManagement subscriptions)
- [x] Restricted function exchange (SPINE TS 5.3.4): partial and delete writes and notifications
      with selectors and elements, applied to any list function; partial reads are answered in
      full, as the specification permits
- [ ] Persistence hooks for subscriptions and bindings

**Milestone 3: Use cases.** Actors that applications combine on one device (`UseCase` trait,
tuples of actors), driven by the engine's events and timers.

- [x] Limitation of Power Consumption (LPC) 1.0.0: Energy Guard and Controllable System, with
      the CS state machine (init, limited, unlimited/controlled, failsafe, unlimited/autonomous),
      heartbeats, failsafe values and nominal maximum, following the LPC test specification 1.0.1
- [x] Monitoring of Power Consumption (MPC) 1.0.0: Monitoring Appliance and Monitored Unit, all
      five scenarios
- [x] Tested against eebus-go v0.7.0: our EG with its `hems` (CS), our CS with its `controlbox`
      (EG), our MU with its MPC Monitoring Appliance
- [ ] More use cases: Limitation of Power Production (LPP), Monitoring of Grid Connection Point
      (MGCP), e-mobility (EVCC, EVCEM, OPEV, OSCEV, ...)

## Specifications

This implementation follows:

- EEBUS SHIP TS *Smart Home IP*, v1.0.1
- EEBUS SPINE TS *Protocol Specification*, v1.3.0
- EEBUS SPINE TS *Resource Specification* and data model XSDs (`EEBus_SPINE_TS_*.xsd`), needed for
  code generation

The specifications are © EEBus Initiative e.V. and available from
[eebus.org](https://www.eebus.org/media-downloads/), subject to the EEBus terms of use, so this
repository does not include them. Building and testing do not need them; to regenerate the SPINE
model, download the SPINE XSDs into `doc/XSDs/` (git ignores `doc/*.pdf` and `doc/XSDs/`).

## Development

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps
cargo fmt --all
```

CI runs these on every push and pull request, plus a build with the minimum Rust version,
`cargo deny check` (licenses, advisories, sources; see `deny.toml`) and `cargo package` for every
crate. Dependabot proposes dependency and action updates weekly.

The minimum supported Rust version is 1.87 (edition 2024). Lints are configured in the workspace
`Cargo.toml` (clippy `pedantic` and `cargo` plus a set of restriction lints, and `missing_docs`);
silence a lint only with `#[expect(..., reason = "...")]`, never `#[allow]`.

The mDNS test needs multicast networking and is ignored by default:
`cargo test -p eebus-ship-tokio -- --ignored`.

### Trying it against eebus-go

`crates/eebus-ship-tokio/examples/ship_node.rs` is a `ShipNode` that prints every event. Run it
with the SKI of the peer to trust, then start eebus-go's demo HEMS with the SKI it printed (without
spaces); `go run ./cmd/hems 4712` without further arguments prints a certificate and key to use.

```sh
cargo run -p eebus-ship-tokio --example ship_node -- 4711 ./ship-node <eebus-go SKI>
go run ./cmd/hems 4712 <ship_node SKI> hems.crt hems.key   # in eebus-go
```

Both sides find each other via mDNS and connect; whichever connects first wins, and a double
connection is resolved as SHIP TS 12.2.2 describes.

`crates/eebus-tokio/examples/lpc.rs` runs the LPC and MPC actors: `eg` is a control box (Energy
Guard and Monitoring Appliance) that limits every Controllable System it finds, `cs` a heat pump
(Controllable System and Monitored Unit) that accepts limits and reports its power. Pair `eg` with
eebus-go's `cmd/hems`, and `cs` with its `cmd/controlbox`:

```sh
cargo run -p eebus-tokio --example lpc -- eg 4711 ./lpc-node <hems SKI>
go run ./cmd/hems 4712 <lpc SKI> hems.crt hems.key               # in eebus-go

cargo run -p eebus-tokio --example lpc -- cs 4711 ./lpc-node <controlbox SKI>
go run ./cmd/controlbox 4713 <lpc SKI> controlbox.crt controlbox.key
```

### Trying the SHIP Pairing Service

`crates/eebus-ship-tokio/examples/pairing.rs` runs either side. `listen` is devA: it prints its
QR code (SHIP ID, fingerprint, secret) and accepts one request. `announce` is devZ: it asks devA
for trust with that QR code, or with its SHIP ID, fingerprint and secret.

```sh
cargo run -p eebus-ship-tokio --example pairing -- listen 4721 ./pair-a
cargo run -p eebus-ship-tokio --example pairing -- announce 4722 ./pair-z '<QR code of devA>'
```

`crates/eebus-ship-tokio/examples/qr_code.rs` shows a node's SHIP QR code in the terminal (black on
white, so phones can scan it from the screen) and can write it as an SVG to print, with the module
size and quiet zone of SHIP TS 12.6. It uses the same state directory as `pairing listen`, or shows
any QR code text given with `--text`:

```sh
cargo run -p eebus-ship-tokio --example qr_code -- ./pair-a pair-a.svg
cargo run -p eebus-ship-tokio --example qr_code -- --text 'SHIP;SKI:...;ENDSHIP;'
```

### Branches and releases

Development happens on `dev`; `main` only receives releases, so it always matches the latest
one. CI runs on pushes to both branches and on pull requests, and Dependabot proposes its updates
against `dev`. Commit messages follow [Conventional Commits](https://www.conventionalcommits.org/)
(`feat(scope): ...`, `fix: ...`, `ci: ...`): they decide the next version and make up the
changelog.

Releasing is a pull request from `dev` to `main`:

1. Open it. The "Release PR" workflow (`.github/workflows/release-pr.yml`) looks at the commits since
   the last release:
   - only `ci`, `docs`, `test`, `style`, `build` or `chore` commits: nothing to release, and the
     pull request is titled "Merge dev (no release)";
   - otherwise it works out the version (a `feat` bumps the minor version, anything else the
     patch version; below 1.0 a breaking change bumps the minor version), commits the version and
     its `CHANGELOG.md` section, grouped by commit type (`cliff.toml`), to `dev` as
     `chore(release): vX.Y.Z`, and titles the pull request "Release vX.Y.Z".

   It does so again for every push to the pull request. Pull `dev` before pushing more commits.
2. Merge it with a merge commit once the checks pass. The "Release" workflow
   (`.github/workflows/release.yml`) tags the version on `main`, creates the GitHub release with
   the changelog section as notes, and publishes the crates to crates.io if the repository has a
   `CARGO_REGISTRY_TOKEN` secret.

`scripts/prepare-release.sh` is what the workflow runs; it also works locally, and takes a version
to set one by hand (e.g. 1.0.0). It needs [git-cliff](https://git-cliff.org/) and `jq`.

### Regenerating the SPINE model

`crates/eebus-spine-model/src/generated.rs` and `generated/` are produced by `tools/spine-codegen` from the SPINE XSDs
and must not be edited by hand. After changing the generator or the XSDs (downloaded into `doc/XSDs/`), run:

```sh
cargo run -p spine-codegen -- doc/XSDs crates/eebus-spine-model/src/generated
```

The generator rejects XSD constructs it does not support instead of guessing, and its output is
deterministic, so a regeneration with unchanged inputs produces no diff.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT)
at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in this
project by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any
additional terms or conditions.

The EEBUS specifications and XSDs are © EEBus Initiative e.V.; they are not part of this repository
and not covered by this license.
