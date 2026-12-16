<img src="../../assets/logo.svg" alt="eebus-rs logo" width="80" align="right">

# eebus-ship

[![crates.io](https://img.shields.io/crates/v/eebus-ship.svg)](https://crates.io/crates/eebus-ship)
[![docs.rs](https://img.shields.io/docsrs/eebus-ship)](https://docs.rs/eebus-ship)
[![CI](https://github.com/fran1215/eebus-rs/actions/workflows/ci.yml/badge.svg)](https://github.com/fran1215/eebus-rs/actions/workflows/ci.yml)

A sans-IO implementation of SHIP 1.0.1 (Smart Home IP), the transport protocol of EEBUS.
It performs no I/O: you feed it received frames, timer events and the current time, and
it returns frames to send and events. It provides:

- the SHIP messages and their wire format;
- the connection state machine (`Connection`): CMI, Hello, protocol handshake, PIN
  verification in both directions, data exchange, access methods and close;
- the connection policy of a node (`peers`): registration, reconnection delays, double
  connections and connection limits;
- the SHIP Pairing Service (`pairing`): QR codes, pairing requests with HMAC-SHA256
  digests, and the evaluation of requests with replay protection;
- SKIs, PINs and the mDNS TXT record.

It is part of **[eebus-rs](https://github.com/fran1215/eebus-rs)**, the EEBUS protocol
stack for Rust. [`eebus-ship-tokio`](https://crates.io/crates/eebus-ship-tokio) runs it
over the network with tokio, OpenSSL and mDNS; the sans-IO design lets other runtimes and
embedded targets reuse it.

## License

Licensed under either of [Apache License, Version 2.0](../../LICENSE-APACHE) or
[MIT license](../../LICENSE-MIT) at your option.

EEBUS is a trademark of EEBus Initiative e.V. eebus-rs is an independent project, not
affiliated with or endorsed by the EEBus Initiative.
