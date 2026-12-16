# Security policy

eebus-rs carries the trust between energy devices: TLS, SKI and certificate pinning, PIN
verification and pairing. Weaknesses there matter, and reports are very welcome.

## Supported versions

eebus-rs is below 1.0: only the latest release receives fixes.

## Reporting a vulnerability

Please **don't open a public issue**. Report it privately through
[GitHub's vulnerability reporting](https://github.com/fran1215/eebus-rs/security/advisories/new)
(the *Security* tab → *Report a vulnerability*), with:

- what an attacker can do, and under which conditions (network position, pairing state, ...);
- the affected crate and version, or the commit;
- how to reproduce it, ideally as a test or a short program;
- the section of the SHIP or SPINE specification involved, if you know it.

Reports are answered as soon as possible. Once a fix is released, the advisory is published
with credit to you, unless you prefer otherwise.
