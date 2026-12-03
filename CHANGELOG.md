# Changelog

All notable changes to eebus-rs are documented here, grouped by the type of their
conventional commits. The crates follow [Semantic Versioning](https://semver.org/);
before 1.0, minor versions may break the API.

## [0.1.0] - 2026-12-03

The first release: SHIP, SPINE and the first use cases, tested against eebus-go and
NIBE's openeebus. The protocol crates do no I/O; `eebus-ship-tokio` and `eebus-tokio`
run them on tokio, OpenSSL and mDNS. Minimum Rust version: 1.87.

### Highlights

#### SHIP (`eebus-ship`, `eebus-ship-tokio`)

- SHIP TS 1.0.1 connections: CMI, Hello, protocol handshake, PIN verification in both
  directions (with persistent brute-force penalties), access methods, data exchange,
  close.
- TLS 1.2 with both SHIP cipher suites, 1024-byte records, session resumption, SKI-based
  trust; WebSocket subprotocol `ship` with keepalive.
- mDNS announce and browse, name conflicts, TTL.
- `ShipNode`: registration, reconnection with random delays, auto accept, double
  connections, connection limits, `removedConnection`.
- SHIP Pairing Service 1.0.0 ("comfort pairing"): QR codes, `addCu` requests over
  mDNS with HMAC-SHA256 digests, the devA evaluator with replay history and 15-minute
  reactivation, trust by certificate fingerprint.

#### SPINE (`eebus-spine-model`, `eebus-spine`)

- All SPINE 1.3.0 data types, generated from the XSDs, with EEBUS JSON encoding
  (`eebus-json`).
- The SPINE engine: local device model, detailed and use case discovery with runtime
  changes, message counters, results and response timeouts, subscriptions, bindings,
  destination list, write approval.
- Restricted function exchange (partial and delete updates) for every list function, and
  the latest data of every remote feature.

#### Use cases (`eebus-usecases`, `eebus-tokio`)

- Limitation of Power Consumption 1.0.0: Energy Guard and Controllable System, with the
  full state machine, heartbeats, failsafe values and nominal maximum.
- Monitoring of Power Consumption 1.0.0: Monitoring Appliance and Monitored Unit, all five
  scenarios.
- `EebusNode`: SHIP, SPINE and the use cases in one tokio task.

#### Known limitations

- SHIP auto accept is a permanent switch rather than a time window of at most two
  minutes for one key (SHIP TS 12.3.1.1), and trust levels (12.3.2) are not reported.
- Subscriptions and bindings are not persisted; enhanced SPINE communication mode is not
  implemented.

### Features

- **spine-codegen:** Add code generation from EEBUS SPINE XSDs ([ae3dafa](https://github.com/fran1215/eebus-rs/commit/ae3dafa65fb932adae665f198c4cbf52441e8512))
- Implement PIN verification for SHIP connections ([d7877d5](https://github.com/fran1215/eebus-rs/commit/d7877d5c9d88ea45c473b2405d8327ed03b79670))
- Add peers connection management and tests ([3a51597](https://github.com/fran1215/eebus-rs/commit/3a515975b3b3efd6e86c554320e1b83d1c6a282f))
- **eebus-tokio:** Add EEBUS node implementation with SHIP and SPINE support ([97d99a9](https://github.com/fran1215/eebus-rs/commit/97d99a9b694a09e193eb019577b37a4b0e21a01d))
- Added use cases for Limitation of Power Consumption (LPC) and Monitoring of Power Consumption (MPC) ([d2179fd](https://github.com/fran1215/eebus-rs/commit/d2179fde0341dc369694bbc93ffed93e0930ddaa))
- Implement SHIP confort pairing with QR code handling, and pairing request management ([63eb69a](https://github.com/fran1215/eebus-rs/commit/63eb69a51d7e5bdaf37dde7a41858ce3026c039e))

### Bug fixes

- Pass clippy on Rust 1.100 ([dbf8499](https://github.com/fran1215/eebus-rs/commit/dbf84991e605bc6cbc2fdd6934c80a6758818de6))

### Refactoring

- Refactor generated code and improve documentation ([1df2579](https://github.com/fran1215/eebus-rs/commit/1df257982beebed7ad12804e1f0f17a2e7c62ca3))

### Documentation

- Documentation added ([0ba7110](https://github.com/fran1215/eebus-rs/commit/0ba7110ddfa0c7aab8ff40b00d710066b7b63854))

### Build and CI

- Add CI and release workflows, changelog for v0.1.0 ([8bd961e](https://github.com/fran1215/eebus-rs/commit/8bd961efc3d5039a415e1e8997212f201f9fc726))

### Chores

- Remove unnecessary files and update gitignore ([41bdd7d](https://github.com/fran1215/eebus-rs/commit/41bdd7d8cec412a9cb9f5594f71f2ce320d978d8))
