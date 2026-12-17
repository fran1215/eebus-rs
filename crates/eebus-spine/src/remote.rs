//! What this node knows about a remote device from its detailed discovery
//! (SPINE TS 7.1).

use alloc::collections::BTreeMap;
use core::num::NonZeroUsize;
use core::time::Duration;

use eebus_spine_model::{
    DataChoiceGroup, DeviceTypeType, EntityTypeType, FeatureSpecificUsageType, FeatureTypeType,
    FunctionType, NetworkManagementDeviceDescriptionDataType,
    NetworkManagementEntityDescriptionDataType, NetworkManagementFeatureDescriptionDataType,
    NetworkManagementFeatureSetType, NetworkManagementStateChangeType,
    NodeManagementDetailedDiscoveryDataType, RoleType, UseCaseInformationDataType,
};

use crate::FeatureAddress;
use crate::function::Operations;
use crate::spine::DiscoveryLimits;
use crate::time::parse_duration;

/// A feature of a remote device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteFeature {
    /// Feature type.
    pub feature_type: Option<FeatureTypeType>,
    /// Functional role.
    pub role: Option<RoleType>,
    /// Specific usages.
    pub specific_usage: Vec<FeatureSpecificUsageType>,
    /// Supported functions and their operations.
    pub functions: BTreeMap<FunctionType, Operations>,
    /// `maxResponseDelay` if announced (SPINE TS 5.2.5.3).
    pub max_response_delay: Option<Duration>,
    /// Free text description.
    pub description: Option<String>,
    /// The function data last received from the device in replies and notifications,
    /// with restricted exchanges applied (SPINE TS 5.3.4).
    pub data: BTreeMap<FunctionType, DataChoiceGroup>,
}

impl RemoteFeature {
    /// The data of `function`, if received.
    #[must_use]
    pub fn data(&self, function: &FunctionType) -> Option<&DataChoiceGroup> {
        self.data.get(function)
    }
}

/// An entity of a remote device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteEntity {
    /// Entity type.
    pub entity_type: Option<EntityTypeType>,
    /// Free text description.
    pub description: Option<String>,
    /// Features by address.
    pub features: BTreeMap<u32, RemoteFeature>,
}

/// A remote device as discovered.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RemoteDevice {
    /// Device address.
    pub address: Option<String>,
    /// Device type.
    pub device_type: Option<DeviceTypeType>,
    /// Network feature set; `None` is `simple`.
    pub network_feature_set: Option<NetworkManagementFeatureSetType>,
    /// Entities by address.
    pub entities: BTreeMap<Vec<u32>, RemoteEntity>,
    /// Use cases reported via `nodeManagementUseCaseData`.
    pub use_cases: Vec<UseCaseInformationDataType>,
}

impl RemoteDevice {
    /// The feature at `address` (its device part is ignored).
    #[must_use]
    pub fn feature(&self, address: &FeatureAddress) -> Option<&RemoteFeature> {
        self.entities
            .get(&address.entity)?
            .features
            .get(&address.feature)
    }

    /// The feature at `address`, for changes.
    pub(crate) fn feature_mut(&mut self, address: &FeatureAddress) -> Option<&mut RemoteFeature> {
        self.entities
            .get_mut(&address.entity)?
            .features
            .get_mut(&address.feature)
    }

    /// All features with their full addresses.
    pub fn features(&self) -> impl Iterator<Item = (FeatureAddress, &RemoteFeature)> {
        self.entities.iter().flat_map(move |(entity, remote)| {
            remote.features.iter().map(move |(feature, remote)| {
                (
                    FeatureAddress {
                        device: self.address.clone(),
                        entity: entity.clone(),
                        feature: *feature,
                    },
                    remote,
                )
            })
        })
    }

