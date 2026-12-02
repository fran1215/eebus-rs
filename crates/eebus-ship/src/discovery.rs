//! DNS-SD/mDNS description of a SHIP node (SHIP TS 7), without I/O.
//!
//! A SHIP node announces the service type [`MDNS_SERVICE_TYPE`](crate::MDNS_SERVICE_TYPE)
//! with an SRV record (host name and port) and a TXT record whose content is
//! [`TxtRecord`]. Announcing and browsing is the job of an mDNS implementation; this
//! module builds and validates the TXT record and reads the ones received.

use crate::Ski;

/// Value of the `txtvers` key defined by SHIP TS 1.0.
const TXT_VERSION: &str = "1";
/// Maximum length of the `id` value.
const MAX_ID_LEN: usize = 63;
/// Maximum length of the `path` value.
const MAX_PATH_LEN: usize = 32;
/// Maximum length of the `brand`, `type` and `model` values. With these limits a
/// record stays far below the 400 bytes SHIP TS 7.3.2 allows.
const MAX_DESCRIPTION_LEN: usize = 32;

/// The TXT record of a SHIP node (SHIP TS 7.3.2, Tables 2 and 3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TxtRecord {
    /// SHIP ID (`id`): globally unique, at most 63 bytes, starting with an
    /// abbreviation of the manufacturer, e.g. `EXAMPLEBRAND-EEB01M3EU-001122334455`.
    pub id: String,
    /// WebSocket path (`path`), 1 to 32 bytes, e.g. `/ship/`.
    pub path: String,
    /// SKI of the node's public key (`ski`).
    pub ski: Ski,
    /// Whether auto accept is active (`register`).
    pub register: bool,
    /// Brand (`brand`), at most 32 bytes.
    pub brand: Option<String>,
    /// Device type (`type`), at most 32 bytes, e.g. `Dishwasher`.
    pub device_type: Option<String>,
    /// Model (`model`), at most 32 bytes.
    pub model: Option<String>,
}

