<img src="../../assets/logo.svg" alt="eebus-rs logo" width="80" align="right">

# eebus-usecases

[![crates.io](https://img.shields.io/crates/v/eebus-usecases.svg)](https://crates.io/crates/eebus-usecases)
[![docs.rs](https://img.shields.io/docsrs/eebus-usecases)](https://docs.rs/eebus-usecases)
[![CI](https://github.com/fran1215/eebus-rs/actions/workflows/ci.yml/badge.svg)](https://github.com/fran1215/eebus-rs/actions/workflows/ci.yml)

EEBUS use cases on top of the [`eebus-spine`](https://crates.io/crates/eebus-spine) engine,
as sans-IO actors: no sockets, clocks or threads.

- **Limitation of Power Consumption (LPC) 1.0.0:** the Energy Guard (`EgLpc`, e.g. a grid
  operator's control box) and the Controllable System (`CsLpc`, e.g. a heat pump or an
  energy manager), with the full state machine, heartbeats, failsafe values and nominal
  maximum, following the LPC test specification 1.0.1.
- **Monitoring of Power Consumption (MPC) 1.0.0:** the Monitoring Appliance (`MaMpc`) and the
  Monitored Unit (`MuMpc`): active power (in total and per phase), energy consumed and
  produced, current and voltage per phase, and frequency.

Actors are set up on a SPINE device before it starts, and several can share one entity.
They implement the `UseCase` trait, which tuples of actors implement too, so a device
combines them freely, e.g. `(CsLpc, MuMpc)` for a heat pump.

It is part of **[eebus-rs](https://github.com/fran1215/eebus-rs)**, the EEBUS protocol
stack for Rust. To run use cases on a real network, use
[`eebus-tokio`](https://crates.io/crates/eebus-tokio): `EebusNode::with_use_cases` drives
the actors and hands you their events.

## Example

```rust
use eebus_spine::model::{DeviceTypeType, EntityTypeType};
use eebus_spine::{LocalDevice, LocalEntity};
use eebus_usecases::lpc::{CsLpc, CsLpcConfig};
use eebus_usecases::mpc::{Measurand, MuMpc, MuMpcConfig, Phases};

let mut device = LocalDevice::new("d:_n:EXAMPLE_HP", Some(DeviceTypeType::HeatGenerationSystem));
device.add_entity(vec![1], LocalEntity::new(EntityTypeType::HeatPumpAppliance))?;

// A heat pump that follows power limits (LPC) and reports its consumption (MPC).
let lpc = CsLpc::new(&mut device, &[1], CsLpcConfig::new(4_200.0))?;
let mpc = MuMpc::new(&mut device, &[1], MuMpcConfig::new(Phases::Abc).with(Measurand::EnergyConsumed))?;
let use_cases = (lpc, mpc);
```

## License

Licensed under either of [Apache License, Version 2.0](../../LICENSE-APACHE) or
[MIT license](../../LICENSE-MIT) at your option.

EEBUS is a trademark of EEBus Initiative e.V. eebus-rs is an independent project, not
affiliated with or endorsed by the EEBus Initiative.