    /// The features of a type and role, e.g. `Measurement` servers.
    pub fn find_features<'a>(
        &'a self,
        feature_type: &'a FeatureTypeType,
        role: RoleType,
    ) -> impl Iterator<Item = FeatureAddress> + 'a {
        self.features()
            .filter(move |(_, feature)| {
                feature.feature_type.as_ref() == Some(feature_type) && feature.role == Some(role)
            })
            .map(|(address, _)| address)
    }

    /// Replaces everything with a full detailed discovery (reply or full notify),
    /// keeping the data of features that still exist.
    pub(crate) fn replace(
        &mut self,
        data: &NodeManagementDetailedDiscoveryDataType,
        limits: DiscoveryLimits,
    ) {
        let mut previous = core::mem::take(&mut self.entities);
        self.apply(data, false, limits);
        for (entity, remote) in &mut self.entities {
            for (address, feature) in &mut remote.features {
                if let Some(old) = previous
                    .get_mut(entity)
                    .and_then(|old| old.features.get_mut(address))
                    .filter(|old| old.feature_type == feature.feature_type)
                {
                    feature.data = core::mem::take(&mut old.data);
                }
            }
        }
    }

    /// Applies a detailed discovery; with `changes`, entities and features carry
    /// `lastStateChange` (SPINE TS 7.1.5). New entities and features beyond `limits`
    /// are ignored.
    pub(crate) fn apply(
        &mut self,
        data: &NodeManagementDetailedDiscoveryDataType,
        changes: bool,
        limits: DiscoveryLimits,
    ) {
        if let Some(description) = data
            .device_information
            .as_ref()
            .and_then(|information| information.description.as_ref())
        {
            self.apply_device(description);
        }
        for description in data
            .entity_information
            .iter()
            .filter_map(|i| i.description.as_ref())
        {
            self.apply_entity(description, changes, limits);
        }
        for description in data
            .feature_information
            .iter()
            .filter_map(|i| i.description.as_ref())
        {
            self.apply_feature(description, changes, limits);
        }
    }

    fn apply_device(&mut self, description: &NetworkManagementDeviceDescriptionDataType) {
        if let Some(device) = description
            .device_address
            .as_ref()
            .and_then(|address| address.device.clone())
        {
            self.address = Some(device);
        }
        if description.device_type.is_some() {
            self.device_type.clone_from(&description.device_type);
        }
        if description.network_feature_set.is_some() {
            self.network_feature_set = description.network_feature_set;
        }
    }

    fn apply_entity(
        &mut self,
        description: &NetworkManagementEntityDescriptionDataType,
        changes: bool,
        limits: DiscoveryLimits,
    ) {
        let Some(address) = description
            .entity_address
            .as_ref()
            .map(|a| a.entity.clone())
        else {
            return;
        };
        if changes
            && description.last_state_change == Some(NetworkManagementStateChangeType::Removed)
        {
            self.entities
                .retain(|entity, _| !entity.starts_with(&address));
            return;
        }
        if !self.entities.contains_key(&address) && !below(limits.entities, self.entities.len()) {
            return;
        }
        let entity = self
            .entities
            .entry(address)
            .or_insert_with(|| RemoteEntity {
                entity_type: None,
                description: None,
                features: BTreeMap::new(),
            });
        if description.entity_type.is_some() {
            entity.entity_type.clone_from(&description.entity_type);
        }
        if description.description.is_some() {
            entity.description.clone_from(&description.description);
        }
    }

    fn apply_feature(
        &mut self,
        description: &NetworkManagementFeatureDescriptionDataType,
        changes: bool,
        limits: DiscoveryLimits,
    ) {
        let Some(address) = description
            .feature_address
            .as_ref()
            .and_then(|address| FeatureAddress::try_from(address).ok())
        else {
            return;
        };
        let features: usize = self
            .entities
            .values()
            .map(|entity| entity.features.len())
            .sum();
        let Some(entity) = self.entities.get_mut(&address.entity) else {
            return;
        };
        if changes
            && description.last_state_change == Some(NetworkManagementStateChangeType::Removed)
        {
            entity.features.remove(&address.feature);
            return;
        }
        if !entity.features.contains_key(&address.feature) && !below(limits.features, features) {
            return;
        }
        let functions = description
            .supported_function
            .iter()
            .filter_map(|property| {
                let function = property.function.clone()?;
                let operations = property
                    .possible_operations
                    .as_ref()
                    .map(Operations::from)
                    .unwrap_or_default();
                Some((function, operations))
            })
            .collect();
        // A changed description keeps the data received so far.
        let data = entity
            .features
            .remove(&address.feature)
            .filter(|old| old.feature_type == description.feature_type)
            .map(|old| old.data)
            .unwrap_or_default();
        entity.features.insert(
            address.feature,
            RemoteFeature {
                feature_type: description.feature_type.clone(),
                role: description.role,
                specific_usage: description.specific_usage.clone(),
                functions,
                max_response_delay: description
                    .max_response_delay
                    .as_deref()
                    .and_then(parse_duration),
                description: description.description.clone(),
                data,
            },
        );
    }
}

/// Whether `count` is below `limit`, if any.
fn below(limit: Option<NonZeroUsize>, count: usize) -> bool {
    limit.is_none_or(|limit| count < limit.get())
}
