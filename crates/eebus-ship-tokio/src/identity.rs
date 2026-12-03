//! The certificate and key of a SHIP node (SHIP TS 12.1, 12.2).

use core::fmt;

use eebus_ship::Ski;
use eebus_ship::pairing::Fingerprint;
use openssl::asn1::Asn1Time;
use openssl::bn::{BigNum, MsbOption};
use openssl::ec::{EcGroup, EcKey};
use openssl::error::ErrorStack;
use openssl::hash::MessageDigest;
use openssl::nid::Nid;
use openssl::pkey::{HasPublic, PKey, PKeyRef, Private};
use openssl::x509::extension::{BasicConstraints, KeyUsage, SubjectKeyIdentifier};
use openssl::x509::{X509, X509NameBuilder, X509Ref};

/// Validity of generated certificates. SHIP does not evaluate certificate lifetimes
/// (SHIP TS 12.1.1), so this only has to outlive the device.
const VALIDITY_DAYS: u32 = 365 * 30;

/// Error creating, loading or inspecting an [`Identity`] or a peer certificate.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum IdentityError {
    /// OpenSSL reported an error.
    #[error("OpenSSL error")]
    OpenSsl(#[from] ErrorStack),
    /// The private key does not belong to the certificate.
    #[error("the private key does not belong to the certificate")]
    KeyMismatch,
    /// SHIP TS 9.1 requires ECDSA keys on the secp256r1 (P-256) curve.
    #[error("the certificate key is not an ECDSA P-256 key")]
    UnsupportedKey,
    /// The public key of the certificate could not be read.
    #[error("malformed public key in the certificate")]
    MalformedPublicKey,
}

/// The certificate and private key of this SHIP node, and the [`Ski`] that identifies
/// it.
///
/// SHIP TS 12.2 requires the SKI (and so the key) to stay the same across restarts: it
/// is what peers trust. Generate the identity once, store it with
/// [`Identity::certificate_pem`] and [`Identity::private_key_pem`], and load it with
/// [`Identity::from_pem`] afterwards.
#[derive(Clone)]
pub struct Identity {
    certificate: X509,
    private_key: PKey<Private>,
    ski: Ski,
    fingerprint: Fingerprint,
}

impl fmt::Debug for Identity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Identity")
            .field("ski", &self.ski)
            .finish_non_exhaustive()
    }
}

impl Identity {
    /// Generates a self-signed certificate for a new ECDSA P-256 key.
    ///
    /// The certificate carries the Subject Key Identifier extension, which other
    /// implementations (such as eebus-go) read to identify the node. `common_name` is
    /// informative only: SHIP nodes ignore it (SHIP TS 12.1.1).
    ///
    /// # Errors
    ///
    /// [`IdentityError::OpenSsl`] if OpenSSL fails.
    pub fn generate(common_name: &str) -> Result<Self, IdentityError> {
        let group = EcGroup::from_curve_name(Nid::X9_62_PRIME256V1)?;
        let private_key = PKey::from_ec_key(EcKey::generate(&group)?)?;

        let mut name = X509NameBuilder::new()?;
        name.append_entry_by_nid(Nid::COMMONNAME, common_name)?;
        let name = name.build();

        let mut serial = BigNum::new()?;
        serial.rand(127, MsbOption::MAYBE_ZERO, false)?;

        let mut builder = X509::builder()?;
        builder.set_version(2)?;
        let serial = serial.to_asn1_integer()?;
        builder.set_serial_number(&serial)?;
        builder.set_subject_name(&name)?;
        builder.set_issuer_name(&name)?;
        builder.set_pubkey(&private_key)?;
        let (not_before, not_after) = (
            Asn1Time::days_from_now(0)?,
            Asn1Time::days_from_now(VALIDITY_DAYS)?,
        );
        builder.set_not_before(&not_before)?;
        builder.set_not_after(&not_after)?;
        builder.append_extension(BasicConstraints::new().critical().ca().build()?)?;
        builder.append_extension(
            KeyUsage::new()
                .critical()
                .digital_signature()
                .key_cert_sign()
                .build()?,
        )?;
        // OpenSSL derives it with RFC 3280 method (1), as SHIP TS 12.2 requires.
        let ski_extension =
            SubjectKeyIdentifier::new().build(&builder.x509v3_context(None, None))?;
        builder.append_extension(ski_extension)?;
        builder.sign(&private_key, MessageDigest::sha256())?;

        Self::new(builder.build(), private_key)
    }

