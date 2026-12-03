//! The identity and pairing secret of an example node, kept in a state directory, so
//! the examples `pairing` and `qr_code` present the same node.

use core::error::Error;
use std::fs;
use std::path::Path;

use eebus_ship::pairing::PairingSecret;
use eebus_ship_tokio::{Identity, openssl};

/// Loads the identity from `dir`, or creates and stores a new one.
pub(crate) fn identity(dir: &Path) -> Result<Identity, Box<dyn Error>> {
    let (certificate, key) = (dir.join("cert.pem"), dir.join("key.pem"));
    if certificate.exists() {
        return Ok(Identity::from_pem(
            &fs::read(certificate)?,
            &fs::read(key)?,
        )?);
    }
    fs::create_dir_all(dir)?;
    let identity = Identity::generate("eebus-rs example")?;
    fs::write(certificate, identity.certificate_pem()?)?;
    fs::write(key, identity.private_key_pem()?)?;
    Ok(identity)
}

/// Loads the pairing secret from `dir`, or creates and stores a random one.
pub(crate) fn secret(dir: &Path) -> Result<PairingSecret, Box<dyn Error>> {
    let path = dir.join("pairing-secret.txt");
    if path.exists() {
        return Ok(fs::read_to_string(path)?.trim().parse()?);
    }
    fs::create_dir_all(dir)?;
    let mut bytes = [0; 16];
    openssl::rand::rand_bytes(&mut bytes)?;
    let secret = PairingSecret::from_bytes(bytes);
    fs::write(path, secret.to_hex())?;
    Ok(secret)
}

/// The SHIP ID of the example node with `identity`.
pub(crate) fn ship_id(identity: &Identity) -> String {
    format!("EEBUSRS-PAIRING-{}", &identity.ski().to_string()[..8])
}
