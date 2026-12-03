//! The SHIP QR code (SHIP TS 12.6), with the fields of the pairing service (Annex A.1).

use core::fmt::Write as _;
use core::str::FromStr;

use super::{Curve, Fingerprint, PairingSecret, PairingTarget};
use crate::{NodePin, Ski};

/// The content of a SHIP node's QR code: `SHIP;` followed by `KEY:value;` fields and
/// `ENDSHIP;`, e.g.
///
/// ```text
/// SHIP;SKI:A805 56A2 43F5 7CA1 7B0D 577A 59B7 11B7 9EB4 856C;ID:i:983327_u:C8277H008F-3;
/// FPH256:C74B7855D3479415F62CC01E5F6D9A93EBC676057D85417ADA16FD1384338943;
/// SPSEC:7A37DCF81BDB50F8E92CFA4160CCB3DE;ENDSHIP;
/// ```
///
/// SHIP TS 12.6 defines `SKI`, `PIN`, `ID`, `BRAND`, `TYPE` and `MODEL`; the pairing
/// service adds `SERIAL`, `CAT`, the certificate fingerprints (`FPH256` for secp256r1,
/// `BFPH256`, `B2FPH256`) and the secret `SPSEC` of devA. Parsing accepts codes with or
/// without `ENDSHIP;` and ignores unknown fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QrCode {
    /// The node's SKI.
    pub ski: Ski,
    /// The node's PIN, if it has one.
    pub pin: Option<NodePin>,
    /// The SHIP ID, needed for pairing.
    pub ship_id: Option<String>,
    /// Brand.
    pub brand: Option<String>,
    /// Device type.
    pub device_type: Option<String>,
    /// Model.
    pub model: Option<String>,
    /// Serial number.
    pub serial: Option<String>,
    /// Device category.
    pub category: Option<String>,
    /// Fingerprints of the node's certificates, one per curve.
    pub fingerprints: Vec<(Curve, Fingerprint)>,
    /// devA's pairing secret.
    pub secret: Option<PairingSecret>,
}

impl QrCode {
    /// A QR code with only the SKI.
    #[must_use]
    pub const fn new(ski: Ski) -> Self {
        Self {
            ski,
            pin: None,
            ship_id: None,
            brand: None,
            device_type: None,
            model: None,
            serial: None,
            category: None,
            fingerprints: Vec::new(),
            secret: None,
        }
    }

    /// What devZ needs to pair with this node: the SHIP ID, the secp256r1 fingerprint
    /// (or the first one given) and the secret; `None` if any is missing.
    #[must_use]
    pub fn pairing_target(&self) -> Option<PairingTarget> {
        let fingerprint = Curve::ALL.into_iter().find_map(|curve| {
            self.fingerprints
                .iter()
                .find(|(found, _)| *found == curve)
                .map(|(_, fingerprint)| *fingerprint)
        })?;
        Some(PairingTarget {
            ship_id: self.ship_id.clone()?,
            fingerprint,
            secret: self.secret.clone()?,
            ski: Some(self.ski),
        })
    }

    /// The text to put into the QR code.
    ///
    /// # Errors
    ///
    /// [`QrError::Separator`] if a text field contains `;`.
    pub fn encode(&self) -> Result<String, QrError> {
        let mut text = format!("SHIP;SKI:{};", self.ski.to_user_string());
        if let Some(pin) = &self.pin {
            // Writing to a String cannot fail.
            let _ = write!(text, "PIN:{};", pin.to_user_string());
        }
        for (key, value) in [
            ("ID", &self.ship_id),
            ("BRAND", &self.brand),
            ("TYPE", &self.device_type),
            ("MODEL", &self.model),
            ("SERIAL", &self.serial),
            ("CAT", &self.category),
        ] {
            if let Some(value) = value {
                if value.contains(';') {
                    return Err(QrError::Separator(key));
                }
                let _ = write!(text, "{key}:{value};");
            }
        }
        for (curve, fingerprint) in &self.fingerprints {
            let _ = write!(text, "{}:{fingerprint};", curve.qr_key());
        }
        if let Some(secret) = &self.secret {
            let _ = write!(text, "SPSEC:{};", secret.to_hex());
        }
        text.push_str("ENDSHIP;");
        Ok(text)
    }
}

impl FromStr for QrCode {
    type Err = QrError;

