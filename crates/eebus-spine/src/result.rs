//! Error numbers of result messages (SPINE TS 5.2.5.2, Resource Specification
//! "Result").

use core::fmt;

/// `errorNumber` of a `resultData` function.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorNumber {
    /// 0: positive acknowledgement.
    NoError,
    /// 1: general error.
    GeneralError,
    /// 2: timeout.
    Timeout,
    /// 3: overload.
    Overload,
    /// 4: the destination address is unknown.
    DestinationUnknown,
    /// 5: the destination is unreachable.
    DestinationUnreachable,
    /// 6: the command is not supported.
    CommandNotSupported,
    /// 7: the command was rejected.
    CommandRejected,
    /// 8: the combination of restricted function exchange options is not supported.
    RestrictedFunctionExchangeCombinationNotSupported,
    /// 9: the command needs a binding.
    BindingIsNecessaryForThisCommand,
    /// Any other value.
    Other(u32),
}

impl ErrorNumber {
    /// Whether this is the positive acknowledgement.
    #[must_use]
    pub const fn is_success(self) -> bool {
        matches!(self, Self::NoError)
    }
}

impl From<u32> for ErrorNumber {
    fn from(number: u32) -> Self {
        match number {
            0 => Self::NoError,
            1 => Self::GeneralError,
            2 => Self::Timeout,
            3 => Self::Overload,
            4 => Self::DestinationUnknown,
            5 => Self::DestinationUnreachable,
            6 => Self::CommandNotSupported,
            7 => Self::CommandRejected,
            8 => Self::RestrictedFunctionExchangeCombinationNotSupported,
            9 => Self::BindingIsNecessaryForThisCommand,
            other => Self::Other(other),
        }
    }
}

impl From<ErrorNumber> for u32 {
    fn from(number: ErrorNumber) -> Self {
        match number {
            ErrorNumber::NoError => 0,
            ErrorNumber::GeneralError => 1,
            ErrorNumber::Timeout => 2,
            ErrorNumber::Overload => 3,
            ErrorNumber::DestinationUnknown => 4,
            ErrorNumber::DestinationUnreachable => 5,
            ErrorNumber::CommandNotSupported => 6,
            ErrorNumber::CommandRejected => 7,
            ErrorNumber::RestrictedFunctionExchangeCombinationNotSupported => 8,
            ErrorNumber::BindingIsNecessaryForThisCommand => 9,
            ErrorNumber::Other(other) => other,
        }
    }
}

impl fmt::Display for ErrorNumber {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self {
            Self::NoError => "no error",
            Self::GeneralError => "general error",
            Self::Timeout => "timeout",
            Self::Overload => "overload",
            Self::DestinationUnknown => "destination unknown",
            Self::DestinationUnreachable => "destination unreachable",
            Self::CommandNotSupported => "command not supported",
            Self::CommandRejected => "command rejected",
            Self::RestrictedFunctionExchangeCombinationNotSupported => {
                "restricted function exchange combination not supported"
            }
            Self::BindingIsNecessaryForThisCommand => "binding is necessary for this command",
            Self::Other(number) => return write!(f, "error {number}"),
        };
        f.write_str(text)
    }
}
