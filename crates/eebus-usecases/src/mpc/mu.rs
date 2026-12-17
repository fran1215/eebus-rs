//! The Monitored Unit (MU) of MPC.

use alloc::collections::BTreeSet;
use core::ops::ControlFlow;
use std::time::Instant;

use eebus_spine::model::{
    DataChoiceGroup, ElectricalConnectionDescriptionDataType,
    ElectricalConnectionDescriptionListDataType,
    ElectricalConnectionParameterDescriptionListDataType, ElectricalConnectionVoltageTypeType,
    EnergyDirectionType, FeatureTypeType, FunctionType, MeasurementConstraintsDataType,
    MeasurementConstraintsListDataType, MeasurementDataType, MeasurementDescriptionListDataType,
    MeasurementListDataType, MeasurementValueSourceType, MeasurementValueStateType,
    MeasurementValueTypeType, RoleType,
};
use eebus_spine::{Event, FeatureAddress, LocalDevice, Operations, RequestError, Spine};

use super::{BetweenPhases, MONITORED_UNIT, Measurand, PerPhase, Phases, Point, USE_CASE};
use crate::common::{
    add_function, declare_use_case, local_data, local_feature, next_id, scaled_number,
    set_local_data,
};
use crate::{SetupError, UseCase, UseCaseEvent};

/// Settings of a [`MuMpc`]. Start from [`MuMpcConfig::new`] and change the fields you
/// need; more may be added.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct MuMpcConfig {
    /// The phases the device is connected to.
    pub phases: Phases,
    /// The measurands it reports; [`Measurand::Power`] always.
    pub measurands: BTreeSet<Measurand>,
    /// How the values are obtained. Default: measured.
    pub value_source: MeasurementValueSourceType,
}

impl MuMpcConfig {
    /// A device on `phases` that reports its total power.
    #[must_use]
    pub fn new(phases: Phases) -> Self {
        Self {
            phases,
            measurands: BTreeSet::from([Measurand::Power]),
            value_source: MeasurementValueSourceType::MeasuredValue,
        }
    }

    /// Also reports `measurand`.
    #[must_use]
    pub fn with(mut self, measurand: Measurand) -> Self {
        self.measurands.insert(measurand);
        self
    }
}

/// New values of a [`MuMpc`]; `None` keeps the previous value.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Measurements {
    /// Total active power in W; positive is consumption.
    pub power: Option<f64>,
    /// Active power per phase in W.
    pub power_per_phase: PerPhase,
    /// Energy consumed in Wh.
    pub energy_consumed: Option<f64>,
    /// Energy produced in Wh.
    pub energy_produced: Option<f64>,
    /// Current per phase in A; positive is consumption.
    pub current_per_phase: PerPhase,
    /// Voltage per phase to neutral in V.
    pub voltage_per_phase: PerPhase,
    /// Voltage between phases in V.
    pub voltage_between_phases: BetweenPhases,
    /// Frequency in Hz.
    pub frequency: Option<f64>,
}

impl Measurements {
    /// The new value of `point`, if any.
    const fn value(&self, point: Point) -> Option<f64> {
        match point {
            Point::Total(Measurand::Power) => self.power,
            Point::Total(Measurand::EnergyConsumed) => self.energy_consumed,
            Point::Total(Measurand::EnergyProduced) => self.energy_produced,
            Point::Total(Measurand::Frequency) => self.frequency,
            Point::Phase(Measurand::PowerPerPhase, phase) => self.power_per_phase.get(phase),
            Point::Phase(Measurand::CurrentPerPhase, phase) => self.current_per_phase.get(phase),
            Point::Phase(Measurand::VoltagePerPhase, phase) => self.voltage_per_phase.get(phase),
            Point::Between(from, to) => self.voltage_between_phases.get(from, to),
            Point::Total(_) | Point::Phase(..) => None,
        }
    }
}

/// Error of a [`MuMpc`] command.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum MpcError {
    /// The unit does not report this measurand, or not for this phase.
    #[error("{0:?} is not reported")]
    NotReported(Measurand),
    /// The engine refused the change.
    #[error(transparent)]
    Request(#[from] RequestError),
}

/// Value limits of a measurement (`measurementConstraintsData`).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Constraints {
    /// The smallest possible value.
    pub min: Option<f64>,
    /// The largest possible value.
    pub max: Option<f64>,
    /// The step between possible values.
    pub step: Option<f64>,
}

/// The Monitored Unit of Monitoring of Power Consumption: reports the electrical
/// values of the device; see the [module documentation](super).
#[derive(Debug)]
pub struct MuMpc {
    measurement: FeatureAddress,
    value_source: MeasurementValueSourceType,
    /// Measurement ids and what they stand for.
    points: Vec<(u32, Point)>,
}

