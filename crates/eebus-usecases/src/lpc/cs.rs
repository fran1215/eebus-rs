//! The Controllable System (CS) of LPC.

use alloc::collections::{BTreeMap, VecDeque};
use core::ops::ControlFlow;
use core::time::Duration;
use std::time::Instant;

use eebus_spine::model::{
    DataChoiceGroup, DeviceConfigurationKeyValueDataType,
    DeviceConfigurationKeyValueDescriptionDataType,
    DeviceConfigurationKeyValueDescriptionListDataType, DeviceConfigurationKeyValueListDataType,
    DeviceConfigurationKeyValueTypeType, DeviceConfigurationKeyValueValueType,
    ElectricalConnectionCharacteristicContextType, ElectricalConnectionCharacteristicDataType,
    ElectricalConnectionCharacteristicListDataType, ElectricalConnectionCharacteristicTypeType,
    EnergyDirectionType, FeatureTypeType, FilterType, FunctionType, LoadControlCategoryType,
    LoadControlLimitDataType, LoadControlLimitDescriptionDataType,
    LoadControlLimitDescriptionListDataType, LoadControlLimitListDataType,
    LoadControlLimitTypeType, RoleType, ScopeTypeType, UnitOfMeasurementType,
};
use eebus_spine::{
    Access, ErrorNumber, Event, FeatureAddress, LocalDevice, Operations, Request, Spine,
    format_duration, restricted,
};

use super::{
    CONTROLLABLE_SYSTEM, ENERGY_GUARD, FAILSAFE_DURATION_RANGE, Failsafe, HEARTBEAT_INTERVAL_MAX,
    HEARTBEAT_TIMEOUT, LoadLimit, USE_CASE, is_energy_manager, key_duration, key_limit, load_limit,
    time_period,
};
use crate::common::{
    Binding, Partners, add_function, connect_client, declare_use_case, local_data, local_feature,
    next_id, scaled_number, set_local_data,
};
use crate::heartbeat::Heartbeat;
use crate::{RemoteEntityId, SetupError, UseCase, UseCaseEvent};

/// After a heartbeat of the EG, a limit written within this time is evaluated in the
/// states without control (LPC-TS-036).
const WRITE_AFTER_HEARTBEAT: Duration = Duration::from_secs(60);
/// The states without control end after this time without a heartbeat and a limit
/// (LPC-TS-022/1, LPC-TS-022/2).
const CONTROL_TIMEOUT: Duration = Duration::from_secs(120);
/// The EG waits this long for the result of a write: the default response delay
/// (SPINE TS 5.2.5.3), as the CS announces no other. A limit the application has not
/// approved or rejected by then is withdrawn.
const APPROVAL_TIMEOUT: Duration = Duration::from_secs(10);
/// Limits waiting for approval at once; further ones are rejected with `Overload`.
const MAX_PENDING: usize = 16;

/// How the CS decides about limits that an EG writes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Approval {
    /// Valid limits are accepted. A CS applies a limit unless self-protection,
    /// safety or legal reasons prevent it (LPC-TS-035).
    #[default]
    Automatic,
    /// Valid limits wait for [`CsLpc::approve`] or [`CsLpc::reject`], announced with
    /// [`CsEvent::LimitRequested`]. Answer within the response delay (10 s): then
    /// the limit is withdrawn ([`CsEvent::LimitRequestWithdrawn`]), the EG gets
    /// `Timeout`, and the CS goes on as after a rejection.
    Application,
}

/// Settings of a [`CsLpc`]. Start from [`CsLpcConfig::new`] and change the fields you
/// need; more may be added.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct CsLpcConfig {
    /// The failsafe consumption active power limit in W, used after a start and in
    /// the failsafe state (LPC-TS-011, LPC-TS-017). Pass the value an EG last wrote
    /// ([`CsEvent::FailsafeLimitChanged`]), as the CS should keep it (LPC-TS-044).
    pub failsafe_limit: f64,
    /// The failsafe duration minimum, 2 to 24 hours (LPC-TS-013). Default: 2 hours.
    pub failsafe_duration: Duration,
    /// The longest failsafe duration minimum the CS accepts from an EG, between
    /// `failsafe_duration` and 24 hours (LPC-TS-014). Default: 24 hours.
    pub failsafe_duration_max: Duration,
    /// The nominal maximum consumption in W: the device's own, or the contractual
    /// one of an energy manager (LPC-TS-010). Default: unknown.
    pub nominal_max: Option<f64>,
    /// How written limits are approved. Default: [`Approval::Automatic`].
    pub approval: Approval,
    /// Whether the CS uses the state "unlimited/autonomous" when no EG takes control
    /// after a start or after the failsafe state, as LPC-TS-022 permits. Without it,
    /// the CS stays in "init" or "failsafe state". Default: on.
    pub autonomous: bool,
    /// How often the heartbeat is sent, at most 60 s (LPC-TS-007). Default: 30 s.
    pub heartbeat_interval: Duration,
    /// The `measurementId` of the power the limit applies to, for the limit
    /// description; some EGs expect one. Default: none.
    pub limit_measurement: Option<u32>,
}

impl CsLpcConfig {
    /// Defaults with the failsafe limit in W.
    #[must_use]
    pub fn new(failsafe_limit: f64) -> Self {
        Self {
            failsafe_limit,
            failsafe_duration: *FAILSAFE_DURATION_RANGE.start(),
            failsafe_duration_max: *FAILSAFE_DURATION_RANGE.end(),
            nominal_max: None,
            approval: Approval::Automatic,
            autonomous: true,
            heartbeat_interval: Duration::from_secs(30),
            limit_measurement: None,
        }
    }

