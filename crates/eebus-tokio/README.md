<img src="../../assets/logo.svg" alt="eebus-rs logo" width="80" align="right">

# eebus-tokio

[![crates.io](https://img.shields.io/crates/v/eebus-tokio.svg)](https://crates.io/crates/eebus-tokio)
[![docs.rs](https://img.shields.io/docsrs/eebus-tokio)](https://docs.rs/eebus-tokio)
[![CI](https://github.com/fran1215/eebus-rs/actions/workflows/ci.yml/badge.svg)](https://github.com/fran1215/eebus-rs/actions/workflows/ci.yml)

An EEBUS node for [tokio](https://tokio.rs): a SPINE device with its use cases, talking to
other devices over SHIP connections. **Start here** to build a device such as a heat pump,
a wallbox or an energy manager.

`EebusNode` runs everything in one task: it finds and connects to the devices you trust
(mDNS, TLS 1.2, WebSocket, SHIP), runs SPINE on each connection (discovery, subscriptions,
bindings) and drives your use case actors, such as LPC and MPC from
[`eebus-usecases`](https://crates.io/crates/eebus-usecases).

It is part of **[eebus-rs](https://github.com/fran1215/eebus-rs)**, the EEBUS protocol
stack for Rust.

## Example

A heat pump whose power consumption a control box may limit (LPC, Controllable System):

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

The complete program is
[`examples/heat_pump.rs`](https://github.com/fran1215/eebus-rs/blob/main/crates/eebus-tokio/examples/heat_pump.rs);
[`examples/lpc.rs`](https://github.com/fran1215/eebus-rs/blob/main/crates/eebus-tokio/examples/lpc.rs)
runs both sides of LPC and MPC.

Building needs the OpenSSL development files (`libssl-dev` and `pkg-config` on Debian
and Ubuntu), or the `vendored` feature of
[`eebus-ship-tokio`](https://crates.io/crates/eebus-ship-tokio) to build OpenSSL from
source. The minimum supported Rust version is 1.87.

## License

Licensed under either of [Apache License, Version 2.0](../../LICENSE-APACHE) or
[MIT license](../../LICENSE-MIT) at your option.

EEBUS is a trademark of EEBus Initiative e.V. eebus-rs is an independent project, not
affiliated with or endorsed by the EEBus Initiative.
