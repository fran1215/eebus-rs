//! The Energy Guard (EG) of LPC.

use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use core::ops::ControlFlow;
use core::time::Duration;
use std::time::Instant;

use eebus_spine::model::{
    DataChoiceGroup, DataElementsChoiceGroup, DataSelectorsChoiceGroup,
    DeviceConfigurationKeyValueDataType, DeviceConfigurationKeyValueListDataType,
    DeviceConfigurationKeyValueValueType, ElectricalConnectionCharacteristicContextType,
    ElectricalConnectionCharacteristicTypeType, FeatureTypeType, FunctionType,
    LoadControlLimitDataElementsType, LoadControlLimitDataType,
    LoadControlLimitListDataSelectorsType, LoadControlLimitListDataType, RoleType,
    TimePeriodElementsType,
};
use eebus_spine::{
    Event, FeatureAddress, LocalDevice, RequestError, Spine, format_duration, restricted,
};

use super::{
    CONTROLLABLE_SYSTEM, ENERGY_GUARD, FAILSAFE_DURATION_RANGE, Failsafe, HEARTBEAT_INTERVAL_MAX,
    HEARTBEAT_TIMEOUT, LoadLimit, USE_CASE, is_consumption_limit, is_energy_manager, key_duration,
    key_limit, load_limit, time_period,
};
use crate::common::{
    Binding, Partners, connect_client, declare_use_case, local_feature, number_value, scaled_number,
};
use crate::heartbeat::Heartbeat;
use crate::{RemoteEntityId, SetupError, UseCase, UseCaseEvent};

/// Settings of an [`EgLpc`]. Start from [`EgLpcConfig::default`] and change the
/// fields you need; more may be added.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct EgLpcConfig {
    /// How often the heartbeat is sent, at most 60 s (LPC-TS-006). Default: 30 s.
    pub heartbeat_interval: Duration,
}

impl Default for EgLpcConfig {
    fn default() -> Self {
        Self {
            heartbeat_interval: Duration::from_secs(30),
        }
    }
}

/// What an [`EgLpc`] reports.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum EgEvent {
    /// A Controllable System is connected. Write its limit within 60 seconds
    /// (LPC-TS-030), once its data arrived ([`EgEvent::LimitUpdated`]).
    Connected(RemoteEntityId),
    /// A Controllable System is gone.
    Disconnected(RemoteEntityId),
    /// The limit of a CS, or its description, arrived or changed.
    LimitUpdated(RemoteEntityId),
    /// The failsafe values of a CS arrived or changed.
    FailsafeUpdated(RemoteEntityId),
    /// The nominal maximum of a CS arrived or changed.
    NominalMaxUpdated(RemoteEntityId),
    /// No heartbeat of a CS for 120 seconds.
    HeartbeatMissing(RemoteEntityId),
    /// A CS whose heartbeat was missing sent one again.
    HeartbeatResumed(RemoteEntityId),
}