/// Error building or reading a [`TxtRecord`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum TxtError {
    /// `txtvers` is missing or not 1: SHIP TS 7.3.2 requires such records to be
    /// ignored.
    #[error("TXT record without txtvers=1")]
    UnsupportedVersion,
    /// A mandatory key is missing.
    #[error("TXT record without `{0}`")]
    Missing(&'static str),
    /// A value cannot be parsed (`ski`, `register`).
    #[error("invalid `{0}` in TXT record")]
    Invalid(&'static str),
    /// A value is empty or longer than SHIP TS 7.3.2 allows.
    #[error("`{0}` in TXT record has an invalid length")]
    Length(&'static str),
}

impl TxtRecord {
    /// The key/value pairs to announce, in order (`txtvers` comes first).
    ///
    /// # Errors
    ///
    /// [`TxtError::Length`] if a value is empty (except the optional ones, which are
    /// left out when empty) or too long.
    pub fn to_pairs(&self) -> Result<Vec<(&'static str, String)>, TxtError> {
        check_len("id", &self.id, MAX_ID_LEN)?;
        check_len("path", &self.path, MAX_PATH_LEN)?;
        let mut pairs = vec![
            ("txtvers", TXT_VERSION.to_owned()),
            ("id", self.id.clone()),
            ("path", self.path.clone()),
            ("ski", self.ski.to_string()),
            ("register", self.register.to_string()),
        ];
        for (key, value) in [
            ("brand", &self.brand),
            ("type", &self.device_type),
            ("model", &self.model),
        ] {
            if let Some(value) = value.as_ref().filter(|value| !value.is_empty()) {
                check_len(key, value, MAX_DESCRIPTION_LEN)?;
                pairs.push((key, value.clone()));
            }
        }
        Ok(pairs)
    }

    /// Reads a received TXT record. Unknown keys are ignored, and so are length limits,
    /// to accept slightly non-conforming peers.
    ///
    /// # Errors
    ///
    /// [`TxtError::UnsupportedVersion`] unless `txtvers` is 1 (the record must then be
    /// ignored), [`TxtError::Missing`] for a missing mandatory key and
    /// [`TxtError::Invalid`] for an unreadable `ski` or `register`.
    pub fn from_pairs<'a>(
        pairs: impl IntoIterator<Item = (&'a str, &'a str)>,
    ) -> Result<Self, TxtError> {
        let (mut version, mut id, mut path, mut ski, mut register) = (None, None, None, None, None);
        let (mut brand, mut device_type, mut model) = (None, None, None);
        for (key, value) in pairs {
            // DNS-SD keys are case-insensitive (RFC 6763, 6.4).
            let slot = match key.to_ascii_lowercase().as_str() {
                "txtvers" => &mut version,
                "id" => &mut id,
                "path" => &mut path,
                "ski" => &mut ski,
                "register" => &mut register,
                "brand" => &mut brand,
                "type" => &mut device_type,
                "model" => &mut model,
                _ => continue,
            };
            // RFC 6763, 6.4: only the first occurrence of a key counts.
            slot.get_or_insert(value);
        }
        if version != Some(TXT_VERSION) {
            return Err(TxtError::UnsupportedVersion);
        }
        let ski = ski
            .ok_or(TxtError::Missing("ski"))?
            .parse()
            .map_err(|_| TxtError::Invalid("ski"))?;
        let register = match register.ok_or(TxtError::Missing("register"))? {
            value if value.eq_ignore_ascii_case("true") => true,
            value if value.eq_ignore_ascii_case("false") => false,
            _ => return Err(TxtError::Invalid("register")),
        };
        let optional = |value: Option<&str>| value.filter(|v| !v.is_empty()).map(str::to_owned);
        Ok(Self {
            id: id.ok_or(TxtError::Missing("id"))?.to_owned(),
            path: path.ok_or(TxtError::Missing("path"))?.to_owned(),
            ski,
            register,
            brand: optional(brand),
            device_type: optional(device_type),
            model: optional(model),
        })
    }
}

fn check_len(key: &'static str, value: &str, max: usize) -> Result<(), TxtError> {
    if (1..=max).contains(&value.len()) {
        Ok(())
    } else {
        Err(TxtError::Length(key))
    }
}

/// An mDNS instance or host name label derived from free text: at most 63 bytes, cut
/// at a character boundary (SHIP TS 7.1, 7.3).
#[must_use]
pub fn dns_label(text: &str) -> String {
    let mut label = String::with_capacity(text.len().min(63));
    for c in text.chars() {
        if label.len() + c.len_utf8() > 63 {
            break;
        }
        label.push(c);
    }
    label
}

#[cfg(test)]
mod tests {
    use super::*;

    fn example() -> TxtRecord {
        TxtRecord {
            id: "EXAMPLEBRAND-EEB01M3EU-001122334455".to_owned(),
            path: "/ship/".to_owned(),
            ski: "1234AAAAFFFF1111CCCC3333EEEEDDDD99992222".parse().unwrap(),
            register: true,
            brand: Some("ExampleBrand".to_owned()),
            device_type: Some("Dishwasher".to_owned()),
            model: Some("EEB01M3EU".to_owned()),
        }
    }

    #[test]
    fn announces_spec_example_with_txtvers_first() {
        let pairs = example().to_pairs().unwrap();
        let text: Vec<String> = pairs.iter().map(|(k, v)| format!("{k}={v}")).collect();
        assert_eq!(
            text,
            [
                "txtvers=1",
                "id=EXAMPLEBRAND-EEB01M3EU-001122334455",
                "path=/ship/",
                "ski=1234aaaaffff1111cccc3333eeeedddd99992222",
                "register=true",
                "brand=ExampleBrand",
                "type=Dishwasher",
                "model=EEB01M3EU",
            ]
        );
    }

    #[test]
    fn reads_received_records() {
        let pairs = example().to_pairs().unwrap();
        let received = pairs
            .iter()
            .map(|(k, v)| (*k, v.as_str()))
            .chain([("unknown", "ignored"), ("ID", "second id is ignored")]);
        assert_eq!(TxtRecord::from_pairs(received).unwrap(), example());

        let minimal = [
            ("txtvers", "1"),
            ("id", "X"),
            ("path", "/"),
            ("ski", "1234AAAAFFFF1111CCCC3333EEEEDDDD99992222"),
            ("register", "false"),
        ];
        let record = TxtRecord::from_pairs(minimal).unwrap();
        assert!(!record.register);
        assert_eq!(record.brand, None);
    }

    #[test]
    fn rejects_other_versions_and_missing_or_invalid_values() {
        let with = |key: &'static str, value: &'static str| {
            let mut pairs = vec![
                ("txtvers", "1"),
                ("id", "X"),
                ("path", "/"),
                ("ski", "1234AAAAFFFF1111CCCC3333EEEEDDDD99992222"),
                ("register", "true"),
            ];
            pairs.retain(|(k, _)| *k != key);
            if !value.is_empty() {
                pairs.push((key, value));
            }
            TxtRecord::from_pairs(pairs)
        };
        assert_eq!(with("txtvers", "2"), Err(TxtError::UnsupportedVersion));
        assert_eq!(with("txtvers", ""), Err(TxtError::UnsupportedVersion));
        assert_eq!(with("path", ""), Err(TxtError::Missing("path")));
        assert_eq!(with("ski", "1234"), Err(TxtError::Invalid("ski")));
        assert_eq!(with("register", "yes"), Err(TxtError::Invalid("register")));
    }

    #[test]
    fn enforces_length_limits_when_announcing() {
        let long = |n| "x".repeat(n);
        let record = TxtRecord {
            id: long(64),
            ..example()
        };
        assert_eq!(record.to_pairs(), Err(TxtError::Length("id")));
        let record = TxtRecord {
            path: String::new(),
            ..example()
        };
        assert_eq!(record.to_pairs(), Err(TxtError::Length("path")));
        let record = TxtRecord {
            model: Some(long(33)),
            ..example()
        };
        assert_eq!(record.to_pairs(), Err(TxtError::Length("model")));
    }

    #[test]
    fn dns_labels_are_cut_at_63_bytes() {
        assert_eq!(dns_label("Dishwasher"), "Dishwasher");
        assert_eq!(dns_label(&"é".repeat(40)).len(), 62);
    }
}
