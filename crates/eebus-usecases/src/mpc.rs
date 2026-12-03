//! Monitoring of Power Consumption (MPC) 1.0.0.
//!
//! A Monitored Unit (MU), e.g. a heat pump or a charging station, reports its
//! electrical values to a Monitoring Appliance (MA), e.g. an energy manager:
//!
//! - Scenario 1: the total active power (mandatory) and the power per phase.
//! - Scenario 2: the energy consumed and produced.
//! - Scenario 3: the current per phase.
//! - Scenario 4: the voltage per phase, to neutral and between phases.
//! - Scenario 5: the frequency.
//!
//! The values are `Measurement` data; the `ElectricalConnection` parameter
//! descriptions say which phases each one belongs to. Positive power and current
//! mean consumption. [`MaMpc`] and [`MuMpc`] implement both actors.

mod ma;
mod mu;

use eebus_spine::model::{
    ElectricalConnectionAcMeasurementTypeType, ElectricalConnectionMeasurandVariantType,
    ElectricalConnectionParameterDescriptionDataType, ElectricalConnectionPhaseNameType,
    ElectricalConnectionVoltageTypeType, MeasurementDescriptionDataType, MeasurementTypeType,
    ScopeTypeType, UnitOfMeasurementType,
};

pub use ma::{MaEvent, MaMpc};
pub use mu::{Constraints, Measurements, MpcError, MuMpc, MuMpcConfig};

/// Name of the use case in `nodeManagementUseCaseData`.
pub const USE_CASE: &str = "monitoringOfPowerConsumption";
/// Actor that monitors.
pub const MONITORING_APPLIANCE: &str = "MonitoringAppliance";
/// Actor that is monitored.
pub const MONITORED_UNIT: &str = "MonitoredUnit";

/// A quantity of the use case.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Measurand {
    /// Total active power in W (scenario 1, mandatory).
    Power,
    /// Active power per phase in W (scenario 1).
    PowerPerPhase,
    /// Energy consumed in Wh (scenario 2).
    EnergyConsumed,
    /// Energy produced in Wh (scenario 2).
    EnergyProduced,
    /// Current per phase in A (scenario 3).
    CurrentPerPhase,
    /// Voltage per phase to neutral in V (scenario 4).
    VoltagePerPhase,
    /// Voltage between phases in V (scenario 4).
    VoltageBetweenPhases,
    /// Frequency in Hz (scenario 5).
    Frequency,
}

impl Measurand {
    /// All measurands, in the order of the specification.
    pub const ALL: [Self; 8] = [
        Self::Power,
        Self::PowerPerPhase,
        Self::EnergyConsumed,
        Self::EnergyProduced,
        Self::CurrentPerPhase,
        Self::VoltagePerPhase,
        Self::VoltageBetweenPhases,
        Self::Frequency,
    ];

    /// The scenario of the use case that covers it.
    #[must_use]
    pub const fn scenario(self) -> u32 {
        match self {
            Self::Power | Self::PowerPerPhase => 1,
            Self::EnergyConsumed | Self::EnergyProduced => 2,
            Self::CurrentPerPhase => 3,
            Self::VoltagePerPhase | Self::VoltageBetweenPhases => 4,
            Self::Frequency => 5,
        }
    }

    const fn measurement_type(self) -> MeasurementTypeType {
        match self {
            Self::Power | Self::PowerPerPhase => MeasurementTypeType::Power,
            Self::EnergyConsumed | Self::EnergyProduced => MeasurementTypeType::Energy,
            Self::CurrentPerPhase => MeasurementTypeType::Current,
            Self::VoltagePerPhase | Self::VoltageBetweenPhases => MeasurementTypeType::Voltage,
            Self::Frequency => MeasurementTypeType::Frequency,
        }
    }