/// Error of an [`EgLpc`] command.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum LpcError {
    /// Not a connected Controllable System.
    #[error("{0} is not a connected Controllable System")]
    UnknownSystem(RemoteEntityId),
    /// The CS has not sent the data needed yet, e.g. its limit description.
    #[error("the Controllable System has not provided the data yet")]
    NoData,
    /// The CS does not allow changing the limit.
    #[error("the limit cannot be changed")]
    NotChangeable,
    /// The value is outside the range of the use case.
    #[error("invalid value: {0}")]
    Invalid(&'static str),
    /// The request could not be sent.
    #[error(transparent)]
    Request(#[from] RequestError),
}

/// The local client features.
#[derive(Debug)]
struct Features {
    load_control: FeatureAddress,
    configuration: FeatureAddress,
    diagnosis: FeatureAddress,
    electrical_connection: FeatureAddress,
}

/// The Energy Guard of Limitation of Power Consumption: limits the consumption of
/// Controllable Systems; see the [module documentation](super).
#[derive(Debug)]
pub struct EgLpc {
    features: Features,
    heartbeat: Option<Heartbeat>,
    systems: Partners,
    /// When each CS last sent a heartbeat (or connected).
    heartbeats: BTreeMap<RemoteEntityId, Instant>,
    /// Systems whose heartbeat is missing.
    missing: BTreeSet<RemoteEntityId>,
    events: VecDeque<EgEvent>,
}

impl EgLpc {
    /// Sets up the use case on the local `entity`: `LoadControl`,
    /// `DeviceConfiguration`, `DeviceDiagnosis` and `ElectricalConnection` clients,
    /// and a `DeviceDiagnosis` server with the heartbeat. Existing features of these
    /// types are shared.
    ///
    /// # Errors
    ///
    /// [`SetupError::NoEntity`], or [`SetupError::Invalid`] for a heartbeat interval
    /// above 60 s.
    pub fn new(
        device: &mut LocalDevice,
        entity: &[u32],
        config: &EgLpcConfig,
    ) -> Result<Self, SetupError> {
        if config.heartbeat_interval.is_zero() || config.heartbeat_interval > HEARTBEAT_INTERVAL_MAX
        {
            return Err(SetupError::Invalid(
                "the heartbeat interval must be at most 60 seconds",
            ));
        }
        let client = RoleType::Client;
        let features = Features {
            load_control: local_feature(device, entity, FeatureTypeType::LoadControl, client)?,
            configuration: local_feature(
                device,
                entity,
                FeatureTypeType::DeviceConfiguration,
                client,
            )?,
            diagnosis: local_feature(device, entity, FeatureTypeType::DeviceDiagnosis, client)?,
            electrical_connection: local_feature(
                device,
                entity,
                FeatureTypeType::ElectricalConnection,
                client,
            )?,
        };
        let diagnosis_server = local_feature(
            device,
            entity,
            FeatureTypeType::DeviceDiagnosis,
            RoleType::Server,
        )?;
        let heartbeat = Heartbeat::install(device, &diagnosis_server, config.heartbeat_interval);
        declare_use_case(device, entity, ENERGY_GUARD, USE_CASE, vec![1, 2, 3, 4]);
        Ok(Self {
            features,
            heartbeat,
            systems: Partners::new(CONTROLLABLE_SYSTEM, USE_CASE),
            heartbeats: BTreeMap::new(),
            missing: BTreeSet::new(),
            events: VecDeque::new(),
        })
    }

    /// The connected Controllable Systems.
    pub fn controllable_systems(&self) -> impl Iterator<Item = &RemoteEntityId> {
        self.systems.iter()
    }

    /// The scenarios a CS supports (1 to 4).
    #[must_use]
    pub fn scenarios(&self, system: &RemoteEntityId) -> Option<&[u32]> {
        self.systems.scenarios(system)
    }

    /// The active power consumption limit of a CS.
    #[must_use]
    pub fn limit(&self, spine: &Spine, system: &RemoteEntityId) -> Option<LoadLimit> {
        load_limit(&consumption_limit(spine, system)?)
    }

    /// Whether the CS lets the EG change its limit.
    #[must_use]
    pub fn limit_changeable(&self, spine: &Spine, system: &RemoteEntityId) -> Option<bool> {
        consumption_limit(spine, system)?.is_limit_changeable
    }

    /// The failsafe consumption active power limit of a CS in W.
    #[must_use]
    pub fn failsafe_limit(&self, spine: &Spine, system: &RemoteEntityId) -> Option<f64> {
        key_limit(&failsafe_entry(spine, system, Failsafe::Limit)?)
    }

    /// The failsafe duration minimum of a CS.
    #[must_use]
    pub fn failsafe_duration(&self, spine: &Spine, system: &RemoteEntityId) -> Option<Duration> {
        key_duration(&failsafe_entry(spine, system, Failsafe::Duration)?)
    }

    /// The nominal maximum consumption of a CS in W: the contractual one of an
    /// energy manager, otherwise the device's own.
    #[must_use]
    pub fn nominal_max(&self, spine: &Spine, system: &RemoteEntityId) -> Option<f64> {
        let manager = is_energy_manager(spine.remote(system.remote)?.device_type.as_ref());
        let wanted = if manager {
            ElectricalConnectionCharacteristicTypeType::ContractualConsumptionNominalMax
        } else {
            ElectricalConnectionCharacteristicTypeType::PowerConsumptionNominalMax
        };
        let Some(DataChoiceGroup::ElectricalConnectionCharacteristicListData(list)) = system.data(
            spine,
            &FeatureTypeType::ElectricalConnection,
            &FunctionType::ElectricalConnectionCharacteristicListData,
        ) else {
            return None;
        };
        list.electrical_connection_characteristic_data
            .iter()
            .find(|entry| {
                entry.characteristic_type.as_ref() == Some(&wanted)
                    && entry.characteristic_context
                        != Some(ElectricalConnectionCharacteristicContextType::Device)
            })
            .and_then(|entry| number_value(entry.value.as_ref()?))
    }

    /// When the last heartbeat of a CS arrived (or it connected).
    #[must_use]
    pub fn last_heartbeat(&self, system: &RemoteEntityId) -> Option<Instant> {
        self.heartbeats.get(system).copied()
    }

    /// Writes the active power consumption limit of a CS. The result arrives as
    /// [`eebus_spine::Event::Result`] for the returned `msgCounter`; a CS may reject
    /// the limit (LPC-TS-046).
    ///
    /// # Errors
    ///
    /// [`LpcError::UnknownSystem`], [`LpcError::NoData`] before the limit arrived,
    /// [`LpcError::NotChangeable`], [`LpcError::Invalid`] for a negative value.
    pub fn write_limit(
        &self,
        spine: &mut Spine,
        system: &RemoteEntityId,
        limit: LoadLimit,
        now: Instant,
    ) -> Result<u64, LpcError> {
        self.check(system)?;
        if !(limit.value.is_finite() && limit.value >= 0.0) {
            return Err(LpcError::Invalid("the limit must be at least 0 W"));
        }
        let current = consumption_limit(spine, system).ok_or(LpcError::NoData)?;
        if current.is_limit_changeable == Some(false) {
            return Err(LpcError::NotChangeable);
        }
        let limit_id = current.limit_id.ok_or(LpcError::NoData)?;
        let entry = LoadControlLimitDataType {
            limit_id: Some(limit_id),
            is_limit_changeable: None,
            is_limit_active: Some(limit.active),
            time_period: time_period(limit.duration),
            value: Some(scaled_number(limit.value)),
        };
        // As eebus-go does: remove a previous time period, then merge the limit.
        let filters = vec![
            restricted::delete_filter(
                Some(DataSelectorsChoiceGroup::LoadControlLimitListDataSelectors(
                    LoadControlLimitListDataSelectorsType {
                        limit_id: Some(limit_id),
                    },
                )),
                Some(DataElementsChoiceGroup::LoadControlLimitDataElements(
                    LoadControlLimitDataElementsType {
                        time_period: Some(TimePeriodElementsType::default()),
                        ..LoadControlLimitDataElementsType::default()
                    },
                )),
            ),
            restricted::partial_filter(),
        ];
        let data = DataChoiceGroup::LoadControlLimitListData(LoadControlLimitListDataType {
            load_control_limit_data: vec![entry],
        });
        write(
            spine,
            system,
            &FeatureTypeType::LoadControl,
            &self.features.load_control,
            data,
            filters,
            now,
        )
    }

    /// Writes the failsafe consumption active power limit of a CS in W.
    ///
    /// # Errors
    ///
    /// As [`EgLpc::write_limit`].
    pub fn write_failsafe_limit(
        &self,
        spine: &mut Spine,
        system: &RemoteEntityId,
        watts: f64,
        now: Instant,
    ) -> Result<u64, LpcError> {
        if !(watts.is_finite() && watts >= 0.0) {
            return Err(LpcError::Invalid("the failsafe limit must be at least 0 W"));
        }
        let value = DeviceConfigurationKeyValueValueType {
            scaled_number: Some(scaled_number(watts)),
            ..DeviceConfigurationKeyValueValueType::default()
        };
        self.write_failsafe(spine, system, Failsafe::Limit, value, now)
    }

    /// Writes the failsafe duration minimum of a CS, 2 to 24 hours (LPC-TS-015).
    ///
    /// # Errors
    ///
    /// As [`EgLpc::write_limit`].
    pub fn write_failsafe_duration(
        &self,
        spine: &mut Spine,
        system: &RemoteEntityId,
        duration: Duration,
        now: Instant,
    ) -> Result<u64, LpcError> {
        if !FAILSAFE_DURATION_RANGE.contains(&duration) {
            return Err(LpcError::Invalid(
                "the failsafe duration minimum must be 2 to 24 hours",
            ));
        }
        let value = DeviceConfigurationKeyValueValueType {
            duration: Some(format_duration(duration)),
            ..DeviceConfigurationKeyValueValueType::default()
        };
        self.write_failsafe(spine, system, Failsafe::Duration, value, now)
    }

    fn check(&self, system: &RemoteEntityId) -> Result<(), LpcError> {
        if self.systems.contains(system) {
            Ok(())
        } else {
            Err(LpcError::UnknownSystem(system.clone()))
        }
    }

    fn write_failsafe(
        &self,
        spine: &mut Spine,
        system: &RemoteEntityId,
        kind: Failsafe,
        value: DeviceConfigurationKeyValueValueType,
        now: Instant,
    ) -> Result<u64, LpcError> {
        self.check(system)?;
        let current = failsafe_entry(spine, system, kind).ok_or(LpcError::NoData)?;
        if current.is_value_changeable == Some(false) {
            return Err(LpcError::NotChangeable);
        }
        let key_id = current.key_id.ok_or(LpcError::NoData)?;
        let data = DataChoiceGroup::DeviceConfigurationKeyValueListData(
            DeviceConfigurationKeyValueListDataType {
                device_configuration_key_value_data: vec![DeviceConfigurationKeyValueDataType {
                    key_id: Some(key_id),
                    value: Some(value),
                    is_value_changeable: None,
                }],
            },
        );
        write(
            spine,
            system,
            &FeatureTypeType::DeviceConfiguration,
            &self.features.configuration,
            data,
            vec![restricted::partial_filter()],
            now,
        )
    }

    fn connect(&mut self, spine: &mut Spine, system: &RemoteEntityId, now: Instant) {
        let clients = [
            (
                &self.features.load_control,
                FeatureTypeType::LoadControl,
                Binding::Bind,
                &[
                    FunctionType::LoadControlLimitDescriptionListData,
                    FunctionType::LoadControlLimitListData,
                ][..],
            ),
            (
                &self.features.configuration,
                FeatureTypeType::DeviceConfiguration,
                Binding::Bind,
                &[
                    FunctionType::DeviceConfigurationKeyValueDescriptionListData,
                    FunctionType::DeviceConfigurationKeyValueListData,
                ][..],
            ),
            (
                &self.features.diagnosis,
                FeatureTypeType::DeviceDiagnosis,
                Binding::Subscribe,
                &[FunctionType::DeviceDiagnosisHeartbeatData][..],
            ),
            (
                &self.features.electrical_connection,
                FeatureTypeType::ElectricalConnection,
                Binding::Subscribe,
                &[FunctionType::ElectricalConnectionCharacteristicListData][..],
            ),
        ];
        for (client, feature_type, binding, functions) in clients {
            connect_client(
                spine,
                system,
                client,
                &feature_type,
                binding,
                functions,
                now,
            );
        }
        self.heartbeats.insert(system.clone(), now);
    }

    fn data_received(&mut self, system: RemoteEntityId, data: &DataChoiceGroup, now: Instant) {
        #[expect(
            clippy::wildcard_enum_match_arm,
            reason = "only the use case's functions matter"
        )]
        let event = match data {
            DataChoiceGroup::LoadControlLimitListData(_)
            | DataChoiceGroup::LoadControlLimitDescriptionListData(_) => {
                EgEvent::LimitUpdated(system)
            }
            DataChoiceGroup::DeviceConfigurationKeyValueListData(_)
            | DataChoiceGroup::DeviceConfigurationKeyValueDescriptionListData(_) => {
                EgEvent::FailsafeUpdated(system)
            }
            DataChoiceGroup::ElectricalConnectionCharacteristicListData(_) => {
                EgEvent::NominalMaxUpdated(system)
            }
            DataChoiceGroup::DeviceDiagnosisHeartbeatData(_) => {
                self.heartbeats.insert(system.clone(), now);
                if !self.missing.remove(&system) {
                    return;
                }
                EgEvent::HeartbeatResumed(system)
            }
            _ => return,
        };
        self.events.push_back(event);
    }
}

