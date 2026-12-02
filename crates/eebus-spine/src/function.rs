//! SPINE functions: the data of a feature, and the operations allowed on it.

use core::time::Duration;

use eebus_spine_model::{
    DataChoiceGroup, ElementTagType, FunctionType, PossibleOperationsReadType,
    PossibleOperationsType, PossibleOperationsWriteType,
};

/// The function that `data` is an instance of.
#[must_use]
pub fn function_of(data: &DataChoiceGroup) -> FunctionType {
    FunctionType::from(data.element_name().to_owned())
}

/// An empty instance of `function`, as sent in a read request for the full function
/// (SPINE TS 5.3.4), or `None` if the function cannot be empty.
#[must_use]
pub fn empty_function(function: &FunctionType) -> Option<DataChoiceGroup> {
    let mut document = serde_json::Map::new();
    document.insert(
        function.as_str().to_owned(),
        serde_json::Value::Array(Vec::new()),
    );
    eebus_json::from_value(serde_json::Value::Object(document)).ok()
}

/// How far an operation is permitted on a function (SPINE TS 7.1.1.5.5).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Access {
    /// Not permitted.
    #[default]
    None,
    /// Permitted for the full function.
    Full,
    /// Permitted for the full function and restricted (partial) exchanges.
    Partial,
}

impl Access {
    /// Whether the operation is permitted at all.
    #[must_use]
    pub const fn is_allowed(self) -> bool {
        !matches!(self, Self::None)
    }

    /// Whether restricted exchanges are permitted.
    #[must_use]
    pub const fn allows_partial(self) -> bool {
        matches!(self, Self::Partial)
    }

    fn from_wire(present: bool, partial: bool) -> Self {
        match (present, partial) {
            (false, _) => Self::None,
            (true, false) => Self::Full,
            (true, true) => Self::Partial,
        }
    }
}

/// The operations a server feature permits on one of its functions (SPINE TS
/// 7.1.1.5.5).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Operations {
    /// Reading.
    pub read: Access,
    /// Writing.
    pub write: Access,
}

impl Operations {
    /// No operation: the function is only used with calls or notifications.
    pub const NONE: Self = Self {
        read: Access::None,
        write: Access::None,
    };
    /// Full reads.
    pub const READ: Self = Self {
        read: Access::Full,
        write: Access::None,
    };
    /// Full reads and writes.
    pub const READ_WRITE: Self = Self {
        read: Access::Full,
        write: Access::Full,
    };
}

impl From<Operations> for PossibleOperationsType {
    fn from(operations: Operations) -> Self {
        let partial = |access: Access| access.allows_partial().then_some(ElementTagType {});
        Self {
            read: operations
                .read
                .is_allowed()
                .then(|| PossibleOperationsReadType {
                    partial: partial(operations.read),
                }),
            write: operations
                .write
                .is_allowed()
                .then(|| PossibleOperationsWriteType {
                    partial: partial(operations.write),
                }),
        }
    }
}

impl From<&PossibleOperationsType> for Operations {
    fn from(operations: &PossibleOperationsType) -> Self {
        Self {
            read: Access::from_wire(
                operations.read.is_some(),
                operations
                    .read
                    .as_ref()
                    .is_some_and(|read| read.partial.is_some()),
            ),
            write: Access::from_wire(
                operations.write.is_some(),
                operations
                    .write
                    .as_ref()
                    .is_some_and(|write| write.partial.is_some()),
            ),
        }
    }
}

/// Parses an `xs:duration` without years and months, e.g. `PT10S` or `P1DT2H`, as
/// used for `maxResponseDelay`.
#[must_use]
pub fn parse_duration(text: &str) -> Option<Duration> {
    let text = text.strip_prefix('P')?;
    let (date, time) = text.split_once('T').unwrap_or((text, ""));
    let mut seconds = 0.0;
    for (part, units) in [
        (date, &[('D', 86_400.0)][..]),
        (time, &[('H', 3_600.0), ('M', 60.0), ('S', 1.0)][..]),
    ] {
        let mut rest = part;
        for (unit, factor) in units {
            if let Some((number, tail)) = rest.split_once(*unit) {
                seconds += number.parse::<f64>().ok()? * factor;
                rest = tail;
            }
        }
        if !rest.is_empty() {
            return None;
        }
    }
    Duration::try_from_secs_f64(seconds).ok()
}

#[cfg(test)]
mod tests {
    use eebus_spine_model::{NodeManagementDetailedDiscoveryDataType, ResultDataType};

    use super::*;

    #[test]
    fn empty_functions_match_their_names() {
        let empty = empty_function(&FunctionType::NodeManagementDetailedDiscoveryData).unwrap();
        assert_eq!(
            empty,
            DataChoiceGroup::NodeManagementDetailedDiscoveryData(
                NodeManagementDetailedDiscoveryDataType::default()
            )
        );
        assert_eq!(
            function_of(&empty),
            FunctionType::NodeManagementDetailedDiscoveryData
        );
        let result = DataChoiceGroup::ResultData(ResultDataType::default());
        assert_eq!(function_of(&result), FunctionType::ResultData);
    }

    #[test]
    fn operations_round_trip() {
        let operations = Operations {
            read: Access::Full,
            write: Access::Partial,
        };
        let wire = PossibleOperationsType::from(operations);
        assert_eq!(Operations::from(&wire), operations);
    }

    #[test]
    fn parses_durations() {
        assert_eq!(parse_duration("PT10S"), Some(Duration::from_secs(10)));
        assert_eq!(
            parse_duration("PT1M30.5S"),
            Some(Duration::from_millis(90_500))
        );
        assert_eq!(parse_duration("P1DT2H"), Some(Duration::from_secs(93_600)));
        assert_eq!(parse_duration("10S"), None);
        assert_eq!(parse_duration("PT10X"), None);
    }
}
