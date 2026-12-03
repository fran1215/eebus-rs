//! SHIP Pairing Service 1.0.0 ("comfort pairing"): trust between two SHIP nodes from
//! one QR code scan, without exchanging SKIs by hand.
//!
//! Two nodes take part:
//!
//! - **devA**, the node that is asked to trust, e.g. an energy manager or a heat pump.
//!   It has a secret ([`PairingSecret`]), shown with its SHIP ID and certificate
//!   [`Fingerprint`] in its QR code ([`QrCode`]).
//! - **devZ**, the node that wants to be trusted, e.g. the control box of a grid
//!   operator. An administrator scans devA's QR code and configures what it holds into
//!   devZ ([`PairingTarget`]).
//!
//! devZ announces an `addCu` request as a DNS-SD service of type [`SERVICE_TYPE`]; its
//! TXT record ([`PairingRequest`]) names devA, describes devZ, and carries a digest:
//! an HMAC-SHA256 over the record, keyed with devA's secret and a fresh nonce. devA
//! browses for such requests, checks with its secret that the sender knows it, and
//! trusts devZ's SHIP ID and certificate fingerprint ([`PairingListener`]). Having
//! accepted one request, devA ignores further ones until the paired node has been
//! unreachable for 15 minutes, so a working pairing cannot be displaced. devZ keeps
//! announcing until a connection with devA has held for 15 minutes
//! ([`PairingAnnouncement`]).
//!
//! This module implements the protocol logic without I/O; announcing and browsing
//! via mDNS and checking certificate fingerprints in TLS belong to the transport.
//! It follows the SHIP Pairing Service TS 1.0.0 as implemented by NIBE's openeebus and
//! enbility's ship-go, and is tested against its Annex A vectors.

mod listener;
mod qr;
mod request;

use core::fmt;
use core::str::FromStr;

use hmac::{Hmac, KeyInit as _, Mac as _};
use sha2::{Digest as _, Sha256};

use crate::Ski;

pub use listener::{PairingHistory, PairingListener, REACTIVATION_DELAY, Rejection};
pub use qr::{QrCode, QrError};
pub use request::{PairingAnnouncement, PairingRequest, RecordError, SETTLE_DELAY};

/// DNS-SD service type of pairing requests (section 5.2).
pub const SERVICE_TYPE: &str = "_shippairing._tcp";

/// The only defined TXT record version.
const TXTVERS: &str = "1";
/// Authentication parameters are SHA-256 certificate fingerprints.
const PAR_TYPE: &str = "fpSha256";
/// The digest algorithm, HMAC-SHA256.
const ALG: &str = "hmacSha256";
/// A request to trust a control unit, the only request type of version 1.0.0.
const TYPE_ADD_CU: &str = "addCu";

/// The SHA-256 fingerprint of a node's X.509 certificate (DER), which identifies the
/// node in the pairing service.
///
/// [`Display`](fmt::Display) gives 64 uppercase hex digits, the form of the TXT record
/// and QR codes; [`FromStr`] also accepts lowercase.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Fingerprint([u8; 32]);

impl Fingerprint {
    /// The fingerprint of a certificate in DER encoding.
    #[must_use]
    pub fn of_certificate(der: &[u8]) -> Self {
        Self(Sha256::digest(der).into())
    }

    /// The fingerprint with these bytes.
    #[must_use]
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// The bytes of the fingerprint.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Display for Fingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_hex(f, &self.0)
    }
}

impl fmt::Debug for Fingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Fingerprint({self})")
    }
}

impl FromStr for Fingerprint {
    type Err = ParseHexError;

    fn from_str(text: &str) -> Result<Self, ParseHexError> {
        parse_hex(text, Case::Any).map(Self)
    }
}

/// The secret of devA, 128 bits (section 6.2). It authenticates pairing requests, so
/// it reaches users only through devA's QR code or label.
///
/// [`Debug`](fmt::Debug) hides the value; [`PairingSecret::to_hex`] reveals it for a
/// QR code. [`FromStr`] takes 32 hex digits in either case.
#[derive(Clone, PartialEq, Eq)]
pub struct PairingSecret([u8; 16]);

impl PairingSecret {
    /// The secret with these bytes, e.g. from a random number generator.
    #[must_use]
    pub const fn from_bytes(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }

    /// The secret as 32 uppercase hex digits, for QR codes and labels.
    #[must_use]
    pub fn to_hex(&self) -> String {
        hex_string(&self.0)
    }
}

impl fmt::Debug for PairingSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PairingSecret(..)")
    }
}

impl FromStr for PairingSecret {
    type Err = ParseHexError;

    fn from_str(text: &str) -> Result<Self, ParseHexError> {
        parse_hex(text, Case::Any).map(Self)
    }
}

/// The random value that makes every request unique (section 6.2), 128 bits.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Nonce([u8; 16]);

impl Nonce {
    /// The nonce with these bytes; take them from a cryptographic random number
    /// generator, new for every request.
    #[must_use]
    pub const fn from_bytes(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }
}

impl fmt::Display for Nonce {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_hex(f, &self.0)
    }
}

impl fmt::Debug for Nonce {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Nonce({self})")
    }
}

/// The digest of a pairing request (chapter 7): HMAC-SHA256 with devA's secret and the
/// nonce as key, over the other keys of the TXT record.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Digest([u8; 32]);

impl fmt::Display for Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_hex(f, &self.0)
    }
}

impl fmt::Debug for Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Digest({self})")
    }
}

impl FromStr for Digest {
    type Err = ParseHexError;

    fn from_str(text: &str) -> Result<Self, ParseHexError> {
        parse_hex(text, Case::Any).map(Self)
    }
}

impl serde::Serialize for Digest {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> serde::Deserialize<'de> for Digest {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = <String as serde::Deserialize>::deserialize(deserializer)?;
        text.parse().map_err(serde::de::Error::custom)
    }
}

/// The curve of a node's certificate key (SHIP TS 1.1.0); SHIP 1.0.1 nodes use
/// secp256r1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Curve {
    /// `secp256r1` (NIST P-256).
    Secp256r1,
    /// `brainpoolP256r1`.
    BrainpoolP256r1,
    /// `brainpoolP384r1`.
    BrainpoolP384r1,
}

impl Curve {
    /// All curves, in order of preference.
    pub const ALL: [Self; 3] = [
        Self::Secp256r1,
        Self::BrainpoolP256r1,
        Self::BrainpoolP384r1,
    ];

    /// The name in TXT records.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Secp256r1 => "secp256r1",
            Self::BrainpoolP256r1 => "brainpoolP256r1",
            Self::BrainpoolP384r1 => "brainpoolP384r1",
        }
    }

    /// The key of the certificate fingerprint for this curve in QR codes.
    const fn qr_key(self) -> &'static str {
        match self {
            Self::Secp256r1 => "FPH256",
            Self::BrainpoolP256r1 => "BFPH256",
            Self::BrainpoolP384r1 => "B2FPH256",
        }
    }

    fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|curve| curve.as_str() == name)
    }
}

/// What devZ needs to know about devA to ask it for trust, e.g. from devA's QR code
/// ([`QrCode::pairing_target`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairingTarget {
    /// devA's SHIP ID.
    pub ship_id: String,
    /// The fingerprint of devA's certificate.
    pub fingerprint: Fingerprint,
    /// devA's secret.
    pub secret: PairingSecret,
    /// devA's SKI, if known; devZ can then find devA via mDNS by it.
    pub ski: Option<Ski>,
}

/// A value is not the expected number of hex digits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("expected a hexadecimal value of the right length")]
pub struct ParseHexError;

/// Which letter case hex digits may have.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Case {
    /// Either, as users type and QR codes may hold.
    Any,
    /// Uppercase only, as TXT records require (section 5.4).
    Upper,
}

fn parse_hex<const N: usize>(text: &str, case: Case) -> Result<[u8; N], ParseHexError> {
    let digits = text.as_bytes();
    if digits.len() != 2 * N {
        return Err(ParseHexError);
    }
    let digit = |c: u8| -> Result<u8, ParseHexError> {
        match c {
            b'0'..=b'9' => Ok(c - b'0'),
            b'A'..=b'F' => Ok(c - b'A' + 10),
            b'a'..=b'f' if case == Case::Any => Ok(c - b'a' + 10),
            _ => Err(ParseHexError),
        }
    };
    let mut bytes = [0; N];
    for (byte, pair) in bytes.iter_mut().zip(digits.chunks_exact(2)) {
        if let [high, low] = pair {
            *byte = digit(*high)? << 4 | digit(*low)?;
        }
    }
    Ok(bytes)
}