    const fn scope(self) -> ScopeTypeType {
        match self {
            Self::Power => ScopeTypeType::AcPowerTotal,
            Self::PowerPerPhase => ScopeTypeType::AcPower,
            Self::EnergyConsumed => ScopeTypeType::AcEnergyConsumed,
            Self::EnergyProduced => ScopeTypeType::AcEnergyProduced,
            Self::CurrentPerPhase => ScopeTypeType::AcCurrent,
            Self::VoltagePerPhase | Self::VoltageBetweenPhases => ScopeTypeType::AcVoltage,
            Self::Frequency => ScopeTypeType::AcFrequency,
        }
    }

    const fn unit(self) -> UnitOfMeasurementType {
        match self {
            Self::Power | Self::PowerPerPhase => UnitOfMeasurementType::W,
            Self::EnergyConsumed | Self::EnergyProduced => UnitOfMeasurementType::Wh,
            Self::CurrentPerPhase => UnitOfMeasurementType::A,
            Self::VoltagePerPhase | Self::VoltageBetweenPhases => UnitOfMeasurementType::V,
            Self::Frequency => UnitOfMeasurementType::Hz,
        }
    }

    /// Whether the sign of the value follows the energy direction.
    const fn is_directed(self) -> bool {
        matches!(
            self,
            Self::Power | Self::PowerPerPhase | Self::CurrentPerPhase
        )
    }
}

/// One of the three phases.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Phase {
    /// Phase A (L1).
    A,
    /// Phase B (L2).
    B,
    /// Phase C (L3).
    C,
}

impl Phase {
    const fn name(self) -> ElectricalConnectionPhaseNameType {
        match self {
            Self::A => ElectricalConnectionPhaseNameType::A,
            Self::B => ElectricalConnectionPhaseNameType::B,
            Self::C => ElectricalConnectionPhaseNameType::C,
        }
    }

    fn from_name(name: &ElectricalConnectionPhaseNameType) -> Option<Self> {
        match name {
            ElectricalConnectionPhaseNameType::A => Some(Self::A),
            ElectricalConnectionPhaseNameType::B => Some(Self::B),
            ElectricalConnectionPhaseNameType::C => Some(Self::C),
            ElectricalConnectionPhaseNameType::Ab
            | ElectricalConnectionPhaseNameType::Bc
            | ElectricalConnectionPhaseNameType::Ac
            | ElectricalConnectionPhaseNameType::Abc
            | ElectricalConnectionPhaseNameType::Neutral
            | ElectricalConnectionPhaseNameType::Ground
            | ElectricalConnectionPhaseNameType::None
            | ElectricalConnectionPhaseNameType::Extension(_) => None,
        }
    }
}

/// The phases a device is connected to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Phases {
    /// Phase A only.
    A,
    /// Phase B only.
    B,
    /// Phase C only.
    C,
    /// Phases A and B.
    Ab,
    /// Phases B and C.
    Bc,
    /// Phases A and C.
    Ac,
    /// All three phases.
    Abc,
}

impl Phases {
    /// The connected phases.
    #[must_use]
    pub const fn phases(self) -> &'static [Phase] {
        match self {
            Self::A => &[Phase::A],
            Self::B => &[Phase::B],
            Self::C => &[Phase::C],
            Self::Ab => &[Phase::A, Phase::B],
            Self::Bc => &[Phase::B, Phase::C],
            Self::Ac => &[Phase::A, Phase::C],
            Self::Abc => &[Phase::A, Phase::B, Phase::C],
        }
    }

    const fn name(self) -> ElectricalConnectionPhaseNameType {
        match self {
            Self::A => ElectricalConnectionPhaseNameType::A,
            Self::B => ElectricalConnectionPhaseNameType::B,
            Self::C => ElectricalConnectionPhaseNameType::C,
            Self::Ab => ElectricalConnectionPhaseNameType::Ab,
            Self::Bc => ElectricalConnectionPhaseNameType::Bc,
            Self::Ac => ElectricalConnectionPhaseNameType::Ac,
            Self::Abc => ElectricalConnectionPhaseNameType::Abc,
        }
    }

    /// The pairs of connected phases, for voltages between them.
    fn pairs(self) -> impl Iterator<Item = (Phase, Phase)> {
        [
            (Phase::A, Phase::B),
            (Phase::B, Phase::C),
            (Phase::C, Phase::A),
        ]
        .into_iter()
        .filter(move |(from, to)| self.phases().contains(from) && self.phases().contains(to))
    }
}