    fn validate(&self) -> Result<(), SetupError> {
        if !(self.failsafe_limit.is_finite() && self.failsafe_limit >= 0.0) {
            return Err(SetupError::Invalid(
                "the failsafe limit must be at least 0 W",
            ));
        }
        if !FAILSAFE_DURATION_RANGE.contains(&self.failsafe_duration) {
            return Err(SetupError::Invalid(
                "the failsafe duration minimum must be 2 to 24 hours",
            ));
        }
        if !(self.failsafe_duration..=*FAILSAFE_DURATION_RANGE.end())
            .contains(&self.failsafe_duration_max)
        {
            return Err(SetupError::Invalid(
                "the maximum failsafe duration must be between the failsafe duration and 24 hours",
            ));
        }
        if self
            .nominal_max
            .is_some_and(|value| !(value.is_finite() && value >= 0.0))
        {
            return Err(SetupError::Invalid(
                "the nominal maximum must be at least 0 W",
            ));
        }
        if self.heartbeat_interval.is_zero() || self.heartbeat_interval > HEARTBEAT_INTERVAL_MAX {
            return Err(SetupError::Invalid(
                "the heartbeat interval must be at most 60 seconds",
            ));
        }
        Ok(())
    }
}

/// The states of a CS (LPC 2.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LpcState {
    /// After a start: the failsafe limit applies until an EG takes control.
    Init,
    /// Controlled by an EG, without an active limit.
    UnlimitedControlled,
    /// Controlled by an EG with an active limit.
    Limited,
    /// The EG's heartbeat is missing: the failsafe limit applies for at least the
    /// failsafe duration minimum.
    Failsafe,
    /// No EG is in control and no limit applies.
    UnlimitedAutonomous,
}

impl LpcState {
    /// Whether an EG controls the CS.
    #[must_use]
    pub const fn is_controlled(self) -> bool {
        matches!(self, Self::UnlimitedControlled | Self::Limited)
    }
}

/// A limit written by an EG that waits for the application ([`Approval::Application`]).
#[derive(Debug, Clone, PartialEq)]
pub struct PendingLimit {
    /// Identifies it for [`CsLpc::approve`] and [`CsLpc::reject`].
    pub id: u64,
    /// The limit.
    pub limit: LoadLimit,
}

/// What a [`CsLpc`] reports.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum CsEvent {
    /// The state, or the power limit the device must keep, changed; see
    /// [`CsLpc::power_limit`].
    StateChanged {
        /// The new state.
        state: LpcState,
        /// The consumption limit in W to keep now, if any.
        power_limit: Option<f64>,
    },
    /// An EG wrote a limit: approve or reject it ([`Approval::Application`]).
    LimitRequested(PendingLimit),
    /// A limit waiting for approval can no longer be approved or rejected: the
    /// response delay passed, or its EG disconnected.
    LimitRequestWithdrawn(u64),
    /// The limit changed because an EG wrote it.
    LimitChanged(LoadLimit),
    /// An EG changed the failsafe limit; keep it persistently (LPC-TS-044) and
    /// prefer it over values from a user interface (LPC-TS-011/2).
    FailsafeLimitChanged(f64),
    /// An EG changed the failsafe duration minimum, or a rejected value led to the
    /// maximum (LPC-TS-016); keep it persistently.
    FailsafeDurationChanged(Duration),
    /// An entity announcing the EG actor is connected.
    EnergyGuardConnected(RemoteEntityId),
    /// An EG is gone.
    EnergyGuardDisconnected(RemoteEntityId),
}

/// There is no pending limit with this id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("no pending limit {0}")]
pub struct NoPendingLimit(pub u64);

/// A written limit waiting for approval.
#[derive(Debug)]
struct Pending {
    request: Request,
    /// The limit function after the write.
    data: DataChoiceGroup,
    limit: LoadLimit,
    /// The EG stops waiting for the result.
    deadline: Instant,
}

/// The local features of the use case.
#[derive(Debug)]
struct Features {
    load_control: FeatureAddress,
    configuration: FeatureAddress,
    diagnosis_client: FeatureAddress,
    electrical_connection: FeatureAddress,
}

/// Identifiers of the use case's data in the shared features.
#[derive(Debug)]
struct Ids {
    limit: u32,
    failsafe_limit: u32,
    failsafe_duration: u32,
    characteristic: u32,
    characteristic_type: ElectricalConnectionCharacteristicTypeType,
}

/// Timers of the state machine.
#[derive(Debug, Default)]
struct Timers {
    /// "init" ends (LPC-TS-022/1).
    init: Option<Instant>,
    /// The failsafe duration minimum ends (LPC-TS-022/3).
    failsafe: Option<Instant>,
    /// The EG's heartbeat is back in the failsafe state, but no limit followed
    /// (LPC-TS-022/2).
    no_limit: Option<Instant>,
    /// The duration of the active limit ends (LPC-TS-025).
    limit: Option<Instant>,
}

/// The Controllable System of Limitation of Power Consumption: a device whose
/// consumption an Energy Guard limits; see the [module documentation](super).
///
/// The application keeps the consumption below [`CsLpc::power_limit`], following
/// [`CsEvent::StateChanged`].
#[derive(Debug)]
pub struct CsLpc {
    config: CsLpcConfig,
    features: Features,
    ids: Ids,
    heartbeat: Option<Heartbeat>,
    energy_guards: Partners,
    state: LpcState,
    limit: LoadLimit,
    failsafe_limit: f64,
    failsafe_duration: Duration,
    nominal_max: Option<f64>,
    last_heartbeat: Option<Instant>,
    timers: Timers,
    pending: BTreeMap<u64, Pending>,
    next_pending: u64,
    announced: Option<(LpcState, Option<f64>)>,
    events: VecDeque<CsEvent>,
}