    /// Loads a certificate and its private key, both PEM encoded.
    ///
    /// # Errors
    ///
    /// [`IdentityError::OpenSsl`] for malformed PEM, [`IdentityError::KeyMismatch`]
    /// if the key does not belong to the certificate and
    /// [`IdentityError::UnsupportedKey`] for a key other than ECDSA P-256.
    pub fn from_pem(certificate: &[u8], private_key: &[u8]) -> Result<Self, IdentityError> {
        Self::new(
            X509::from_pem(certificate)?,
            PKey::private_key_from_pem(private_key)?,
        )
    }

    fn new(certificate: X509, private_key: PKey<Private>) -> Result<Self, IdentityError> {
        if !certificate.public_key()?.public_eq(&private_key) {
            return Err(IdentityError::KeyMismatch);
        }
        let ski = ski_of(&certificate)?;
        let fingerprint = fingerprint_of(&certificate)?;
        Ok(Self {
            certificate,
            private_key,
            ski,
            fingerprint,
        })
    }

    /// The SKI of this node: show it to users (SHIP TS 12.2) and announce it via mDNS.
    #[must_use]
    pub const fn ski(&self) -> Ski {
        self.ski
    }

    /// The SHA-256 fingerprint of the certificate, which identifies the node in the
    /// SHIP Pairing Service.
    #[must_use]
    pub const fn fingerprint(&self) -> Fingerprint {
        self.fingerprint
    }

    /// The certificate.
    #[must_use]
    pub fn certificate(&self) -> &X509Ref {
        &self.certificate
    }

    /// The private key. Keep it secret.
    #[must_use]
    pub fn private_key(&self) -> &PKeyRef<Private> {
        &self.private_key
    }

    /// The certificate in PEM format.
    ///
    /// # Errors
    ///
    /// [`IdentityError::OpenSsl`] if OpenSSL fails.
    pub fn certificate_pem(&self) -> Result<Vec<u8>, IdentityError> {
        Ok(self.certificate.to_pem()?)
    }

    /// The private key in PEM format (PKCS #8, unencrypted). Store it securely.
    ///
    /// # Errors
    ///
    /// [`IdentityError::OpenSsl`] if OpenSSL fails.
    pub fn private_key_pem(&self) -> Result<Vec<u8>, IdentityError> {
        Ok(self.private_key.private_key_to_pem_pkcs8()?)
    }
}

/// The SKI of a certificate: the SHA-1 hash of its `subjectPublicKey` (RFC 3280,
/// 4.2.1.2 method (1)), which must be an ECDSA P-256 key.
///
/// The SKI is computed from the key rather than read from the certificate's Subject
/// Key Identifier extension: the extension of a self-signed certificate is whatever
/// its creator wrote, while the key is proven by the TLS handshake.
///
/// # Errors
///
/// [`IdentityError::UnsupportedKey`] for other keys, [`IdentityError::OpenSsl`] or
/// [`IdentityError::MalformedPublicKey`] if the key cannot be read.
pub fn ski_of(certificate: &X509Ref) -> Result<Ski, IdentityError> {
    let key = certificate.public_key()?;
    if !is_p256(&key) {
        return Err(IdentityError::UnsupportedKey);
    }
    let spki = key.public_key_to_der()?;
    let public_key = subject_public_key(&spki).ok_or(IdentityError::MalformedPublicKey)?;
    Ok(Ski::from_bytes(openssl::sha::sha1(public_key)))
}