impl UseCase for EgLpc {
    type Event = UseCaseEvent;

    fn start(&mut self, spine: &mut Spine, now: Instant) {
        if let Some(heartbeat) = &mut self.heartbeat {
            heartbeat.start(spine, now);
        }
    }

    fn handle_event(&mut self, spine: &mut Spine, event: &Event, now: Instant) -> ControlFlow<()> {
        let changes = self.systems.update(spine, event);
        for system in changes.added {
            self.connect(spine, &system, now);
            self.events.push_back(EgEvent::Connected(system));
        }
        for system in changes.removed {
            self.heartbeats.remove(&system);
            self.missing.remove(&system);
            self.events.push_back(EgEvent::Disconnected(system));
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
                if let Some(system) = self.systems.owner(*remote, from).cloned() {
                    self.data_received(system, data, now);
                }
            }
            _ => {}
        }
        ControlFlow::Continue(())
    }

    fn handle_timeout(&mut self, spine: &mut Spine, now: Instant) {
        if let Some(heartbeat) = &mut self.heartbeat {
            heartbeat.handle_timeout(spine, now);
        }
        let missing: Vec<RemoteEntityId> = self
            .heartbeats
            .iter()
            .filter(|(system, last)| {
                !self.missing.contains(*system) && **last + HEARTBEAT_TIMEOUT <= now
            })
            .map(|(system, _)| system.clone())
            .collect();
        for system in missing {
            self.missing.insert(system.clone());
            self.events.push_back(EgEvent::HeartbeatMissing(system));
        }
    }

    fn poll_timeout(&self) -> Option<Instant> {
        let heartbeats = self
            .heartbeats
            .iter()
            .filter(|(system, _)| !self.missing.contains(*system))
            .map(|(_, last)| *last + HEARTBEAT_TIMEOUT)
            .min();
        [
            self.heartbeat.as_ref().and_then(Heartbeat::poll_timeout),
            heartbeats,
        ]
        .into_iter()
        .flatten()
        .min()
    }

    fn poll_event(&mut self) -> Option<UseCaseEvent> {
        self.events.pop_front().map(UseCaseEvent::EgLpc)
    }
}