/// Values per phase.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct PerPhase {
    /// Phase A.
    pub a: Option<f64>,
    /// Phase B.
    pub b: Option<f64>,
    /// Phase C.
    pub c: Option<f64>,
}

impl PerPhase {
    /// The value of `phase`.
    #[must_use]
    pub const fn get(&self, phase: Phase) -> Option<f64> {
        match phase {
            Phase::A => self.a,
            Phase::B => self.b,
            Phase::C => self.c,
        }
    }

    const fn slot(&mut self, phase: Phase) -> &mut Option<f64> {
        match phase {
            Phase::A => &mut self.a,
            Phase::B => &mut self.b,
            Phase::C => &mut self.c,
        }
    }
}

/// Voltages between phases.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct BetweenPhases {
    /// Between A and B.
    pub ab: Option<f64>,
    /// Between B and C.
    pub bc: Option<f64>,
    /// Between C and A.
    pub ca: Option<f64>,
}

impl BetweenPhases {
    /// The voltage between `from` and `to`, in either order.
    #[must_use]
    pub const fn get(&self, from: Phase, to: Phase) -> Option<f64> {
        match (from, to) {
            (Phase::A, Phase::B) | (Phase::B, Phase::A) => self.ab,
            (Phase::B, Phase::C) | (Phase::C, Phase::B) => self.bc,
            (Phase::C, Phase::A) | (Phase::A, Phase::C) => self.ca,
            (Phase::A, Phase::A) | (Phase::B, Phase::B) | (Phase::C, Phase::C) => None,
        }
    }

    const fn slot(&mut self, from: Phase, to: Phase) -> Option<&mut Option<f64>> {
        match (from, to) {
            (Phase::A, Phase::B) | (Phase::B, Phase::A) => Some(&mut self.ab),
            (Phase::B, Phase::C) | (Phase::C, Phase::B) => Some(&mut self.bc),
            (Phase::C, Phase::A) | (Phase::A, Phase::C) => Some(&mut self.ca),
            (Phase::A, Phase::A) | (Phase::B, Phase::B) | (Phase::C, Phase::C) => None,
        }
    }
}

/// What one measurement stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum Point {
    /// A value for the whole connection.
    Total(Measurand),
    /// A value of one phase.
    Phase(Measurand, Phase),
    /// A voltage between two phases.
    Between(Phase, Phase),
}

impl Point {
    const fn measurand(self) -> Measurand {
        match self {
            Self::Total(measurand) | Self::Phase(measurand, _) => measurand,
            Self::Between(..) => Measurand::VoltageBetweenPhases,
        }
    }

    /// The points of a measurand on a connection with `phases`.
    fn of(measurand: Measurand, phases: Phases) -> Vec<Self> {
        match measurand {
            Measurand::Power
            | Measurand::EnergyConsumed
            | Measurand::EnergyProduced
            | Measurand::Frequency => vec![Self::Total(measurand)],
            Measurand::PowerPerPhase | Measurand::CurrentPerPhase | Measurand::VoltagePerPhase => {
                phases
                    .phases()
                    .iter()
                    .map(|phase| Self::Phase(measurand, *phase))
                    .collect()
            }
            Measurand::VoltageBetweenPhases => phases
                .pairs()
                .map(|(from, to)| Self::Between(from, to))
                .collect(),
        }
    }

    /// The measurement description of this point.
    fn description(self, id: u32) -> MeasurementDescriptionDataType {
        let measurand = self.measurand();
        MeasurementDescriptionDataType {
            measurement_id: Some(id),
            measurement_type: Some(measurand.measurement_type()),
            commodity_type: Some(eebus_spine::model::CommodityTypeType::Electricity),
            unit: Some(measurand.unit()),
            scope_type: Some(measurand.scope()),
            ..MeasurementDescriptionDataType::default()
        }
    }

