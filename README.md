# eebus-rs

A Rust implementation of the [EEBUS](https://www.eebus.org) protocol stack: **SHIP** (Smart Home IP,
the secure transport) and **SPINE** (the device/feature data model and datagram protocol).

> **Status:** early development. The EEBUS JSON encoding, the SHIP message model and the SPINE
> data model (generated from the XSDs) are in place; the SHIP connection state machines, the
> network transport and the SPINE protocol logic are next. APIs will change.

## Design

The protocol logic is **sans-IO**: the SHIP and SPINE crates are deterministic state machines that
take bytes and timer events and return bytes and actions. They never touch sockets, clocks or
threads. A separate transport crate binds them to tokio, rustls and mDNS. This keeps the protocol
logic testable without a network and portable to other runtimes or embedded targets (e.g.
ESP32 with esp-idf) later.

```text
            application / use cases (LPC, MPC, ...)
                          │
  eebus-spine ─────── devices, entities, features, node management,
      │               bindings, subscriptions            (sans-IO)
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
| [`eebus-ship`](crates/eebus-ship) | ✅ sans-IO core | SHIP messages and framing, SKI and PIN types, and the connection state machine (CMI → Hello → handshake → PIN → data exchange → close). |
| `eebus-ship-tokio` | planned | Network transport for SHIP. |
| [`eebus-spine-model`](crates/eebus-spine-model) | ✅ generated | All SPINE 1.3.0 data types (datagram, commands, every function), generated from the XSDs. |
| `eebus-spine` | planned | SPINE device model, node management, bindings and subscriptions. |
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
- [ ] Certificates: self-signed node certificate generation, SKI derivation (RFC 3280 method 1)
- [ ] Transport: TLS 1.2 (`TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256`) with SKI trust, WebSocket,
      mDNS announce/browse, reconnection
- [ ] Interop test against eebus-go

**Milestone 2: SPINE basics.**

- [x] Data model generated from the SPINE 1.3.0 XSDs
- [ ] Device/entity/feature model, message counters, acknowledgements, result handling
- [ ] Detailed discovery, use case discovery, subscriptions and bindings

**Milestone 3: Use cases.** The first actors and use cases on top of SPINE (to be chosen).

## Specifications

This implementation follows:

- EEBUS SHIP TS *Smart Home IP*, v1.0.1
- EEBUS SPINE TS *Protocol Specification*, v1.3.0
- EEBUS SPINE TS *Resource Specification* and data model XSDs (`EEBus_SPINE_TS_*.xsd`), needed for
  code generation

The specifications are © EEBus Initiative e.V. and available from
[eebus.org](https://www.eebus.org/media-downloads/), subject to the EEBus terms of use.

## Development

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all
```

The minimum supported Rust version is 1.85 (edition 2024).

### Regenerating the SPINE model

`crates/eebus-spine-model/src/generated/` is produced by `tools/spine-codegen` from the SPINE XSDs
and must not be edited by hand. After changing the generator or the XSDs, run:

```sh
cargo run -p spine-codegen -- doc/XSDs crates/eebus-spine-model/src/generated
```

The generator rejects XSD constructs it does not support instead of guessing, and its output is
deterministic, so a regeneration with unchanged inputs produces no diff.