impl MuMpc {
    /// Sets up the use case on the local `entity`: `Measurement` and
    /// `ElectricalConnection` servers with the descriptions of the configured
    /// measurands. Existing features of these types are shared.
    ///
    /// # Errors
    ///
    /// [`SetupError::NoEntity`], or [`SetupError::Invalid`] for voltages between
    /// phases on a single phase.
    pub fn new(
        device: &mut LocalDevice,
        entity: &[u32],
        config: MuMpcConfig,
    ) -> Result<Self, SetupError> {
        let mut measurands = config.measurands;
        measurands.insert(Measurand::Power);
        if measurands.contains(&Measurand::VoltageBetweenPhases)
            && config.phases.pairs().next().is_none()
        {
            return Err(SetupError::Invalid(
                "voltages between phases need at least two phases",
            ));
        }
        let server = RoleType::Server;
        let measurement = local_feature(device, entity, FeatureTypeType::Measurement, server)?;
        let connection = local_feature(
            device,
            entity,
            FeatureTypeType::ElectricalConnection,
            server,
        )?;
        for function in [
            FunctionType::MeasurementDescriptionListData,
            FunctionType::MeasurementConstraintsListData,
            FunctionType::MeasurementListData,
        ] {
            add_function(device, &measurement, function, Operations::READ);
        }
        for function in [
            FunctionType::ElectricalConnectionDescriptionListData,
            FunctionType::ElectricalConnectionParameterDescriptionListData,
        ] {
            add_function(device, &connection, function, Operations::READ);
        }
        let points: Vec<Point> = Measurand::ALL
            .into_iter()
            .filter(|measurand| measurands.contains(measurand))
            .flat_map(|measurand| Point::of(measurand, config.phases))
            .collect();
        let points = describe(device, &measurement, &connection, config.phases, &points);
        let mut scenarios: Vec<u32> = measurands.iter().map(|m| m.scenario()).collect();
        scenarios.dedup();
        declare_use_case(device, entity, MONITORED_UNIT, USE_CASE, scenarios);
        Ok(Self {
            measurement,
            value_source: config.value_source,
            points,
        })
    }

    /// Sets new values, notifying the subscribers once.
    ///
    /// # Errors
    ///
    /// [`MpcError::NotReported`] for a value that is not configured; nothing is
    /// changed then.
    pub fn update(&self, spine: &mut Spine, values: &Measurements) -> Result<(), MpcError> {
        // Every given value must have a measurement.
        for measurand in Measurand::ALL {
            let given = Point::of(measurand, Phases::Abc)
                .into_iter()
                .filter(|point| values.value(*point).is_some());
            for point in given {
                if !self.points.iter().any(|(_, known)| *known == point) {
                    return Err(MpcError::NotReported(measurand));
                }
            }
        }
        let function = FunctionType::MeasurementListData;
        let mut entries = match local_data(spine.device(), &self.measurement, &function) {
            Some(DataChoiceGroup::MeasurementListData(list)) => list.measurement_data.clone(),
            _ => Vec::new(),
        };
        for (id, point) in &self.points {
            let Some(value) = values.value(*point) else {
                continue;
            };
            let entry = MeasurementDataType {
                measurement_id: Some(*id),
                value_type: Some(MeasurementValueTypeType::Value),
                value: Some(scaled_number(value)),
                value_source: Some(self.value_source.clone()),
                value_state: Some(MeasurementValueStateType::Normal),
                ..MeasurementDataType::default()
            };
            match entries
                .iter_mut()
                .find(|existing| existing.measurement_id == Some(*id))
            {
                Some(existing) => *existing = entry,
                None => entries.push(entry),
            }
        }
        let data = DataChoiceGroup::MeasurementListData(MeasurementListDataType {
            measurement_data: entries,
        });
        Ok(spine.set_data(&self.measurement, data)?)
    }