/// The SHA-256 fingerprint of a certificate (its DER encoding), which identifies a
/// node in the SHIP Pairing Service.
///
/// # Errors
///
/// [`IdentityError::OpenSsl`] if the certificate cannot be encoded.
pub fn fingerprint_of(certificate: &X509Ref) -> Result<Fingerprint, IdentityError> {
    Ok(Fingerprint::of_certificate(&certificate.to_der()?))
}

fn is_p256<T: HasPublic>(key: &PKeyRef<T>) -> bool {
    key.ec_key()
        .is_ok_and(|key| key.group().curve_name() == Some(Nid::X9_62_PRIME256V1))
}

/// The content of the `subjectPublicKey` BIT STRING of a DER `SubjectPublicKeyInfo`
/// (`SEQUENCE { algorithm AlgorithmIdentifier, subjectPublicKey BIT STRING }`).
fn subject_public_key(spki: &[u8]) -> Option<&[u8]> {
    const SEQUENCE: u8 = 0x30;
    const BIT_STRING: u8 = 0x03;
    let (SEQUENCE, info, _) = der_element(spki)? else {
        return None;
    };
    let (SEQUENCE, _, rest) = der_element(info)? else {
        return None;
    };
    let (BIT_STRING, bits, _) = der_element(rest)? else {
        return None;
    };
    // The first octet counts the unused bits of the last octet; keys use all bits.
    match bits.split_first()? {
        (0, key) => Some(key),
        _ => None,
    }
}

/// Splits off one DER element: `(tag, contents, rest)`.
fn der_element(input: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let (&tag, input) = input.split_first()?;
    let (&first, input) = input.split_first()?;
    let (len, input) = if first < 0x80 {
        (usize::from(first), input)
    } else {
        let octets = usize::from(first & 0x7f);
        if octets == 0 || octets > size_of::<usize>() {
            return None;
        }
        let (len, input) = input.split_at_checked(octets)?;
        let len = len
            .iter()
            .fold(0, |len: usize, octet| (len << 8) | usize::from(*octet));
        (len, input)
    };
    let (contents, rest) = input.split_at_checked(len)?;
    Some((tag, contents, rest))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_certificate_carries_its_ski() {
        let identity = Identity::generate("test").unwrap();
        // The extension written by OpenSSL matches the SKI computed from the key.
        let extension = identity.certificate().subject_key_id().unwrap();
        assert_eq!(extension.as_slice(), identity.ski().as_bytes());
    }

    #[test]
    fn pem_round_trip_keeps_the_ski() {
        let identity = Identity::generate("test").unwrap();
        let loaded = Identity::from_pem(
            &identity.certificate_pem().unwrap(),
            &identity.private_key_pem().unwrap(),
        )
        .unwrap();
        assert_eq!(loaded.ski(), identity.ski());

        let other = Identity::generate("other").unwrap();
        assert!(matches!(
            Identity::from_pem(
                &identity.certificate_pem().unwrap(),
                &other.private_key_pem().unwrap()
            ),
            Err(IdentityError::KeyMismatch)
        ));
    }

    #[test]
    fn debug_does_not_show_the_key() {
        let identity = Identity::generate("test").unwrap();
        let debug = format!("{identity:?}");
        assert!(debug.starts_with("Identity { ski: Ski(") && debug.ends_with(", .. }"));
    }

    #[test]
    fn rejects_other_curves() {
        let group = EcGroup::from_curve_name(Nid::SECP384R1).unwrap();
        let key = PKey::from_ec_key(EcKey::generate(&group).unwrap()).unwrap();
        let mut builder = X509::builder().unwrap();
        builder.set_pubkey(&key).unwrap();
        builder.sign(&key, MessageDigest::sha256()).unwrap();
        assert!(matches!(
            ski_of(&builder.build()),
            Err(IdentityError::UnsupportedKey)
        ));
    }
}