impl CsLpc {
    /// Sets up the use case on the local `entity`: a `LoadControl` server with the
    /// limit, a `DeviceConfiguration` server with the failsafe values, a
    /// `DeviceDiagnosis` server with the heartbeat and a client for the EG's, and an
    /// `ElectricalConnection` server with the nominal maximum. Existing features of
    /// these types are shared.
    ///
    /// # Errors
    ///
    /// [`SetupError::NoEntity`], or [`SetupError::Invalid`] for settings outside the
    /// use case's ranges.
    pub fn new(
        device: &mut LocalDevice,
        entity: &[u32],
        config: CsLpcConfig,
    ) -> Result<Self, SetupError> {
        config.validate()?;
        let server = RoleType::Server;
        let load_control = local_feature(device, entity, FeatureTypeType::LoadControl, server)?;
        let configuration =
            local_feature(device, entity, FeatureTypeType::DeviceConfiguration, server)?;
        let diagnosis = local_feature(device, entity, FeatureTypeType::DeviceDiagnosis, server)?;
        let diagnosis_client = local_feature(
            device,
            entity,
            FeatureTypeType::DeviceDiagnosis,
            RoleType::Client,
        )?;
        let electrical_connection = local_feature(
            device,
            entity,
            FeatureTypeType::ElectricalConnection,
            server,
        )?;
        let features = Features {
            load_control,
            configuration,
            diagnosis_client,
            electrical_connection,
        };
        let limit = add_limit(device, &features.load_control, &config);
        let (failsafe_limit, failsafe_duration) =
            add_failsafe_keys(device, &features.configuration, &config);
        let characteristic_type = if is_energy_manager(device.device_type.as_ref()) {
            ElectricalConnectionCharacteristicTypeType::ContractualConsumptionNominalMax
        } else {
            ElectricalConnectionCharacteristicTypeType::PowerConsumptionNominalMax
        };
        let characteristic = add_characteristic(
            device,
            &features.electrical_connection,
            &characteristic_type,
            config.nominal_max,
        );
        let heartbeat = Heartbeat::install(device, &diagnosis, config.heartbeat_interval);
        declare_use_case(
            device,
            entity,
            CONTROLLABLE_SYSTEM,
            USE_CASE,
            vec![1, 2, 3, 4],
        );
        Ok(Self {
            failsafe_limit: config.failsafe_limit,
            failsafe_duration: config.failsafe_duration,
            nominal_max: config.nominal_max,
            config,
            features,
            ids: Ids {
                limit,
                failsafe_limit,
                failsafe_duration,
                characteristic,
                characteristic_type,
            },
            heartbeat,
            energy_guards: Partners::new(ENERGY_GUARD, USE_CASE),
            state: LpcState::Init,
            limit: LoadLimit {
                value: 0.0,
                active: false,
                duration: None,
            },
            last_heartbeat: None,
            timers: Timers::default(),
            pending: BTreeMap::new(),
            next_pending: 0,
            announced: None,
            events: VecDeque::new(),
        })
    }

    /// The current state.
    #[must_use]
    pub const fn state(&self) -> LpcState {
        self.state
    }

    /// The consumption limit in W the device must keep now: the failsafe limit in
    /// "init" and "failsafe state", the written limit in "limited", none otherwise.
    #[must_use]
    pub const fn power_limit(&self) -> Option<f64> {
        match self.state {
            LpcState::Init | LpcState::Failsafe => Some(self.failsafe_limit),
            LpcState::Limited => Some(self.limit.value),
            LpcState::UnlimitedControlled | LpcState::UnlimitedAutonomous => None,
        }
    }

    /// The active power consumption limit as last accepted.
    #[must_use]
    pub const fn limit(&self) -> LoadLimit {
        self.limit
    }

    /// The failsafe consumption active power limit in W.
    #[must_use]
    pub const fn failsafe_limit(&self) -> f64 {
        self.failsafe_limit
    }

    /// The failsafe duration minimum.
    #[must_use]
    pub const fn failsafe_duration(&self) -> Duration {
        self.failsafe_duration
    }

    /// The nominal maximum consumption in W.
    #[must_use]
    pub const fn nominal_max(&self) -> Option<f64> {
        self.nominal_max
    }

    /// When the last heartbeat of an EG arrived.
    #[must_use]
    pub const fn last_heartbeat(&self) -> Option<Instant> {
        self.last_heartbeat
    }

    /// The connected entities that announce the EG actor.
    pub fn energy_guards(&self) -> impl Iterator<Item = &RemoteEntityId> {
        self.energy_guards.iter()
    }

