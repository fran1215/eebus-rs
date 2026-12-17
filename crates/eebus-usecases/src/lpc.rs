//! Limitation of Power Consumption (LPC) 1.0.0.
//!
//! An Energy Guard (EG), e.g. the control box of a grid operator, limits the active
//! power a Controllable System (CS) may consume: a heat pump, a charging station, or
//! an energy manager (CEM) that keeps the limit for the whole building.
//!
//! - Scenario 1: the EG writes the active power consumption limit (APCL), with an
//!   optional duration, and activates or deactivates it. The CS accepts or rejects
//!   it, and takes limits and failsafe values only from the entities that announce
//!   the EG actor.
//! - Scenario 2: failsafe values. The CS falls back to the failsafe consumption
//!   active power limit (FCAPL) when it loses the EG, for at least the failsafe
//!   duration minimum (2 to 24 hours). The EG may change both.
//! - Scenario 3: heartbeats. Both send one at least every 60 seconds; a CS that
//!   misses the EG's for 120 seconds goes to its failsafe state.
//! - Scenario 4: the CS's nominal maximum consumption: `powerConsumptionNominalMax`,
//!   or `contractualConsumptionNominalMax` for an energy manager.
//!
//! [`EgLpc`] and [`CsLpc`] implement both actors. The CS state machine follows the
//! requirements of the LPC test specification 1.0.1 (`LPC-TS-xxx`).

mod cs;
mod eg;

use core::ops::RangeInclusive;
use core::time::Duration;
use std::time::SystemTime;

use eebus_spine::model::{
    DeviceConfigurationKeyNameType, DeviceConfigurationKeyValueDataType,
    DeviceConfigurationKeyValueDescriptionDataType, DeviceTypeType, EnergyDirectionType,
    LoadControlLimitDataType, LoadControlLimitDescriptionDataType, LoadControlLimitTypeType,
    ScopeTypeType, TimePeriodType,
};
use eebus_spine::{parse_date_time, parse_duration};

pub use cs::{Approval, CsEvent, CsLpc, CsLpcConfig, LpcState, NoPendingLimit, PendingLimit};
pub use eg::{EgEvent, EgLpc, EgLpcConfig, LpcError};

use crate::common::number_value;

/// Name of the use case in `nodeManagementUseCaseData`.
pub const USE_CASE: &str = "limitationOfPowerConsumption";
/// Actor that limits.
pub const ENERGY_GUARD: &str = "EnergyGuard";
/// Actor that is limited.
pub const CONTROLLABLE_SYSTEM: &str = "ControllableSystem";

/// Heartbeats come at least this often (LPC-TS-006, LPC-TS-007).
pub const HEARTBEAT_INTERVAL_MAX: Duration = Duration::from_secs(60);
/// Without a heartbeat of the EG for this long, the CS goes to its failsafe state
/// (LPC-TS-028, LPC-TS-029).
pub const HEARTBEAT_TIMEOUT: Duration = Duration::from_secs(120);
/// The allowed failsafe duration minimum (LPC-TS-013, LPC-TS-015).
pub const FAILSAFE_DURATION_RANGE: RangeInclusive<Duration> =
    Duration::from_secs(2 * 3_600)..=Duration::from_secs(24 * 3_600);

/// The active power consumption limit (APCL).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LoadLimit {
    /// The limit in W; never negative (LPC-TS-001).
    pub value: f64,
    /// Whether the limit applies.
    pub active: bool,
    /// How long it applies from now; `None` without end.
    pub duration: Option<Duration>,
}

/// Whether a limit description is the APCL: a sign-dependent absolute active power
/// limit for consumption.
fn is_consumption_limit(description: &LoadControlLimitDescriptionDataType) -> bool {
    description.limit_type == Some(LoadControlLimitTypeType::SignDependentAbsValueLimit)
        && description.limit_direction == Some(EnergyDirectionType::Consume)
        && description.scope_type == Some(ScopeTypeType::ActivePowerLimit)
}

/// The limit in a `loadControlLimitData` entry. A duration is relative to when it
/// was sent; an end time in the past means no time is left.
fn load_limit(data: &LoadControlLimitDataType) -> Option<LoadLimit> {
    Some(LoadLimit {
        value: number_value(data.value.as_ref()?)?,
        active: data.is_limit_active == Some(true),
        duration: data
            .time_period
            .as_ref()
            .and_then(|period| period.end_time.as_deref())
            .and_then(remaining),
    })
}

/// The time left until an `endTime`: a relative `xs:duration` or an absolute
/// `xs:dateTime`.
fn remaining(end_time: &str) -> Option<Duration> {
    parse_duration(end_time).or_else(|| {
        let end = parse_date_time(end_time)?;
        Some(end.duration_since(SystemTime::now()).unwrap_or_default())
    })
}

/// The time period of a limit with `duration`.
fn time_period(duration: Option<Duration>) -> Option<TimePeriodType> {
    duration.map(|duration| TimePeriodType {
        start_time: None,
        end_time: Some(eebus_spine::format_duration(duration)),
    })
}

/// The failsafe settings in `deviceConfigurationKeyValueData`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Failsafe {
    /// `failsafeConsumptionActivePowerLimit`.
    Limit,
    /// `failsafeDurationMinimum`.
    Duration,
}

impl Failsafe {
    const fn key_name(self) -> DeviceConfigurationKeyNameType {
        match self {
            Self::Limit => DeviceConfigurationKeyNameType::FailsafeConsumptionActivePowerLimit,
            Self::Duration => DeviceConfigurationKeyNameType::FailsafeDurationMinimum,
        }
    }

    /// The key id of this setting in key descriptions.
    fn key_id(
        self,
        descriptions: &[DeviceConfigurationKeyValueDescriptionDataType],
    ) -> Option<u32> {
        descriptions
            .iter()
            .find(|description| description.key_name.as_ref() == Some(&self.key_name()))
            .and_then(|description| description.key_id)
    }
}

/// The value of a failsafe key: the limit in W, or the duration in seconds.
fn key_limit(data: &DeviceConfigurationKeyValueDataType) -> Option<f64> {
    number_value(data.value.as_ref()?.scaled_number.as_ref()?)
}

fn key_duration(data: &DeviceConfigurationKeyValueDataType) -> Option<Duration> {
    parse_duration(data.value.as_ref()?.duration.as_deref()?)
}

/// Whether a device is an energy manager, which reports its contractual instead of
/// its own nominal maximum (LPC-TS-010, LPC-TS-039, LPC-TS-040).
fn is_energy_manager(device_type: Option<&DeviceTypeType>) -> bool {
    device_type == Some(&DeviceTypeType::EnergyManagementSystem)
}
