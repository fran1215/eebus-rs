<img src="../../assets/logo.svg" alt="eebus-rs logo" width="80" align="right">

# eebus-spine-model

[![crates.io](https://img.shields.io/crates/v/eebus-spine-model.svg)](https://crates.io/crates/eebus-spine-model)
[![docs.rs](https://img.shields.io/docsrs/eebus-spine-model)](https://docs.rs/eebus-spine-model)
[![CI](https://github.com/fran1215/eebus-rs/actions/workflows/ci.yml/badge.svg)](https://github.com/fran1215/eebus-rs/actions/workflows/ci.yml)

Every EEBUS SPINE 1.3.0 data type, from the datagram and its commands to the data of every
function, as Rust types with serde support. They are generated from the official SPINE
XSDs, and keep their names: `MeasurementListDataType` here is `MeasurementListDataType` in
the specification.

- Optional elements are `Option`s and repeated elements are `Vec`s.
- Enumerations that SPINE allows to extend have an `Extension(String)` variant, so values
  from newer devices still parse.
- The function data of a command is `DataChoiceGroup`, available as `CmdType::data`.

On the wire, the types are encoded with [`eebus-json`](https://crates.io/crates/eebus-json),
the EEBUS JSON form used inside SHIP.

It is part of **[eebus-rs](https://github.com/fran1215/eebus-rs)**, the EEBUS protocol
stack for Rust; the SPINE engine in [`eebus-spine`](https://crates.io/crates/eebus-spine)
re-exports this crate as `eebus_spine::model`.

## License

Licensed under either of [Apache License, Version 2.0](../../LICENSE-APACHE) or
[MIT license](../../LICENSE-MIT) at your option.

The SPINE specifications and XSDs are © EEBus Initiative e.V. and not part of this crate.
EEBUS is a trademark of EEBus Initiative e.V. eebus-rs is an independent project, not
affiliated with or endorsed by the EEBus Initiative.