    /// Limits waiting for approval.
    pub fn pending_limits(&self) -> impl Iterator<Item = PendingLimit> + '_ {
        self.pending.iter().map(|(id, pending)| PendingLimit {
            id: *id,
            limit: pending.limit,
        })
    }

    /// Accepts a pending limit ([`Approval::Application`]).
    ///
    /// # Errors
    ///
    /// [`NoPendingLimit`] if it is not pending (any more).
    pub fn approve(
        &mut self,
        spine: &mut Spine,
        id: u64,
        now: Instant,
    ) -> Result<(), NoPendingLimit> {
        let pending = self.pending.remove(&id).ok_or(NoPendingLimit(id))?;
        self.accept_limit(spine, &pending.request, pending.data, pending.limit, now);
        Ok(())
    }

    /// Rejects a pending limit because the device cannot apply it
    /// ([`Approval::Application`]); the EG gets `reason`.
    ///
    /// # Errors
    ///
    /// [`NoPendingLimit`] if it is not pending (any more).
    pub fn reject(
        &mut self,
        spine: &mut Spine,
        id: u64,
        reason: Option<String>,
        now: Instant,
    ) -> Result<(), NoPendingLimit> {
        let pending = self.pending.remove(&id).ok_or(NoPendingLimit(id))?;
        spine.reject_write(&pending.request, ErrorNumber::CommandRejected, reason);
        self.limit_not_accepted(spine, now);
        Ok(())
    }

    /// Ends an active limit early because self-protection, safety or legal reasons
    /// require it; the CS changes to "unlimited/controlled" (LPC-TS-045).
    pub fn deactivate_limit(&mut self, spine: &mut Spine, now: Instant) {
        if self.state == LpcState::Limited {
            self.enter(spine, LpcState::UnlimitedControlled, now);
        }
    }

    /// Changes the failsafe limit locally, e.g. from a user interface.
    ///
    /// # Errors
    ///
    /// [`SetupError::Invalid`] for a negative value.
    pub fn set_failsafe_limit(&mut self, spine: &mut Spine, value: f64) -> Result<(), SetupError> {
        if !(value.is_finite() && value >= 0.0) {
            return Err(SetupError::Invalid(
                "the failsafe limit must be at least 0 W",
            ));
        }
        self.failsafe_limit = value;
        self.publish_failsafe(spine);
        self.announce();
        Ok(())
    }

    /// Changes the failsafe duration minimum locally.
    ///
    /// # Errors
    ///
    /// [`SetupError::Invalid`] outside 2 to 24 hours.
    pub fn set_failsafe_duration(
        &mut self,
        spine: &mut Spine,
        duration: Duration,
    ) -> Result<(), SetupError> {
        if !FAILSAFE_DURATION_RANGE.contains(&duration) {
            return Err(SetupError::Invalid(
                "the failsafe duration minimum must be 2 to 24 hours",
            ));
        }
        self.failsafe_duration = duration;
        self.publish_failsafe(spine);
        Ok(())
    }

    /// Changes the nominal maximum consumption.
    ///
    /// # Errors
    ///
    /// [`SetupError::Invalid`] for a negative value.
    pub fn set_nominal_max(&mut self, spine: &mut Spine, value: f64) -> Result<(), SetupError> {
        if !(value.is_finite() && value >= 0.0) {
            return Err(SetupError::Invalid(
                "the nominal maximum must be at least 0 W",
            ));
        }
        self.nominal_max = Some(value);
        let data = characteristic_data(
            spine.device(),
            &self.features.electrical_connection,
            self.ids.characteristic,
            &self.ids.characteristic_type,
            Some(value),
        );
        drop(spine.set_data(&self.features.electrical_connection, data));
        Ok(())
    }

    // --- Events -----------------------------------------------------------------

    fn heartbeat_received(&mut self, now: Instant) {
        self.last_heartbeat = Some(now);
        if self.state == LpcState::Failsafe && self.timers.no_limit.is_none() {
            self.timers.no_limit = Some(now + CONTROL_TIMEOUT);
        }
    }

    fn recent_heartbeat(&self, now: Instant) -> bool {
        self.last_heartbeat.is_some_and(|heartbeat| {
            now.saturating_duration_since(heartbeat) <= WRITE_AFTER_HEARTBEAT
        })
    }

    /// A write to the limit function (LPC scenario 1).
    fn limit_written(
        &mut self,
        spine: &mut Spine,
        request: &Request,
        data: &DataChoiceGroup,
        filters: &[FilterType],
        now: Instant,
    ) {
        let reject = |spine: &mut Spine, reason: &str| {
            spine.reject_write(
                request,
                ErrorNumber::CommandRejected,
                Some(reason.to_owned()),
            );
        };
        // LPC-TS-036: without control, only a limit right after a heartbeat counts.
        if !self.state.is_controlled() && !self.recent_heartbeat(now) {
            return reject(spine, "no heartbeat of the Energy Guard");
        }
        let function = FunctionType::LoadControlLimitListData;
        let current = local_data(spine.device(), &self.features.load_control, &function);
        let Ok(result) = restricted::apply_filters(&function, current, Some(data), filters) else {
            return reject(spine, "invalid limit data");
        };
        let DataChoiceGroup::LoadControlLimitListData(list) = &result else {
            return reject(spine, "invalid limit data");
        };
        let ours = |entry: &LoadControlLimitDataType| entry.limit_id == Some(self.ids.limit);
        if !list.load_control_limit_data.iter().all(ours) {
            return reject(spine, "unknown limit");
        }
        let Some(limit) = list
            .load_control_limit_data
            .iter()
            .find(|entry| ours(entry))
            .and_then(load_limit)
        else {
            return reject(spine, "the limit has no value");
        };
        // LPC-TS-035/1: negative limits are rejected.
        if !(limit.value.is_finite() && limit.value >= 0.0) {
            reject(spine, "the limit must be at least 0 W");
            return self.limit_not_accepted(spine, now);
        }
        match self.config.approval {
            Approval::Automatic => self.accept_limit(spine, request, result, limit, now),
            Approval::Application => {
                if self.pending.len() >= MAX_PENDING {
                    return spine.reject_write(
                        request,
                        ErrorNumber::Overload,
                        Some("too many limits wait for approval".to_owned()),
                    );
                }
                let id = self.next_pending;
                self.next_pending = self.next_pending.wrapping_add(1);
                self.pending.insert(
                    id,
                    Pending {
                        request: request.clone(),
                        data: result,
                        limit,
                        deadline: now + APPROVAL_TIMEOUT,
                    },
                );
                self.events
                    .push_back(CsEvent::LimitRequested(PendingLimit { id, limit }));
            }
        }
    }

    fn accept_limit(
        &mut self,
        spine: &mut Spine,
        request: &Request,
        data: DataChoiceGroup,
        limit: LoadLimit,
        now: Instant,
    ) {
        if spine.accept_write(request, data).is_err() {
            return;
        }
        self.limit = limit;
        self.events.push_back(CsEvent::LimitChanged(limit));
        if limit.active {
            // A duration beyond what `Instant` can count has no end.
            self.timers.limit = limit
                .duration
                .and_then(|duration| now.checked_add(duration));
            self.enter(spine, LpcState::Limited, now);
        } else {
            self.enter(spine, LpcState::UnlimitedControlled, now);
        }
    }

    /// Removes the pending limits that `ends` selects and reports them withdrawn.
    fn withdraw(&mut self, ends: impl Fn(&Pending) -> bool) -> Vec<Pending> {
        let ids: Vec<u64> = self
            .pending
            .iter()
            .filter(|(_, pending)| ends(pending))
            .map(|(id, _)| *id)
            .collect();
        ids.into_iter()
            .filter_map(|id| {
                let pending = self.pending.remove(&id)?;
                self.events.push_back(CsEvent::LimitRequestWithdrawn(id));
                Some(pending)
            })
            .collect()
    }

    /// A limit after a heartbeat was not accepted: control starts without a limit
    /// (LPC-TS-018, LPC-TS-031), or the state stays (LPC-TS-023, LPC-TS-024).
    fn limit_not_accepted(&mut self, spine: &mut Spine, now: Instant) {
        if !self.state.is_controlled() {
            self.enter(spine, LpcState::UnlimitedControlled, now);
        }
    }

    /// A write to the failsafe values (LPC scenario 2).
    fn failsafe_written(
        &mut self,
        spine: &mut Spine,
        request: &Request,
        data: &DataChoiceGroup,
        filters: &[FilterType],
    ) {
        let reject = |spine: &mut Spine, reason: &str| {
            spine.reject_write(
                request,
                ErrorNumber::CommandRejected,
                Some(reason.to_owned()),
            );
        };
        // LPC-TS-037: without control, other data points wait for a heartbeat and a
        // limit.
        if !self.state.is_controlled() {
            return reject(spine, "the Energy Guard has not taken control");
        }
        let function = FunctionType::DeviceConfigurationKeyValueListData;
        let current = local_data(spine.device(), &self.features.configuration, &function);
        let Ok(result) = restricted::apply_filters(&function, current, Some(data), filters) else {
            return reject(spine, "invalid configuration data");
        };
        let DataChoiceGroup::DeviceConfigurationKeyValueListData(list) = &result else {
            return reject(spine, "invalid configuration data");
        };
        // Only the failsafe values may change.
        let before = current_keys(current);
        let foreign_change = list
            .device_configuration_key_value_data
            .iter()
            .any(|entry| {
                let ours = entry.key_id == Some(self.ids.failsafe_limit)
                    || entry.key_id == Some(self.ids.failsafe_duration);
                !ours && !before.contains(entry)
            });
        if foreign_change {
            return reject(spine, "only the failsafe values can be written");
        }
        let entry = |key: u32| {
            list.device_configuration_key_value_data
                .iter()
                .find(|entry| entry.key_id == Some(key))
        };
        let (Some(limit), Some(duration)) = (
            entry(self.ids.failsafe_limit).and_then(key_limit),
            entry(self.ids.failsafe_duration).and_then(key_duration),
        ) else {
            return reject(spine, "a failsafe value is missing");
        };
        if !(limit.is_finite() && limit >= 0.0) {
            return reject(spine, "the failsafe limit must be at least 0 W");
        }
        if duration < *FAILSAFE_DURATION_RANGE.start() {
            return reject(
                spine,
                "the failsafe duration minimum must be at least 2 hours",
            );
        }
        if duration > self.config.failsafe_duration_max {
            reject(spine, "the failsafe duration minimum is too long");
            // LPC-TS-016: then the maximum applies.
            let maximum = self.config.failsafe_duration_max;
            if self.failsafe_duration != maximum {
                self.failsafe_duration = maximum;
                self.publish_failsafe(spine);
                self.events
                    .push_back(CsEvent::FailsafeDurationChanged(maximum));
            }
            return;
        }
        if spine.accept_write(request, result).is_err() {
            return;
        }
        // Exact comparisons: any change is reported.
        if limit.to_bits() != self.failsafe_limit.to_bits() {
            self.failsafe_limit = limit;
            self.events.push_back(CsEvent::FailsafeLimitChanged(limit));
        }
        if duration != self.failsafe_duration {
            self.failsafe_duration = duration;
            self.events
                .push_back(CsEvent::FailsafeDurationChanged(duration));
        }
        self.announce();
    }

    // --- State machine ----------------------------------------------------------

    fn enter(&mut self, spine: &mut Spine, state: LpcState, now: Instant) {
        if state != LpcState::Limited {
            // LPC-TS-009: the limit is active only in "limited".
            self.timers.limit = None;
            if self.limit.active {
                self.limit.active = false;
                self.limit.duration = None;
                self.publish_limit(spine);
            }
        }
        match state {
            LpcState::Init => {
                self.timers = Timers {
                    init: Some(now + CONTROL_TIMEOUT),
                    ..Timers::default()
                };
            }
            LpcState::Failsafe => {
                self.timers.failsafe = Some(now + self.failsafe_duration);
                self.timers.no_limit = None;
                self.timers.init = None;
            }
            LpcState::UnlimitedControlled | LpcState::Limited => {
                // Control starts with the heartbeat that allowed the limit; the
                // deadline counts from there.
                self.last_heartbeat.get_or_insert(now);
                self.timers.init = None;
                self.timers.failsafe = None;
                self.timers.no_limit = None;
            }
            LpcState::UnlimitedAutonomous => {
                self.timers.init = None;
                self.timers.failsafe = None;
                self.timers.no_limit = None;
            }
        }
        self.state = state;
        self.announce();
    }

    /// Reports the state and the power limit when either changed.
    fn announce(&mut self) {
        let current = (self.state, self.power_limit());
        if self.announced != Some(current) {
            self.announced = Some(current);
            self.events.push_back(CsEvent::StateChanged {
                state: current.0,
                power_limit: current.1,
            });
        }
    }

    /// The heartbeat deadline in the controlled states.
    fn heartbeat_deadline(&self) -> Option<Instant> {
        self.last_heartbeat
            .filter(|_| self.state.is_controlled())
            .map(|last| last + HEARTBEAT_TIMEOUT)
    }

    // --- Local data -------------------------------------------------------------

    fn publish_limit(&self, spine: &mut Spine) {
        let data = DataChoiceGroup::LoadControlLimitListData(LoadControlLimitListDataType {
            load_control_limit_data: vec![LoadControlLimitDataType {
                limit_id: Some(self.ids.limit),
                is_limit_changeable: Some(true),
                is_limit_active: Some(self.limit.active),
                time_period: time_period(self.limit.duration.filter(|_| self.limit.active)),
                value: Some(scaled_number(self.limit.value)),
            }],
        });
        drop(spine.set_data(&self.features.load_control, data));
    }

    fn publish_failsafe(&self, spine: &mut Spine) {
        let function = FunctionType::DeviceConfigurationKeyValueListData;
        let mut entries = match local_data(spine.device(), &self.features.configuration, &function)
        {
            Some(DataChoiceGroup::DeviceConfigurationKeyValueListData(list)) => {
                list.device_configuration_key_value_data.clone()
            }
            _ => Vec::new(),
        };
        set_key(
            &mut entries,
            self.ids.failsafe_limit,
            limit_value(self.failsafe_limit),
        );
        set_key(
            &mut entries,
            self.ids.failsafe_duration,
            duration_value(self.failsafe_duration),
        );
        let data = DataChoiceGroup::DeviceConfigurationKeyValueListData(
            DeviceConfigurationKeyValueListDataType {
                device_configuration_key_value_data: entries,
            },
        );
        drop(spine.set_data(&self.features.configuration, data));
    }
}

