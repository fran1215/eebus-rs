//! The Monitoring Appliance (MA) of MPC.

use alloc::collections::{BTreeSet, VecDeque};
use core::ops::ControlFlow;
use std::time::Instant;

use eebus_spine::model::{
    DataChoiceGroup, ElectricalConnectionParameterDescriptionDataType, EnergyDirectionType,
    FeatureTypeType, FunctionType, MeasurementValueTypeType, RoleType,
};
use eebus_spine::{Event, FeatureAddress, LocalDevice, Spine};

use super::{
    BetweenPhases, MONITORED_UNIT, MONITORING_APPLIANCE, Measurand, PerPhase, Point, USE_CASE,
};
use crate::common::{
    Binding, Partners, connect_client, declare_use_case, local_feature, number_value,
};
use crate::{RemoteEntityId, SetupError, UseCase, UseCaseEvent};

/// What a [`MaMpc`] reports.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum MaEvent {
    /// A Monitored Unit is connected; its values follow.
    Connected(RemoteEntityId),
    /// A Monitored Unit is gone.
    Disconnected(RemoteEntityId),
    /// New values of a Monitored Unit arrived.
    Updated {
        /// The unit.
        unit: RemoteEntityId,
        /// The measurands with new values.
        measurands: Vec<Measurand>,
    },
}

/// The Monitoring Appliance of Monitoring of Power Consumption: follows the
/// electrical values of Monitored Units; see the [module documentation](super).
#[derive(Debug)]
pub struct MaMpc {
    measurement: FeatureAddress,
    connection: FeatureAddress,
    units: Partners,
    events: VecDeque<MaEvent>,
}

impl MaMpc {
    /// Sets up the use case on the local `entity`: `Measurement` and
    /// `ElectricalConnection` clients. Existing features of these types are shared.
    ///
    /// # Errors
    ///
    /// [`SetupError::NoEntity`].
    pub fn new(device: &mut LocalDevice, entity: &[u32]) -> Result<Self, SetupError> {
        let client = RoleType::Client;
        let measurement = local_feature(device, entity, FeatureTypeType::Measurement, client)?;
        let connection = local_feature(
            device,
            entity,
            FeatureTypeType::ElectricalConnection,
            client,
        )?;
        declare_use_case(
            device,
            entity,
            MONITORING_APPLIANCE,
            USE_CASE,
            vec![1, 2, 3, 4, 5],
        );
        Ok(Self {
            measurement,
            connection,
            units: Partners::new(MONITORED_UNIT, USE_CASE),
            events: VecDeque::new(),
        })
    }

    /// The connected Monitored Units.
    pub fn monitored_units(&self) -> impl Iterator<Item = &RemoteEntityId> {
        self.units.iter()
    }

    /// The scenarios a unit supports (1 to 5).
    #[must_use]
    pub fn scenarios(&self, unit: &RemoteEntityId) -> Option<&[u32]> {
        self.units.scenarios(unit)
    }

    /// The total active power of a unit in W; positive is consumption.
    #[must_use]
    pub fn power(&self, spine: &Spine, unit: &RemoteEntityId) -> Option<f64> {
        value(spine, unit, Point::Total(Measurand::Power))
    }

    /// The active power per phase in W.
    #[must_use]
    pub fn power_per_phase(&self, spine: &Spine, unit: &RemoteEntityId) -> PerPhase {
        per_phase(spine, unit, Measurand::PowerPerPhase)
    }

    /// The energy consumed in Wh.
    #[must_use]
    pub fn energy_consumed(&self, spine: &Spine, unit: &RemoteEntityId) -> Option<f64> {
        value(spine, unit, Point::Total(Measurand::EnergyConsumed))
    }

    /// The energy produced in Wh.
    #[must_use]
    pub fn energy_produced(&self, spine: &Spine, unit: &RemoteEntityId) -> Option<f64> {
        value(spine, unit, Point::Total(Measurand::EnergyProduced))
    }

    /// The current per phase in A; positive is consumption.
    #[must_use]
    pub fn current_per_phase(&self, spine: &Spine, unit: &RemoteEntityId) -> PerPhase {
        per_phase(spine, unit, Measurand::CurrentPerPhase)
    }

    /// The voltage per phase to neutral in V.
    #[must_use]
    pub fn voltage_per_phase(&self, spine: &Spine, unit: &RemoteEntityId) -> PerPhase {
        per_phase(spine, unit, Measurand::VoltagePerPhase)
    }

    /// The voltage between phases in V.
    #[must_use]
    pub fn voltage_between_phases(&self, spine: &Spine, unit: &RemoteEntityId) -> BetweenPhases {
        let mut values = BetweenPhases::default();
        for (point, value) in values_of(spine, unit) {
            if let Point::Between(from, to) = point {
                if let Some(slot) = values.slot(from, to) {
                    *slot = Some(value);
                }
            }
        }
        values
    }

    /// The frequency in Hz.
    #[must_use]
    pub fn frequency(&self, spine: &Spine, unit: &RemoteEntityId) -> Option<f64> {
        value(spine, unit, Point::Total(Measurand::Frequency))
    }

    fn connect(&self, spine: &mut Spine, unit: &RemoteEntityId, now: Instant) {
        connect_client(
            spine,
            unit,
            &self.connection,
            &FeatureTypeType::ElectricalConnection,
            Binding::Subscribe,
            &[
                FunctionType::ElectricalConnectionDescriptionListData,
                FunctionType::ElectricalConnectionParameterDescriptionListData,
            ],
            now,
        );
        connect_client(
            spine,
            unit,
            &self.measurement,
            &FeatureTypeType::Measurement,
            Binding::Subscribe,
            &[
                FunctionType::MeasurementDescriptionListData,
                FunctionType::MeasurementConstraintsListData,
                FunctionType::MeasurementListData,
            ],
            now,
        );
    }