    /// Sets the value limits of a measurand (all its phases).
    ///
    /// # Errors
    ///
    /// [`MpcError::NotReported`] for a measurand that is not configured.
    pub fn set_constraints(
        &self,
        spine: &mut Spine,
        measurand: Measurand,
        constraints: Constraints,
    ) -> Result<(), MpcError> {
        let ids: Vec<u32> = self
            .points
            .iter()
            .filter(|(_, point)| point.measurand() == measurand)
            .map(|(id, _)| *id)
            .collect();
        if ids.is_empty() {
            return Err(MpcError::NotReported(measurand));
        }
        let function = FunctionType::MeasurementConstraintsListData;
        let mut entries = match local_data(spine.device(), &self.measurement, &function) {
            Some(DataChoiceGroup::MeasurementConstraintsListData(list)) => {
                list.measurement_constraints_data.clone()
            }
            _ => Vec::new(),
        };
        entries.retain(|entry| entry.measurement_id.is_none_or(|id| !ids.contains(&id)));
        entries.extend(ids.into_iter().map(|id| MeasurementConstraintsDataType {
            measurement_id: Some(id),
            value_range_min: constraints.min.map(scaled_number),
            value_range_max: constraints.max.map(scaled_number),
            value_step_size: constraints.step.map(scaled_number),
        }));
        let data =
            DataChoiceGroup::MeasurementConstraintsListData(MeasurementConstraintsListDataType {
                measurement_constraints_data: entries,
            });
        Ok(spine.set_data(&self.measurement, data)?)
    }
}

impl UseCase for MuMpc {
    type Event = UseCaseEvent;

    fn start(&mut self, _spine: &mut Spine, _now: Instant) {}

    fn handle_event(
        &mut self,
        _spine: &mut Spine,
        _event: &Event,
        _now: Instant,
    ) -> ControlFlow<()> {
        // Monitoring Appliances subscribe and read on their own.
        ControlFlow::Continue(())
    }

    fn handle_timeout(&mut self, _spine: &mut Spine, _now: Instant) {}

    fn poll_timeout(&self) -> Option<Instant> {
        None
    }

    fn poll_event(&mut self) -> Option<UseCaseEvent> {
        None
    }
}

/// Adds the measurement descriptions and electrical connection parameters of
/// `points`; returns their measurement ids.
fn describe(
    device: &mut LocalDevice,
    measurement: &FeatureAddress,
    connection: &FeatureAddress,
    phases: Phases,
    points: &[Point],
) -> Vec<(u32, Point)> {
    let mut descriptions = match local_data(
        device,
        measurement,
        &FunctionType::MeasurementDescriptionListData,
    ) {
        Some(DataChoiceGroup::MeasurementDescriptionListData(list)) => {
            list.measurement_description_data.clone()
        }
        _ => Vec::new(),
    };
    let mut connections = match local_data(
        device,
        connection,
        &FunctionType::ElectricalConnectionDescriptionListData,
    ) {
        Some(DataChoiceGroup::ElectricalConnectionDescriptionListData(list)) => {
            list.electrical_connection_description_data.clone()
        }
        _ => Vec::new(),
    };
    let mut parameters = match local_data(
        device,
        connection,
        &FunctionType::ElectricalConnectionParameterDescriptionListData,
    ) {
        Some(DataChoiceGroup::ElectricalConnectionParameterDescriptionListData(list)) => list
            .electrical_connection_parameter_description_data
            .clone(),
        _ => Vec::new(),
    };
    let connection_id =
        if let Some(id) = connections.first().and_then(|c| c.electrical_connection_id) {
            id
        } else {
            connections.push(ElectricalConnectionDescriptionDataType {
                electrical_connection_id: Some(0),
                power_supply_type: Some(ElectricalConnectionVoltageTypeType::Ac),
                ac_connected_phases: u32::try_from(phases.phases().len()).ok(),
                positive_energy_direction: Some(EnergyDirectionType::Consume),
                ..ElectricalConnectionDescriptionDataType::default()
            });
            0
        };
    let mut next_measurement = next_id(descriptions.iter().filter_map(|d| d.measurement_id));
    let mut next_parameter = next_id(parameters.iter().filter_map(|p| p.parameter_id));
    let mut ids = Vec::new();
    for point in points {
        let id = next_measurement;
        next_measurement = next_measurement.saturating_add(1);
        descriptions.push(point.description(id));
        parameters.push(point.parameter(connection_id, next_parameter, id, phases));
        next_parameter = next_parameter.saturating_add(1);
        ids.push((id, *point));
    }
    set_local_data(
        device,
        measurement,
        DataChoiceGroup::MeasurementDescriptionListData(MeasurementDescriptionListDataType {
            measurement_description_data: descriptions,
        }),
    );
    set_local_data(
        device,
        connection,
        DataChoiceGroup::ElectricalConnectionDescriptionListData(
            ElectricalConnectionDescriptionListDataType {
                electrical_connection_description_data: connections,
            },
        ),
    );
    set_local_data(
        device,
        connection,
        DataChoiceGroup::ElectricalConnectionParameterDescriptionListData(
            ElectricalConnectionParameterDescriptionListDataType {
                electrical_connection_parameter_description_data: parameters,
            },
        ),
    );
    ids
}