    /// The electrical connection parameter of this point.
    fn parameter(
        self,
        connection: u32,
        parameter: u32,
        measurement: u32,
        phases: Phases,
    ) -> ElectricalConnectionParameterDescriptionDataType {
        let (measured, reference, kind, variant) = match self {
            Self::Total(Measurand::Power) => (
                Some(phases.name()),
                Some(ElectricalConnectionPhaseNameType::Neutral),
                Some(ElectricalConnectionAcMeasurementTypeType::Real),
                Some(ElectricalConnectionMeasurandVariantType::Rms),
            ),
            Self::Total(Measurand::EnergyConsumed | Measurand::EnergyProduced) => (
                None,
                None,
                Some(ElectricalConnectionAcMeasurementTypeType::Real),
                None,
            ),
            Self::Phase(Measurand::PowerPerPhase, phase) => (
                Some(phase.name()),
                Some(ElectricalConnectionPhaseNameType::Neutral),
                Some(ElectricalConnectionAcMeasurementTypeType::Real),
                Some(ElectricalConnectionMeasurandVariantType::Rms),
            ),
            Self::Phase(Measurand::CurrentPerPhase, phase) => (
                Some(phase.name()),
                None,
                Some(ElectricalConnectionAcMeasurementTypeType::Real),
                Some(ElectricalConnectionMeasurandVariantType::Rms),
            ),
            Self::Phase(_, phase) => (
                Some(phase.name()),
                Some(ElectricalConnectionPhaseNameType::Neutral),
                Some(ElectricalConnectionAcMeasurementTypeType::Apparent),
                Some(ElectricalConnectionMeasurandVariantType::Rms),
            ),
            Self::Between(from, to) => (
                Some(from.name()),
                Some(to.name()),
                Some(ElectricalConnectionAcMeasurementTypeType::Apparent),
                Some(ElectricalConnectionMeasurandVariantType::Rms),
            ),
            Self::Total(_) => (None, None, None, None),
        };
        ElectricalConnectionParameterDescriptionDataType {
            electrical_connection_id: Some(connection),
            parameter_id: Some(parameter),
            measurement_id: Some(measurement),
            voltage_type: Some(ElectricalConnectionVoltageTypeType::Ac),
            ac_measured_phases: measured,
            ac_measured_in_reference_to: reference,
            ac_measurement_type: kind,
            ac_measurement_variant: variant,
            ..ElectricalConnectionParameterDescriptionDataType::default()
        }
    }

    /// What a measurement of a Monitored Unit stands for, from its description and
    /// electrical connection parameter.
    fn recognize(
        description: &MeasurementDescriptionDataType,
        parameter: Option<&ElectricalConnectionParameterDescriptionDataType>,
    ) -> Option<Self> {
        let scope = description.scope_type.as_ref()?;
        let measurand = Measurand::ALL
            .into_iter()
            .find(|measurand| measurand.scope() == *scope)?;
        let phases = parameter.and_then(|p| p.ac_measured_phases.as_ref());
        let reference = parameter.and_then(|p| p.ac_measured_in_reference_to.as_ref());
        match measurand {
            Measurand::Power
            | Measurand::EnergyConsumed
            | Measurand::EnergyProduced
            | Measurand::Frequency => Some(Self::Total(measurand)),
            Measurand::PowerPerPhase | Measurand::CurrentPerPhase => {
                Some(Self::Phase(measurand, Phase::from_name(phases?)?))
            }
            Measurand::VoltagePerPhase | Measurand::VoltageBetweenPhases => {
                let between = |from, to| Some(Self::Between(from, to));
                match (phases?, reference.and_then(Phase::from_name)) {
                    (ElectricalConnectionPhaseNameType::Ab, _) => between(Phase::A, Phase::B),
                    (ElectricalConnectionPhaseNameType::Bc, _) => between(Phase::B, Phase::C),
                    (ElectricalConnectionPhaseNameType::Ac, _) => between(Phase::C, Phase::A),
                    (phase, Some(to)) => between(Phase::from_name(phase)?, to),
                    (phase, None) => Some(Self::Phase(
                        Measurand::VoltagePerPhase,
                        Phase::from_name(phase)?,
                    )),
                }
            }
        }
    }
}