/// Writes changes to a server of the CS: restricted if the server permits it,
/// otherwise the full function with the changes applied.
fn write(
    spine: &mut Spine,
    system: &RemoteEntityId,
    feature_type: &FeatureTypeType,
    client: &FeatureAddress,
    data: DataChoiceGroup,
    filters: Vec<eebus_spine::model::FilterType>,
    now: Instant,
) -> Result<u64, LpcError> {
    let server = system.server(spine, feature_type).ok_or(LpcError::NoData)?;
    let function = eebus_spine::function_of(&data);
    let feature = spine
        .remote(system.remote)
        .and_then(|device| device.feature(&server))
        .ok_or(LpcError::NoData)?;
    let partial = feature
        .functions
        .get(&function)
        .is_some_and(|operations| operations.write.allows_partial());
    if partial {
        return Ok(spine.write_restricted(system.remote, client, &server, data, filters, now)?);
    }
    let full = restricted::apply_filters(&function, feature.data(&function), Some(&data), &filters)
        .map_err(|_| LpcError::NoData)?;
    Ok(spine.write(system.remote, client, &server, full, now)?)
}

/// The APCL entry of a CS, found through its limit descriptions.
fn consumption_limit(spine: &Spine, system: &RemoteEntityId) -> Option<LoadControlLimitDataType> {
    let feature = FeatureTypeType::LoadControl;
    let Some(DataChoiceGroup::LoadControlLimitDescriptionListData(descriptions)) = system.data(
        spine,
        &feature,
        &FunctionType::LoadControlLimitDescriptionListData,
    ) else {
        return None;
    };
    let limit_id = descriptions
        .load_control_limit_description_data
        .iter()
        .find(|description| is_consumption_limit(description))?
        .limit_id?;
    let Some(DataChoiceGroup::LoadControlLimitListData(limits)) =
        system.data(spine, &feature, &FunctionType::LoadControlLimitListData)
    else {
        return None;
    };
    limits
        .load_control_limit_data
        .iter()
        .find(|entry| entry.limit_id == Some(limit_id))
        .cloned()
}

/// A failsafe entry of a CS, found through its key descriptions.
fn failsafe_entry(
    spine: &Spine,
    system: &RemoteEntityId,
    kind: Failsafe,
) -> Option<DeviceConfigurationKeyValueDataType> {
    let feature = FeatureTypeType::DeviceConfiguration;
    let Some(DataChoiceGroup::DeviceConfigurationKeyValueDescriptionListData(descriptions)) =
        system.data(
            spine,
            &feature,
            &FunctionType::DeviceConfigurationKeyValueDescriptionListData,
        )
    else {
        return None;
    };
    let key_id = kind.key_id(&descriptions.device_configuration_key_value_description_data)?;
    let Some(DataChoiceGroup::DeviceConfigurationKeyValueListData(values)) = system.data(
        spine,
        &feature,
        &FunctionType::DeviceConfigurationKeyValueListData,
    ) else {
        return None;
    };
    values
        .device_configuration_key_value_data
        .iter()
        .find(|entry| entry.key_id == Some(key_id))
        .cloned()
}
