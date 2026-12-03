# Changelog

All notable changes to eebus-rs are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the crates follow
[Semantic Versioning](https://semver.org/); before 1.0, minor versions may break the API.

## [Unreleased]

## [0.1.0] - 2026-12-03

The first release: SHIP, SPINE and the first use cases, tested against eebus-go and
NIBE's openeebus. The protocol crates do no I/O; `eebus-ship-tokio` and `eebus-tokio`
run them on tokio, OpenSSL and mDNS. Minimum Rust version: 1.87.

### SHIP (`eebus-ship`, `eebus-ship-tokio`)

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

### SPINE (`eebus-spine-model`, `eebus-spine`)

- All SPINE 1.3.0 data types, generated from the XSDs, with EEBUS JSON encoding
  (`eebus-json`).
- The SPINE engine: local device model, detailed and use case discovery with runtime
  changes, message counters, results and response timeouts, subscriptions, bindings,
  destination list, write approval.
- Restricted function exchange (partial and delete updates) for every list function, and
  the latest data of every remote feature.

### Use cases (`eebus-usecases`, `eebus-tokio`)

- Limitation of Power Consumption 1.0.0: Energy Guard and Controllable System, with the
  full state machine, heartbeats, failsafe values and nominal maximum.
- Monitoring of Power Consumption 1.0.0: Monitoring Appliance and Monitored Unit, all five
  scenarios.
- `EebusNode`: SHIP, SPINE and the use cases in one tokio task.

### Known limitations

- SHIP auto accept is a permanent switch rather than a time window of at most two
  minutes for one key (SHIP TS 12.3.1.1), and trust levels (12.3.2) are not reported.
- Subscriptions and bindings are not persisted; enhanced SPINE communication mode is not
  implemented.

[Unreleased]: https://github.com/fran1215/eebus-rs/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/fran1215/eebus-rs/releases/tag/v0.1.0
