<img src="../../assets/logo.svg" alt="eebus-rs logo" width="80" align="right">

# eebus-json

[![crates.io](https://img.shields.io/crates/v/eebus-json.svg)](https://crates.io/crates/eebus-json)
[![docs.rs](https://img.shields.io/docsrs/eebus-json)](https://docs.rs/eebus-json)
[![CI](https://github.com/fran1215/eebus-rs/actions/workflows/ci.yml/badge.svg)](https://github.com/fran1215/eebus-rs/actions/workflows/ci.yml)

Serde support for EEBUS JSON (SHIP TS 1.0.1, chapter 11). SHIP and SPINE structures are
defined in XSD, and in their JSON form every complex type becomes an **array of
single-key objects** instead of a plain object:

```text
plain JSON:  {"connectionHello":{"phase":"ready","waiting":60000}}
EEBUS JSON:  {"connectionHello":[{"phase":"ready"},{"waiting":60000}]}
```

With this crate, protocol types are ordinary serde structs, converted at the edges.
Unknown elements are ignored when reading, as SHIP's "default structure extensibility"
requires.

It is part of **[eebus-rs](https://github.com/fran1215/eebus-rs)**, the EEBUS protocol
stack for Rust.

## Example

```rust
use serde::{Deserialize, Serialize};

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Hello {
    phase: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    waiting: Option<u32>,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Doc {
    connection_hello: Hello,
}

let doc = Doc { connection_hello: Hello { phase: "ready".into(), waiting: Some(60_000) } };
let json = eebus_json::to_string(&doc)?;
assert_eq!(json, r#"{"connectionHello":[{"phase":"ready"},{"waiting":60000}]}"#);
assert_eq!(eebus_json::from_str::<Doc>(&json)?, doc);
```

## License

Licensed under either of [Apache License, Version 2.0](../../LICENSE-APACHE) or
[MIT license](../../LICENSE-MIT) at your option.

EEBUS is a trademark of EEBus Initiative e.V. eebus-rs is an independent project, not
affiliated with or endorsed by the EEBus Initiative.
