//! PIN of a SHIP node (SHIP TS 12.5).

use core::fmt;
use core::ops::RangeInclusive;
use core::str::FromStr;

/// The PIN of a SHIP node (SHIP TS 12.5): 8 to 16 hexadecimal digits, a 32 to 64 bit
/// secret that is typically printed on the device label (`5555 AAAA FF`) or included in
/// its QR code.
///
/// A node that has a PIN asks its peers for it ([`OwnPin`](crate::connection::OwnPin));
/// the PIN of a peer is sent with [`Connection::send_pin`](crate::Connection::send_pin).
///
/// - [`FromStr`] accepts upper or lower case, with or without spaces.
/// - PINs compare case-insensitively (SHIP TS 13.4.4.3.2).
/// - [`NodePin::as_str`] gives the transmitted form (upper case, no spaces) and
///   [`NodePin::to_user_string`] the grouped form for users.
/// - [`Debug`](fmt::Debug) hides the digits, and there is no `Display`, so the PIN does
///   not end up in logs by accident.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct NodePin(Box<str>);

const DIGITS: RangeInclusive<usize> = 8..=16;

impl NodePin {
    /// The digits in upper case without spaces, as sent in an SME "PIN input" message.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Grouped form for users (SHIP TS 12.5), e.g. `5555 AAAA FF`.
    #[must_use]
    pub fn to_user_string(&self) -> String {
        crate::group_by_four(&self.0)
    }
}

impl fmt::Debug for NodePin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("NodePin(..)")
    }
}

/// Error parsing a [`NodePin`] from text.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("a PIN must be 8 to 16 hexadecimal digits (spaces allowed)")]
pub struct ParseNodePinError;

impl FromStr for NodePin {
    type Err = ParseNodePinError;

    fn from_str(text: &str) -> Result<Self, ParseNodePinError> {
        let digits: String = text
            .chars()
            .filter(|c| *c != ' ')
            .map(|c| c.to_ascii_uppercase())
            .collect();
        if DIGITS.contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_hexdigit()) {
            Ok(Self(digits.into_boxed_str()))
        } else {
            Err(ParseNodePinError)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_user_and_wire_forms() {
        // SHIP TS 12.5 example of a 40-bit PIN.
        let pin: NodePin = "5555 aaaa ff".parse().unwrap();
        assert_eq!(pin.as_str(), "5555AAAAFF");
        assert_eq!(pin.to_user_string(), "5555 AAAA FF");
        assert_eq!("5555AAAAff".parse::<NodePin>().unwrap(), pin);
    }

    #[test]
    fn rejects_wrong_length_or_digits() {
        for text in ["", "1234567", "12345678123456781", "1234567G", "1234-5678"] {
            assert_eq!(text.parse::<NodePin>(), Err(ParseNodePinError), "{text}");
        }
        assert!("12345678".parse::<NodePin>().is_ok());
        assert!("1234567812345678".parse::<NodePin>().is_ok());
    }

    #[test]
    fn debug_hides_the_digits() {
        let pin: NodePin = "12ABC34D".parse().unwrap();
        assert_eq!(format!("{pin:?}"), "NodePin(..)");
    }
}