    /// The measurands with values in a received `measurementListData`.
    fn updated(spine: &Spine, unit: &RemoteEntityId, data: &DataChoiceGroup) -> Vec<Measurand> {
        let DataChoiceGroup::MeasurementListData(list) = data else {
            return Vec::new();
        };
        let points = points_of(spine, unit);
        let measurands: BTreeSet<Measurand> = list
            .measurement_data
            .iter()
            .filter_map(|entry| {
                let id = entry.measurement_id?;
                points
                    .iter()
                    .find(|(known, _, _)| *known == id)
                    .map(|(_, point, _)| point.measurand())
            })
            .collect();
        measurands.into_iter().collect()
    }
}

impl UseCase for MaMpc {
    type Event = UseCaseEvent;

    fn start(&mut self, _spine: &mut Spine, _now: Instant) {}

    fn handle_event(&mut self, spine: &mut Spine, event: &Event, now: Instant) -> ControlFlow<()> {
        let changes = self.units.update(spine, event);
        for unit in changes.added {
            self.connect(spine, &unit, now);
            self.events.push_back(MaEvent::Connected(unit));
        }
        for unit in changes.removed {
            self.events.push_back(MaEvent::Disconnected(unit));
        }
        #[expect(
            clippy::wildcard_enum_match_arm,
            reason = "the use case only needs these events"
        )]
        match event {
            Event::Reply {
                remote, from, data, ..
            }
            | Event::Notify {
                remote, from, data, ..
            } => {
                if let Some(unit) = self.units.owner(*remote, from).cloned() {
                    let measurands = Self::updated(spine, &unit, data);
                    if !measurands.is_empty() {
                        self.events.push_back(MaEvent::Updated { unit, measurands });
                    }
                }
            }
            _ => {}
        }
        ControlFlow::Continue(())
    }

    fn handle_timeout(&mut self, _spine: &mut Spine, _now: Instant) {}

    fn poll_timeout(&self) -> Option<Instant> {
        None
    }

    fn poll_event(&mut self) -> Option<UseCaseEvent> {
        self.events.pop_front().map(UseCaseEvent::MaMpc)
    }
}

/// The measurements of a unit, what they stand for, and the sign of their values
/// (power and current are negated when the unit counts production as positive).
fn points_of(spine: &Spine, unit: &RemoteEntityId) -> Vec<(u32, Point, f64)> {
    let Some(DataChoiceGroup::MeasurementDescriptionListData(descriptions)) = unit.data(
        spine,
        &FeatureTypeType::Measurement,
        &FunctionType::MeasurementDescriptionListData,
    ) else {
        return Vec::new();
    };
    let parameters = match unit.data(
        spine,
        &FeatureTypeType::ElectricalConnection,
        &FunctionType::ElectricalConnectionParameterDescriptionListData,
    ) {
        Some(DataChoiceGroup::ElectricalConnectionParameterDescriptionListData(list)) => list
            .electrical_connection_parameter_description_data
            .as_slice(),
        _ => &[],
    };
    let connections = match unit.data(
        spine,
        &FeatureTypeType::ElectricalConnection,
        &FunctionType::ElectricalConnectionDescriptionListData,
    ) {
        Some(DataChoiceGroup::ElectricalConnectionDescriptionListData(list)) => {
            list.electrical_connection_description_data.as_slice()
        }
        _ => &[],
    };
    descriptions
        .measurement_description_data
        .iter()
        .filter_map(|description| {
            let id = description.measurement_id?;
            let parameter: Option<&ElectricalConnectionParameterDescriptionDataType> = parameters
                .iter()
                .find(|parameter| parameter.measurement_id == Some(id));
            let point = Point::recognize(description, parameter)?;
            let produces = parameter
                .and_then(|parameter| {
                    connections.iter().find(|connection| {
                        connection.electrical_connection_id == parameter.electrical_connection_id
                    })
                })
                .is_some_and(|connection| {
                    connection.positive_energy_direction == Some(EnergyDirectionType::Produce)
                });
            let sign = if produces && point.measurand().is_directed() {
                -1.0
            } else {
                1.0
            };
            Some((id, point, sign))
        })
        .collect()
}

fn value(spine: &Spine, unit: &RemoteEntityId, wanted: Point) -> Option<f64> {
    values_of(spine, unit)
        .into_iter()
        .find(|(point, _)| *point == wanted)
        .map(|(_, value)| value)
}

fn per_phase(spine: &Spine, unit: &RemoteEntityId, measurand: Measurand) -> PerPhase {
    let mut values = PerPhase::default();
    for (point, value) in values_of(spine, unit) {
        if let Point::Phase(found, phase) = point {
            if found == measurand {
                *values.slot(phase) = Some(value);
            }
        }
    }
    values
}

/// The current values of a unit by what they stand for.
fn values_of(spine: &Spine, unit: &RemoteEntityId) -> Vec<(Point, f64)> {
    let Some(DataChoiceGroup::MeasurementListData(list)) = unit.data(
        spine,
        &FeatureTypeType::Measurement,
        &FunctionType::MeasurementListData,
    ) else {
        return Vec::new();
    };
    let points = points_of(spine, unit);
    list.measurement_data
        .iter()
        .filter(|entry| {
            entry
                .value_type
                .as_ref()
                .is_none_or(|value_type| *value_type == MeasurementValueTypeType::Value)
        })
        .filter_map(|entry| {
            let id = entry.measurement_id?;
            let (_, point, sign) = points.iter().find(|(known, _, _)| *known == id)?;
            Some((*point, number_value(entry.value.as_ref()?)? * sign))
        })
        .collect()
}
