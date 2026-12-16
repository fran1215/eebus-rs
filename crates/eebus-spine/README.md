<img src="../../assets/logo.svg" alt="eebus-rs logo" width="80" align="right">

# eebus-spine

[![crates.io](https://img.shields.io/crates/v/eebus-spine.svg)](https://crates.io/crates/eebus-spine)
[![docs.rs](https://img.shields.io/docsrs/eebus-spine)](https://docs.rs/eebus-spine)
[![CI](https://github.com/fran1215/eebus-rs/actions/workflows/ci.yml/badge.svg)](https://github.com/fran1215/eebus-rs/actions/workflows/ci.yml)

A sans-IO implementation of SPINE 1.3.0, the EEBUS device and data model protocol. SPINE
describes a device as entities with features, each offering functions such as
`measurementListData`, and defines how devices read, write, notify and call them.

- `LocalDevice` is your device: its entities, features, functions and their data.
- `Spine` is the protocol engine for that device and any number of remote devices. It
  performs no I/O: you feed it received datagrams, the current time and commands, and
  carry out its outputs (datagrams to send, events).
- `RemoteDevice` is what the engine learned about a remote device, including the data its
  features sent.

The engine implements message counters and acknowledgements, detailed and use case
discovery with runtime changes, subscriptions with notifications, bindings, write
approval, and restricted function exchange (partial and delete updates).

It is part of **[eebus-rs](https://github.com/fran1215/eebus-rs)**, the EEBUS protocol
stack for Rust. Use cases such as LPC and MPC are in
[`eebus-usecases`](https://crates.io/crates/eebus-usecases), and
[`eebus-tokio`](https://crates.io/crates/eebus-tokio) runs SPINE over SHIP connections.

## Example

```rust
use std::time::Instant;

use eebus_spine::model::{DeviceTypeType, EntityTypeType, FeatureTypeType, FunctionType, RoleType};
use eebus_spine::{LocalDevice, LocalEntity, LocalFeature, Operations, Output, Spine, SpineConfig};

let mut device = LocalDevice::new("d:_n:EXAMPLE_1", Some(DeviceTypeType::Generic));
let measurement = LocalFeature::new(FeatureTypeType::Measurement, RoleType::Server)
    .with_function(FunctionType::MeasurementListData, Operations::READ);
device.add_entity(vec![1], LocalEntity::new(EntityTypeType::Generic).with_feature(1, measurement))?;

let mut spine = Spine::new(device, SpineConfig::default());
// A transport connected a remote device: the engine starts the detailed discovery.
let remote = spine.connected(Instant::now());
while let Some(output) = spine.poll_output() {
    if let Output::Send { datagram, .. } = output {
        // Encode with eebus-json and send it, e.g. as SHIP data with protocolId ee1.0.
    }
}
```

## License

Licensed under either of [Apache License, Version 2.0](../../LICENSE-APACHE) or
[MIT license](../../LICENSE-MIT) at your option.

EEBUS is a trademark of EEBus Initiative e.V. eebus-rs is an independent project, not
affiliated with or endorsed by the EEBus Initiative.