fn write_hex(f: &mut fmt::Formatter<'_>, bytes: &[u8]) -> fmt::Result {
    bytes.iter().try_for_each(|byte| write!(f, "{byte:02X}"))
}

fn hex_string(bytes: &[u8]) -> String {
    use fmt::Write as _;
    let mut text = String::with_capacity(2 * bytes.len());
    for byte in bytes {
        // Writing to a String cannot fail.
        let _ = write!(text, "{byte:02X}");
    }
    text
}

/// The digest of a request: HMAC-SHA256 keyed with the secret followed by the nonce
/// (section 7.3), over `message` (section 7.4).
fn compute_digest(secret: &PairingSecret, nonce: &Nonce, message: &str) -> Digest {
    Digest(mac(secret, nonce, message).finalize().into_bytes().into())
}

/// Whether `digest` authenticates `message` with this secret, compared in constant
/// time.
fn verify_digest(secret: &PairingSecret, nonce: &Nonce, message: &str, digest: &Digest) -> bool {
    mac(secret, nonce, message).verify_slice(&digest.0).is_ok()
}

fn mac(secret: &PairingSecret, nonce: &Nonce, message: &str) -> Hmac<Sha256> {
    let mut key = [0; 32];
    key[..16].copy_from_slice(&secret.0);
    key[16..].copy_from_slice(&nonce.0);
    #[expect(clippy::expect_used, reason = "HMAC takes keys of any length")]
    let mut mac = Hmac::<Sha256>::new_from_slice(&key).expect("HMAC takes keys of any length");
    mac.update(message.as_bytes());
    mac
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SHIP Pairing Service TS 1.0.0, Annex A.
    pub(super) mod annex_a {
        pub(crate) const FOR_ID: &str = "i:983327_u:C8277H008F-3";
        pub(crate) const FOR_PAR: &str =
            "C74B7855D3479415F62CC01E5F6D9A93EBC676057D85417ADA16FD1384338943";
        pub(crate) const FOR_SKI: &str = "a80556a243f57ca17b0d577a59b711b79eb4856c";
        pub(crate) const SECRET: &str = "7A37DCF81BDB50F8E92CFA4160CCB3DE";
        pub(crate) const TRUST_ID: &str = "i:46925_u:43652bk-2-gt1";
        pub(crate) const TRUST_PAR: &str =
            "2CC72E781F7A7D2A08D50196C50FEDF0F7BA583F43F76C8C0DDEC9EEF0D005B4";
        pub(crate) const TRUST_NONCE: &str = "BDCEE427FA7208DF3C1F2A749BA6F4D4";
        pub(crate) const DIGEST: &str =
            "BCBB62B2176DA2CEE545784CEB1F2A55E049451B12A549C98E8CA213F001DA25";
    }

    #[test]
    fn hex_values_round_trip() {
        let fingerprint: Fingerprint = annex_a::FOR_PAR.parse().unwrap();
        assert_eq!(fingerprint.to_string(), annex_a::FOR_PAR);
        assert_eq!(
            annex_a::FOR_PAR.to_lowercase().parse::<Fingerprint>(),
            Ok(fingerprint)
        );
        assert_eq!(
            parse_hex::<32>(&annex_a::FOR_PAR.to_lowercase(), Case::Upper),
            Err(ParseHexError)
        );
        assert_eq!("ABC".parse::<Fingerprint>(), Err(ParseHexError));
        let secret: PairingSecret = annex_a::SECRET.parse().unwrap();
        assert_eq!(secret.to_hex(), annex_a::SECRET);
        assert_eq!(format!("{secret:?}"), "PairingSecret(..)");
    }

    #[test]
    fn fingerprints_hash_the_certificate() {
        // SHA-256 of the empty input.
        assert_eq!(
            Fingerprint::of_certificate(b"").to_string(),
            "E3B0C44298FC1C149AFBF4C8996FB92427AE41E4649B934CA495991B7852B855"
        );
    }
}
