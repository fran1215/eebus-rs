//! Subject Key Identifier of a SHIP node (SHIP TS 12.2).

use core::fmt;
use core::str::FromStr;

/// The 20-byte Subject Key Identifier that identifies a SHIP node's public key.
///
/// It is derived from the node certificate as in RFC 3280, 4.2.1.2 method (1): the
/// SHA-1 hash of the `subjectPublicKey` bit string. Computing it from a certificate is
/// the transport layer's job; this type only stores, parses and formats it.
///
/// - [`Display`](fmt::Display) gives 40 lowercase hex digits, as used in the mDNS
///   TXT record and for comparisons.
/// - [`Ski::to_user_string`] gives the grouped form for users (`XXXX XXXX ...`).
/// - [`FromStr`] accepts upper or lower case, with or without spaces.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Ski([u8; 20]);

impl Ski {
    /// Length of an SKI in bytes.
    pub const LEN: usize = 20;

    /// The SKI with these bytes.
    #[must_use]
    pub const fn from_bytes(bytes: [u8; Self::LEN]) -> Self {
        Self(bytes)
    }

    /// The bytes of the SKI.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; Self::LEN] {
        &self.0
    }

    /// Grouped upper-case form for display to users (SHIP TS 12.2), e.g.
    /// `1234 AAAA FFFF 1111 CCCC 3333 EEEE DDDD 9999 2222`.
    #[must_use]
    pub fn to_user_string(&self) -> String {
        crate::group_by_four(&format!("{self:X}"))
    }
}

impl fmt::Display for Ski {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::LowerHex::fmt(self, f)
    }
}

impl fmt::LowerHex for Ski {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|byte| write!(f, "{byte:02x}"))
    }
}

impl fmt::UpperHex for Ski {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|byte| write!(f, "{byte:02X}"))
    }
}

impl fmt::Debug for Ski {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Ski({self})")
    }
}

/// Error parsing a [`Ski`] from text.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("an SKI must be 40 hexadecimal digits (spaces allowed)")]
pub struct ParseSkiError;

impl FromStr for Ski {
    type Err = ParseSkiError;

    fn from_str(text: &str) -> Result<Self, ParseSkiError> {
        let mut digits = text.chars().filter(|c| *c != ' ').map(|c| c.to_digit(16));
        let mut bytes = [0u8; Self::LEN];
        for byte in &mut bytes {
            let (Some(Some(high)), Some(Some(low))) = (digits.next(), digits.next()) else {
                return Err(ParseSkiError);
            };
            // Both digits are < 16, so the value always fits in a byte.
            *byte = u8::try_from(high * 16 + low).map_err(|_| ParseSkiError)?;
        }
        match digits.next() {
            None => Ok(Self(bytes)),
            Some(_) => Err(ParseSkiError),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPEC_EXAMPLE: &str = "1234AAAAFFFF1111CCCC3333EEEEDDDD99992222";

    #[test]
    fn parses_and_formats_spec_example() {
        let ski: Ski = SPEC_EXAMPLE.parse().unwrap();
        assert_eq!(ski.to_string(), SPEC_EXAMPLE.to_lowercase());
        assert_eq!(
            ski.to_user_string(),
            "1234 AAAA FFFF 1111 CCCC 3333 EEEE DDDD 9999 2222"
        );
        assert_eq!(ski.to_user_string().parse::<Ski>().unwrap(), ski);
    }

    #[test]
    fn rejects_wrong_length_or_digits() {
        assert_eq!("".parse::<Ski>(), Err(ParseSkiError));
        assert_eq!(SPEC_EXAMPLE[..38].parse::<Ski>(), Err(ParseSkiError));
        assert_eq!(
            format!("{SPEC_EXAMPLE}00").parse::<Ski>(),
            Err(ParseSkiError)
        );
        assert_eq!(
            SPEC_EXAMPLE.replace('A', "G").parse::<Ski>(),
            Err(ParseSkiError)
        );
    }
}