impl UseCase for CsLpc {
    type Event = UseCaseEvent;

    fn start(&mut self, spine: &mut Spine, now: Instant) {
        if let Some(heartbeat) = &mut self.heartbeat {
            heartbeat.start(spine, now);
        }
        // LPC-TS-009/2, LPC-TS-017: a start begins in "init" with the failsafe limit.
        self.enter(spine, LpcState::Init, now);
    }

    fn handle_event(&mut self, spine: &mut Spine, event: &Event, now: Instant) -> ControlFlow<()> {
        let changes = self.energy_guards.update(spine, event);
        for partner in changes.added {
            connect_client(
                spine,
                &partner,
                &self.features.diagnosis_client,
                &FeatureTypeType::DeviceDiagnosis,
                Binding::Subscribe,
                &[FunctionType::DeviceDiagnosisHeartbeatData],
                now,
            );
            self.events
                .push_back(CsEvent::EnergyGuardConnected(partner));
        }
        for partner in changes.removed {
            self.events
                .push_back(CsEvent::EnergyGuardDisconnected(partner));
        }
        if let Event::Disconnected(remote) = event {
            // Nobody waits for their result any more.
            drop(self.withdraw(|pending| pending.request.remote == *remote));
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
                let heartbeat = matches!(**data, DataChoiceGroup::DeviceDiagnosisHeartbeatData(_));
                if heartbeat && self.energy_guards.owner(*remote, from).is_some() {
                    self.heartbeat_received(now);
                }
            }
            Event::WriteRequest {
                request,
                data,
                filters,
            } => {
                let ours = request.destination == self.features.load_control
                    || request.destination == self.features.configuration;
                if ours
                    && self
                        .energy_guards
                        .owner(request.remote, &request.source)
                        .is_none()
                {
                    spine.reject_write(
                        request,
                        ErrorNumber::CommandRejected,
                        Some("not an Energy Guard".to_owned()),
                    );
                    return ControlFlow::Break(());
                }
                if request.destination == self.features.load_control {
                    self.limit_written(spine, request, data, filters, now);
                    return ControlFlow::Break(());
                }
                if request.destination == self.features.configuration {
                    self.failsafe_written(spine, request, data, filters);
                    return ControlFlow::Break(());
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
        let expired = self.withdraw(|pending| pending.deadline <= now);
        for pending in &expired {
            spine.reject_write(
                &pending.request,
                ErrorNumber::Timeout,
                Some("not approved in time".to_owned()),
            );
        }
        if !expired.is_empty() {
            self.limit_not_accepted(spine, now);
        }
        let due = |deadline: Option<Instant>| deadline.is_some_and(|deadline| deadline <= now);
        match self.state {
            LpcState::Limited if due(self.timers.limit) => {
                // LPC-TS-008, LPC-TS-025: the duration expired.
                self.enter(spine, LpcState::UnlimitedControlled, now);
            }
            LpcState::Init if self.config.autonomous && due(self.timers.init) => {
                self.enter(spine, LpcState::UnlimitedAutonomous, now);
            }
            LpcState::Failsafe
                if self.config.autonomous
                    && (due(self.timers.failsafe) || due(self.timers.no_limit)) =>
            {
                self.enter(spine, LpcState::UnlimitedAutonomous, now);
            }
            LpcState::Init
            | LpcState::UnlimitedControlled
            | LpcState::Limited
            | LpcState::Failsafe
            | LpcState::UnlimitedAutonomous => {}
        }
        // LPC-TS-028, LPC-TS-029: a missing heartbeat ends the control.
        if due(self.heartbeat_deadline()) {
            self.enter(spine, LpcState::Failsafe, now);
        }
    }

    fn poll_timeout(&self) -> Option<Instant> {
        let state = match self.state {
            LpcState::Init if self.config.autonomous => self.timers.init,
            LpcState::Failsafe if self.config.autonomous => {
                [self.timers.failsafe, self.timers.no_limit]
                    .into_iter()
                    .flatten()
                    .min()
            }
            LpcState::Limited => self.timers.limit,
            LpcState::Init
            | LpcState::Failsafe
            | LpcState::UnlimitedControlled
            | LpcState::UnlimitedAutonomous => None,
        };
        [
            self.heartbeat.as_ref().and_then(Heartbeat::poll_timeout),
            state,
            self.heartbeat_deadline(),
            self.pending.values().map(|pending| pending.deadline).min(),
        ]
        .into_iter()
        .flatten()
        .min()
    }

    fn poll_event(&mut self) -> Option<UseCaseEvent> {
        self.events.pop_front().map(UseCaseEvent::CsLpc)
    }
}

// --- Setup -----------------------------------------------------------------------

/// Adds the limit description and the deactivated limit; returns the limit id.
fn add_limit(device: &mut LocalDevice, feature: &FeatureAddress, config: &CsLpcConfig) -> u32 {
    let descriptions = FunctionType::LoadControlLimitDescriptionListData;
    let limits = FunctionType::LoadControlLimitListData;
    add_function(device, feature, descriptions.clone(), Operations::READ);
    add_function(
        device,
        feature,
        limits.clone(),
        Operations {
            read: Access::Full,
            write: Access::Partial,
        },
    );
    if let Some(local) = device.feature_mut(feature) {
        local.binding.required_for_write = true;
    }
    let mut description_list = match local_data(device, feature, &descriptions) {
        Some(DataChoiceGroup::LoadControlLimitDescriptionListData(list)) => {
            list.load_control_limit_description_data.clone()
        }
        _ => Vec::new(),
    };
    let limit_id = next_id(description_list.iter().filter_map(|d| d.limit_id));
    description_list.push(LoadControlLimitDescriptionDataType {
        limit_id: Some(limit_id),
        limit_type: Some(LoadControlLimitTypeType::SignDependentAbsValueLimit),
        limit_category: Some(LoadControlCategoryType::Obligation),
        limit_direction: Some(EnergyDirectionType::Consume),
        measurement_id: config.limit_measurement,
        unit: Some(UnitOfMeasurementType::W),
        scope_type: Some(ScopeTypeType::ActivePowerLimit),
        ..LoadControlLimitDescriptionDataType::default()
    });
    let mut limit_list = match local_data(device, feature, &limits) {
        Some(DataChoiceGroup::LoadControlLimitListData(list)) => {
            list.load_control_limit_data.clone()
        }
        _ => Vec::new(),
    };
    limit_list.push(LoadControlLimitDataType {
        limit_id: Some(limit_id),
        is_limit_changeable: Some(true),
        is_limit_active: Some(false),
        time_period: None,
        value: Some(scaled_number(0.0)),
    });
    set_local_data(
        device,
        feature,
        DataChoiceGroup::LoadControlLimitDescriptionListData(
            LoadControlLimitDescriptionListDataType {
                load_control_limit_description_data: description_list,
            },
        ),
    );
    set_local_data(
        device,
        feature,
        DataChoiceGroup::LoadControlLimitListData(LoadControlLimitListDataType {
            load_control_limit_data: limit_list,
        }),
    );
    limit_id
}

/// Adds the failsafe keys and values; returns their key ids. The failsafe duration
/// minimum is shared with "Limitation of Power Production" (LPC-TS-041).
fn add_failsafe_keys(
    device: &mut LocalDevice,
    feature: &FeatureAddress,
    config: &CsLpcConfig,
) -> (u32, u32) {
    let descriptions = FunctionType::DeviceConfigurationKeyValueDescriptionListData;
    let values = FunctionType::DeviceConfigurationKeyValueListData;
    add_function(device, feature, descriptions.clone(), Operations::READ);
    add_function(
        device,
        feature,
        values.clone(),
        Operations {
            read: Access::Full,
            write: Access::Partial,
        },
    );
    if let Some(local) = device.feature_mut(feature) {
        local.binding.required_for_write = true;
    }
    let mut description_list = match local_data(device, feature, &descriptions) {
        Some(DataChoiceGroup::DeviceConfigurationKeyValueDescriptionListData(list)) => {
            list.device_configuration_key_value_description_data.clone()
        }
        _ => Vec::new(),
    };
    let mut key = |kind: Failsafe, value_type, unit| {
        if let Some(id) = kind.key_id(&description_list) {
            return id;
        }
        let id = next_id(description_list.iter().filter_map(|d| d.key_id));
        description_list.push(DeviceConfigurationKeyValueDescriptionDataType {
            key_id: Some(id),
            key_name: Some(kind.key_name()),
            value_type: Some(value_type),
            unit,
            ..DeviceConfigurationKeyValueDescriptionDataType::default()
        });
        id
    };
    let limit_key = key(
        Failsafe::Limit,
        DeviceConfigurationKeyValueTypeType::ScaledNumber,
        Some(UnitOfMeasurementType::W),
    );
    let duration_key = key(
        Failsafe::Duration,
        DeviceConfigurationKeyValueTypeType::Duration,
        None,
    );
    let mut value_list = match local_data(device, feature, &values) {
        Some(DataChoiceGroup::DeviceConfigurationKeyValueListData(list)) => {
            list.device_configuration_key_value_data.clone()
        }
        _ => Vec::new(),
    };
    set_key(
        &mut value_list,
        limit_key,
        limit_value(config.failsafe_limit),
    );
    set_key(
        &mut value_list,
        duration_key,
        duration_value(config.failsafe_duration),
    );
    set_local_data(
        device,
        feature,
        DataChoiceGroup::DeviceConfigurationKeyValueDescriptionListData(
            DeviceConfigurationKeyValueDescriptionListDataType {
                device_configuration_key_value_description_data: description_list,
            },
        ),
    );
    set_local_data(
        device,
        feature,
        DataChoiceGroup::DeviceConfigurationKeyValueListData(
            DeviceConfigurationKeyValueListDataType {
                device_configuration_key_value_data: value_list,
            },
        ),
    );
    (limit_key, duration_key)
}

fn limit_value(watts: f64) -> DeviceConfigurationKeyValueValueType {
    DeviceConfigurationKeyValueValueType {
        scaled_number: Some(scaled_number(watts)),
        ..DeviceConfigurationKeyValueValueType::default()
    }
}

fn duration_value(duration: Duration) -> DeviceConfigurationKeyValueValueType {
    DeviceConfigurationKeyValueValueType {
        duration: Some(format_duration(duration)),
        ..DeviceConfigurationKeyValueValueType::default()
    }
}

/// Sets the value of `key`, adding the entry if missing.
fn set_key(
    entries: &mut Vec<DeviceConfigurationKeyValueDataType>,
    key: u32,
    value: DeviceConfigurationKeyValueValueType,
) {
    let entry = DeviceConfigurationKeyValueDataType {
        key_id: Some(key),
        value: Some(value),
        is_value_changeable: Some(true),
    };
    match entries.iter_mut().find(|entry| entry.key_id == Some(key)) {
        Some(existing) => *existing = entry,
        None => entries.push(entry),
    }
}

fn current_keys(data: Option<&DataChoiceGroup>) -> Vec<DeviceConfigurationKeyValueDataType> {
    match data {
        Some(DataChoiceGroup::DeviceConfigurationKeyValueListData(list)) => {
            list.device_configuration_key_value_data.clone()
        }
        _ => Vec::new(),
    }
}

/// Adds the nominal maximum characteristic; returns its id.
fn add_characteristic(
    device: &mut LocalDevice,
    feature: &FeatureAddress,
    characteristic_type: &ElectricalConnectionCharacteristicTypeType,
    value: Option<f64>,
) -> u32 {
    let function = FunctionType::ElectricalConnectionCharacteristicListData;
    add_function(device, feature, function.clone(), Operations::READ);
    let existing = match local_data(device, feature, &function) {
        Some(DataChoiceGroup::ElectricalConnectionCharacteristicListData(list)) => {
            list.electrical_connection_characteristic_data.clone()
        }
        _ => Vec::new(),
    };
    let id = next_id(existing.iter().filter_map(|c| c.characteristic_id));
    let mut list = existing;
    list.push(characteristic(id, characteristic_type, value));
    set_local_data(
        device,
        feature,
        DataChoiceGroup::ElectricalConnectionCharacteristicListData(
            ElectricalConnectionCharacteristicListDataType {
                electrical_connection_characteristic_data: list,
            },
        ),
    );
    id
}

fn characteristic(
    id: u32,
    characteristic_type: &ElectricalConnectionCharacteristicTypeType,
    value: Option<f64>,
) -> ElectricalConnectionCharacteristicDataType {
    // Electrical connection and parameter 0, as a Monitored Unit (MPC) on the same
    // entity numbers its total power.
    ElectricalConnectionCharacteristicDataType {
        electrical_connection_id: Some(0),
        parameter_id: Some(0),
        characteristic_id: Some(id),
        characteristic_context: Some(ElectricalConnectionCharacteristicContextType::Entity),
        characteristic_type: Some(characteristic_type.clone()),
        value: value.map(scaled_number),
        unit: Some(UnitOfMeasurementType::W),
    }
}

/// The characteristic function with the nominal maximum changed.
fn characteristic_data(
    device: &LocalDevice,
    feature: &FeatureAddress,
    id: u32,
    characteristic_type: &ElectricalConnectionCharacteristicTypeType,
    value: Option<f64>,
) -> DataChoiceGroup {
    let function = FunctionType::ElectricalConnectionCharacteristicListData;
    let mut list = match local_data(device, feature, &function) {
        Some(DataChoiceGroup::ElectricalConnectionCharacteristicListData(list)) => {
            list.electrical_connection_characteristic_data.clone()
        }
        _ => Vec::new(),
    };
    let updated = characteristic(id, characteristic_type, value);
    match list
        .iter_mut()
        .find(|entry| entry.characteristic_id == Some(id))
    {
        Some(entry) => *entry = updated,
        None => list.push(updated),
    }
    DataChoiceGroup::ElectricalConnectionCharacteristicListData(
        ElectricalConnectionCharacteristicListDataType {
            electrical_connection_characteristic_data: list,
        },
    )
}
