# Changelog

All notable changes to eebus-rs are documented here, grouped by the type of their
conventional commits. The crates follow [Semantic Versioning](https://semver.org/);
before 1.0, minor versions may break the API.

## [0.2.0] - 2026-12-17

### Bug fixes

- **spine:** Limit the subscriptions and bindings remote devices hold (**breaking**) ([54a9405](https://github.com/fran1215/eebus-rs/commit/54a940560ac22c09c4e0cd1aa3fa2fa9fcb23cce))
- **ship:** Limit the time and memory untrusted peers can take (**breaking**) ([770cefc](https://github.com/fran1215/eebus-rs/commit/770cefc042db940d735cad82c06b9314f1e37877))
- **transport:** Keep slow and untrusted peers from holding up a node (**breaking**) ([ca21b1f](https://github.com/fran1215/eebus-rs/commit/ca21b1f0a267f0585ca7d1aef5cd99d57d183f15))
- **lpc:** Take limits only from Energy Guards and end stale approvals (**breaking**) ([e725f4a](https://github.com/fran1215/eebus-rs/commit/e725f4a85d194c7fe89ed43132a0d7de22bf3128))


## [0.1.3] - 2026-12-17

### Bug fixes

- **lpc:** A limit too long for the clock has no end ([08eee43](https://github.com/fran1215/eebus-rs/commit/08eee43050bc7be7c5bb7b4ed1cce07ed98b08cb))
- **spine:** Survive durations and dates too large for the clock ([b72d34e](https://github.com/fran1215/eebus-rs/commit/b72d34e278db3cf7ab5a5a7993f6d6bc40e411da))


## [0.1.2] - 2026-12-17

### Dependencies

- Update Cargo.toml dependencies


## [0.1.1] - 2026-12-16

### Documentation

- Full project documentation re-haul ([04133b5](https://github.com/fran1215/eebus-rs/commit/04133b5dff4888b9d93abe68411894764c6ed5d6))
- Point the changelog at the rewritten commits ([135e16f](https://github.com/fran1215/eebus-rs/commit/135e16f36dc78b6ca485ee906838db3082099257))
- A README for each crate on crates.io ([1fad741](https://github.com/fran1215/eebus-rs/commit/1fad74148cc803afccbfcaab694e4d91718275bf))

### Build and CI

- Dev branch workflow and changelog generated from commits ([7b131f2](https://github.com/fran1215/eebus-rs/commit/7b131f29c8a4d51352edac0184b6b3b7833b80e2))
- Automate versions and releases from conventional commits ([20ecf4d](https://github.com/fran1215/eebus-rs/commit/20ecf4d0d6127edd6bf616497a32720404f91d12))
- Publish to crates.io with trusted publishing ([9b8ae36](https://github.com/fran1215/eebus-rs/commit/9b8ae3662f7d08ccfc5ff59fb570f08f83240bf8))
- Run the release script on a clean working tree ([444644a](https://github.com/fran1215/eebus-rs/commit/444644aac1b60a6f680ad3dad3b266b721637157))

### Dependencies

- **deps:** Update serde to 1.0.230 (1.0.229 is yanked) ([900c1ea](https://github.com/fran1215/eebus-rs/commit/900c1ea3f5973597a1872596a4596256d3a8cc53))

### Chores

- Update serde_json to 1.0.157 (RUSTSEC-2026-0649) ([41d7f41](https://github.com/fran1215/eebus-rs/commit/41d7f41b012c44c58538d6eed0b755db85e7eb28))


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

- Pass clippy on Rust 1.100 ([e43db06](https://github.com/fran1215/eebus-rs/commit/e43db06591e8ad1218ed060d7397a5a8f7da0dd6))

### Refactoring

- Refactor generated code and improve documentation ([1df2579](https://github.com/fran1215/eebus-rs/commit/1df257982beebed7ad12804e1f0f17a2e7c62ca3))

### Documentation

- Documentation added ([0ba7110](https://github.com/fran1215/eebus-rs/commit/0ba7110ddfa0c7aab8ff40b00d710066b7b63854))

### Build and CI

- Add CI and release workflows, changelog for v0.1.0 ([2a5b47a](https://github.com/fran1215/eebus-rs/commit/2a5b47a07bd217f1ad222dead1ec3af84d3328c2))

### Chores

- Remove unnecessary files and update gitignore ([41bdd7d](https://github.com/fran1215/eebus-rs/commit/41bdd7d8cec412a9cb9f5594f71f2ce320d978d8))