    fn from_str(text: &str) -> Result<Self, QrError> {
        let content = text.trim().strip_prefix("SHIP;").ok_or(QrError::Prefix)?;
        let content = content.strip_suffix("ENDSHIP;").unwrap_or(content);
        let mut ski = None;
        let mut code = Self::new(Ski::from_bytes([0; Ski::LEN]));
        for field in content.split(';').filter(|field| !field.is_empty()) {
            let Some((key, value)) = field.split_once(':') else {
                continue;
            };
            let text = || Some(value.to_owned());
            match key {
                "SKI" => ski = Some(value.parse::<Ski>().map_err(|_| QrError::Invalid("SKI"))?),
                "PIN" => {
                    code.pin = Some(value.parse().map_err(|_| QrError::Invalid("PIN"))?);
                }
                "ID" => code.ship_id = text(),
                "BRAND" => code.brand = text(),
                "TYPE" => code.device_type = text(),
                "MODEL" => code.model = text(),
                "SERIAL" => code.serial = text(),
                "CAT" => code.category = text(),
                "SPSEC" => {
                    code.secret = Some(value.parse().map_err(|_| QrError::Invalid("SPSEC"))?);
                }
                key => {
                    if let Some(curve) = Curve::ALL.into_iter().find(|c| c.qr_key() == key) {
                        let fingerprint =
                            value.parse().map_err(|_| QrError::Invalid("fingerprint"))?;
                        code.fingerprints.push((curve, fingerprint));
                    }
                }
            }
        }
        code.ski = ski.ok_or(QrError::Missing("SKI"))?;
        Ok(code)
    }
}

/// A QR code text is not a SHIP QR code, or a field cannot be encoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum QrError {
    /// The text does not start with `SHIP;`.
    #[error("not a SHIP QR code")]
    Prefix,
    /// A mandatory field is missing.
    #[error("the field {0} is missing")]
    Missing(&'static str),
    /// A field value is invalid.
    #[error("the field {0} is invalid")]
    Invalid(&'static str),
    /// A text field contains the separator `;`.
    #[error("the field {0} contains ';'")]
    Separator(&'static str),
}

#[cfg(test)]
mod tests {
    use super::super::tests::annex_a;
    use super::*;

    /// The QR code of devA in Annex A.1.
    const ANNEX_A_QR: &str = "SHIP;SKI:A805 56A2 43F5 7CA1 7B0D 577A 59B7 11B7 9EB4 856C;\
        ID:i:983327_u:C8277H008F-3;BRAND:EXAMPLEBRAND;TYPE:EMS;MODEL:EEB01devA814;\
        SERIAL:C8277H008F-3;CAT:2;\
        FPH256:C74B7855D3479415F62CC01E5F6D9A93EBC676057D85417ADA16FD1384338943;\
        SPSEC:7A37DCF81BDB50F8E92CFA4160CCB3DE;ENDSHIP;";

    #[test]
    fn reads_and_writes_the_qr_code_of_annex_a() {
        let code: QrCode = ANNEX_A_QR.parse().unwrap();
        assert_eq!(code.ski, annex_a::FOR_SKI.parse().unwrap());
        assert_eq!(code.ship_id.as_deref(), Some(annex_a::FOR_ID));
        assert_eq!(code.category.as_deref(), Some("2"));
        let target = code.pairing_target().unwrap();
        assert_eq!(target.fingerprint, annex_a::FOR_PAR.parse().unwrap());
        assert_eq!(target.secret, annex_a::SECRET.parse().unwrap());
        assert_eq!(code.encode().unwrap(), ANNEX_A_QR);
    }

    #[test]
    fn reads_ship_1_0_1_codes() {
        // SHIP TS 12.6: no pairing fields and no `ENDSHIP;`.
        let code: QrCode = "SHIP;SKI:5555 AAAA FFFF 1111 CCCC 3333 EEEE DDDD 9999 2222;\
            PIN:5555 AAAA FF;ID:EXAMPLEBRAND-EEB01M3EU-001122334455;\
            BRAND:EXAMPLEBRAND;TYPE:DISHWASHER;MODEL:EEB01M3EU;"
            .parse()
            .unwrap();
        assert_eq!(code.pin, Some("5555AAAAFF".parse().unwrap()));
        assert_eq!(code.device_type.as_deref(), Some("DISHWASHER"));
        assert_eq!(code.pairing_target(), None);
    }

    #[test]
    fn rejects_invalid_codes() {
        assert_eq!("SKI:5555;".parse::<QrCode>(), Err(QrError::Prefix));
        assert_eq!(
            "SHIP;ID:x;ENDSHIP;".parse::<QrCode>(),
            Err(QrError::Missing("SKI"))
        );
        assert_eq!(
            "SHIP;SKI:A805 56A2;ENDSHIP;".parse::<QrCode>(),
            Err(QrError::Invalid("SKI"))
        );
        let mut code = QrCode::new(annex_a::FOR_SKI.parse().unwrap());
        code.model = Some("A;B".to_owned());
        assert_eq!(code.encode(), Err(QrError::Separator("MODEL")));
    }
}
