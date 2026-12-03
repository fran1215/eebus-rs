//! The local device: entities, features and their functions (SPINE TS 3, 7.1).

use alloc::collections::BTreeMap;

use eebus_spine_model::{
    DataChoiceGroup, DeviceAddressType, DeviceTypeType, EntityAddressType, EntityTypeType,
    FeatureAddressType, FeatureSpecificUsageType, FeatureTypeType, FunctionPropertyType,
    FunctionType, NetworkManagementDeviceDescriptionDataType,
    NetworkManagementEntityDescriptionDataType, NetworkManagementFeatureDescriptionDataType,
    NetworkManagementFeatureSetType, NodeManagementDetailedDiscoveryDataType,
    NodeManagementDetailedDiscoveryDeviceInformationType,
    NodeManagementDetailedDiscoveryEntityInformationType,
    NodeManagementDetailedDiscoveryFeatureInformationType,
    NodeManagementSpecificationVersionListType, RoleType, UseCaseInformationDataType,
};

use crate::address::{NODE_MANAGEMENT_ENTITY, NODE_MANAGEMENT_FEATURE};
use crate::function::Operations;
use crate::{FeatureAddress, SPECIFICATION_VERSION};

/// A function of a local feature: what it permits, and its data if this node owns it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalFunction {
    /// Operations other nodes may perform.
    pub operations: Operations,
    /// The current data; `None` until the application sets it.
    pub data: Option<DataChoiceGroup>,
}

/// Bindings a server feature accepts (SPINE TS 7.3.1).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct BindingPolicy {
    /// Writes are only accepted from bound clients (result `errorNumber` 9
    /// otherwise), as some feature types and use cases require.
    pub required_for_write: bool,
    /// Maximum number of bindings on the feature; `None` is unlimited.
    pub max_bindings: Option<usize>,
}

/// A feature of the local device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalFeature {
    /// Feature type, e.g. `Measurement`.
    pub feature_type: FeatureTypeType,
    /// Functional role (SPINE TS 3.1): `server` owns the data, `client` uses servers.
    pub role: RoleType,
    /// Specific usages, e.g. `Temperature` for a `Measurement`.
    pub specific_usage: Vec<FeatureSpecificUsageType>,
    /// Free text description.
    pub description: Option<String>,
    /// Functions by type.
    pub functions: BTreeMap<FunctionType, LocalFunction>,
    /// Binding rules of a server feature.
    pub binding: BindingPolicy,
}

impl LocalFeature {
    /// A feature without functions.
    #[must_use]
    pub fn new(feature_type: FeatureTypeType, role: RoleType) -> Self {
        Self {
            feature_type,
            role,
            specific_usage: Vec::new(),
            description: None,
            functions: BTreeMap::new(),
            binding: BindingPolicy::default(),
        }
    }

    /// Adds a function with the given operations and no data yet.
    #[must_use]
    pub fn with_function(mut self, function: FunctionType, operations: Operations) -> Self {
        self.functions.insert(
            function,
            LocalFunction {
                operations,
                data: None,
            },
        );
        self
    }

    /// Whether the feature owns data: role `server` or `special` (SPINE TS 3.1).
    #[must_use]
    pub fn is_server(&self) -> bool {
        matches!(self.role, RoleType::Server | RoleType::Special)
    }

    /// Detailed discovery information of the feature at `address`.
    #[must_use]
    pub fn information(
        &self,
        address: &FeatureAddress,
    ) -> NodeManagementDetailedDiscoveryFeatureInformationType {
        let supported_function = self
            .functions
            .iter()
            .map(|(function, local)| FunctionPropertyType {
                function: Some(function.clone()),
                possible_operations: Some(local.operations.into()),
            })
            .collect();
        NodeManagementDetailedDiscoveryFeatureInformationType {
            description: Some(NetworkManagementFeatureDescriptionDataType {
                feature_address: Some(address.into()),
                feature_type: Some(self.feature_type.clone()),
                specific_usage: self.specific_usage.clone(),
                role: Some(self.role),
                supported_function,
                description: self.description.clone(),
                ..NetworkManagementFeatureDescriptionDataType::default()
            }),
        }
    }
}

/// An entity of the local device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalEntity {
    /// Entity type, e.g. `CEM` or `EVSE`.
    pub entity_type: EntityTypeType,
    /// Free text description.
    pub description: Option<String>,
    /// Features by address.
    pub features: BTreeMap<u32, LocalFeature>,
}

impl LocalEntity {
    /// An entity without features.
    #[must_use]
    pub fn new(entity_type: EntityTypeType) -> Self {
        Self {
            entity_type,
            description: None,
            features: BTreeMap::new(),
        }
    }

    /// Adds a feature at `address`.
    #[must_use]
    pub fn with_feature(mut self, address: u32, feature: LocalFeature) -> Self {
        self.features.insert(address, feature);
        self
    }

    /// The address of the first feature of `feature_type` with `role`.
    #[must_use]
    pub fn find_feature(&self, feature_type: &FeatureTypeType, role: RoleType) -> Option<u32> {
        self.features
            .iter()
            .find(|(_, feature)| feature.feature_type == *feature_type && feature.role == role)
            .map(|(address, _)| *address)
    }

    /// Adds `feature` at the lowest free address from 1, which it returns.
    pub fn add_feature(&mut self, feature: LocalFeature) -> u32 {
        let address = (1..=u32::MAX)
            .find(|address| !self.features.contains_key(address))
            .unwrap_or(0);
        self.features.insert(address, feature);
        address
    }

    /// Detailed discovery information of the entity at `address` of `device`.
    #[must_use]
    pub fn information(
        &self,
        device: &str,
        address: &[u32],
    ) -> NodeManagementDetailedDiscoveryEntityInformationType {
        NodeManagementDetailedDiscoveryEntityInformationType {
            description: Some(NetworkManagementEntityDescriptionDataType {
                entity_address: Some(EntityAddressType {
                    device: Some(device.to_owned()),
                    entity: address.to_vec(),
                }),
                entity_type: Some(self.entity_type.clone()),
                description: self.description.clone(),
                ..NetworkManagementEntityDescriptionDataType::default()
            }),
        }
    }
}

/// Error changing the local device.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum DeviceError {
    /// An entity with this address exists already.
    #[error("entity {0:?} exists already")]
    EntityExists(Vec<u32>),
    /// The parent of a nested entity does not exist.
    #[error("entity {0:?} has no parent entity")]
    NoParent(Vec<u32>),
    /// Entity 0 is reserved for the device information and `NodeManagement`.
    #[error("entity 0 is reserved for the device information")]
    Reserved,
    /// The entity does not exist.
    #[error("entity {0:?} does not exist")]
    NoEntity(Vec<u32>),
}

/// The local SPINE device.
///
/// It always contains the entity 0 of type `DeviceInformation` with the primary
/// `NodeManagement` feature 0 (SPINE TS 3.1), which the [`Spine`](crate::Spine) engine
/// operates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalDevice {
    address: String,
    /// Device type, e.g. `EnergyManagementSystem`.
    pub device_type: Option<DeviceTypeType>,
    /// Network feature set (SPINE TS 7.1.1.5.3); `None` is `simple`.
    pub network_feature_set: Option<NetworkManagementFeatureSetType>,
    /// Free text description.
    pub description: Option<String>,
    /// Use cases this device supports, reported via `nodeManagementUseCaseData`
    /// (SPINE TS 7.5).
    pub use_cases: Vec<UseCaseInformationDataType>,
    entities: BTreeMap<Vec<u32>, LocalEntity>,
}

impl LocalDevice {
    /// A device with the given address (SPINE TS 7.1.1.2, e.g. `d:_i:46925_ABC-123`)
    /// and only its `NodeManagement` entity.
    pub fn new(address: impl Into<String>, device_type: Option<DeviceTypeType>) -> Self {
        let node_management = LocalFeature::new(FeatureTypeType::NodeManagement, RoleType::Special)
            .with_function(
                FunctionType::NodeManagementDetailedDiscoveryData,
                Operations::READ,
            )
            .with_function(FunctionType::NodeManagementUseCaseData, Operations::READ)
            .with_function(
                FunctionType::NodeManagementSubscriptionData,
                Operations::READ,
            )
            .with_function(
                FunctionType::NodeManagementSubscriptionRequestCall,
                Operations::NONE,
            )
            .with_function(
                FunctionType::NodeManagementSubscriptionDeleteCall,
                Operations::NONE,
            )
            .with_function(FunctionType::NodeManagementBindingData, Operations::READ)
            .with_function(
                FunctionType::NodeManagementBindingRequestCall,
                Operations::NONE,
            )
            .with_function(
                FunctionType::NodeManagementBindingDeleteCall,
                Operations::NONE,
            )
            .with_function(
                FunctionType::NodeManagementDestinationListData,
                Operations::READ,
            );
        let device_information = LocalEntity::new(EntityTypeType::DeviceInformation)
            .with_feature(NODE_MANAGEMENT_FEATURE, node_management);
        let mut entities = BTreeMap::new();
        entities.insert(vec![NODE_MANAGEMENT_ENTITY], device_information);
        Self {
            address: address.into(),
            device_type,
            network_feature_set: None,
            description: None,
            use_cases: Vec::new(),
            entities,
        }
    }

    /// The device address.
    #[must_use]
    pub fn address(&self) -> &str {
        &self.address
    }

    /// Adds an entity. Nested entities need their parent first.
    ///
    /// # Errors
    ///
    /// [`DeviceError::Reserved`] for entity 0, [`DeviceError::EntityExists`] and
    /// [`DeviceError::NoParent`] as named.
    pub fn add_entity(
        &mut self,
        address: Vec<u32>,
        entity: LocalEntity,
    ) -> Result<(), DeviceError> {
        if address.first() == Some(&NODE_MANAGEMENT_ENTITY) || address.is_empty() {
            return Err(DeviceError::Reserved);
        }
        if self.entities.contains_key(&address) {
            return Err(DeviceError::EntityExists(address));
        }
        if let Some((_, parent)) = address.split_last() {
            if !parent.is_empty() && !self.entities.contains_key(parent) {
                return Err(DeviceError::NoParent(address));
            }
        }
        self.entities.insert(address, entity);
        Ok(())
    }

    /// Removes an entity and its child entities, returning them.
    ///
    /// # Errors
    ///
    /// [`DeviceError::Reserved`] for entity 0, [`DeviceError::NoEntity`] if it does not
    /// exist.
    pub fn remove_entity(
        &mut self,
        address: &[u32],
    ) -> Result<Vec<(Vec<u32>, LocalEntity)>, DeviceError> {
        if address.first() == Some(&NODE_MANAGEMENT_ENTITY) {
            return Err(DeviceError::Reserved);
        }
        if !self.entities.contains_key(address) {
            return Err(DeviceError::NoEntity(address.to_vec()));
        }
        let removed: Vec<Vec<u32>> = self
            .entities
            .keys()
            .filter(|key| key.starts_with(address))
            .cloned()
            .collect();
        Ok(removed
            .into_iter()
            .filter_map(|key| self.entities.remove(&key).map(|entity| (key, entity)))
            .collect())
    }

    /// The entity at `address`.
    #[must_use]
    pub fn entity(&self, address: &[u32]) -> Option<&LocalEntity> {
        self.entities.get(address)
    }

    /// The entity at `address`, for changes.
    pub fn entity_mut(&mut self, address: &[u32]) -> Option<&mut LocalEntity> {
        self.entities.get_mut(address)
    }

    /// All entities by address, in address order.
    pub fn entities(&self) -> impl Iterator<Item = (&[u32], &LocalEntity)> {
        self.entities
            .iter()
            .map(|(address, entity)| (address.as_slice(), entity))
    }

    /// The feature at `address` (its device part is ignored).
    #[must_use]
    pub fn feature(&self, address: &FeatureAddress) -> Option<&LocalFeature> {
        self.entities
            .get(&address.entity)?
            .features
            .get(&address.feature)
    }

    /// The feature at `address`, for changes.
    pub fn feature_mut(&mut self, address: &FeatureAddress) -> Option<&mut LocalFeature> {
        self.entities
            .get_mut(&address.entity)?
            .features
            .get_mut(&address.feature)
    }

    /// The full address of a feature of this device.
    #[must_use]
    pub fn feature_address(&self, entity: &[u32], feature: u32) -> FeatureAddress {
        FeatureAddress::new(self.address.clone(), entity, feature)
    }

    /// Description of this device, as used in detailed discovery and destination
    /// lists.
    #[must_use]
    pub fn description_data(&self) -> NetworkManagementDeviceDescriptionDataType {
        NetworkManagementDeviceDescriptionDataType {
            device_address: Some(DeviceAddressType {
                device: Some(self.address.clone()),
            }),
            device_type: self.device_type.clone(),
            network_feature_set: self.network_feature_set,
            description: self.description.clone(),
            ..NetworkManagementDeviceDescriptionDataType::default()
        }
    }

    /// The full detailed discovery data of this device (SPINE TS 7.1.2).
    #[must_use]
    pub fn detailed_discovery(&self) -> NodeManagementDetailedDiscoveryDataType {
        let mut entity_information = Vec::new();
        let mut feature_information = Vec::new();
        for (address, entity) in &self.entities {
            entity_information.push(entity.information(&self.address, address));
            for (feature_address, feature) in &entity.features {
                let address = self.feature_address(address, *feature_address);
                feature_information.push(feature.information(&address));
            }
        }
        NodeManagementDetailedDiscoveryDataType {
            specification_version_list: Some(NodeManagementSpecificationVersionListType {
                specification_version: vec![SPECIFICATION_VERSION.to_owned()],
            }),
            device_information: Some(NodeManagementDetailedDiscoveryDeviceInformationType {
                description: Some(self.description_data()),
            }),
            entity_information,
            feature_information,
        }
    }

    /// Whether `address` names a feature of this device.
    #[must_use]
    pub fn owns(&self, address: &FeatureAddressType) -> bool {
        address
            .device
            .as_deref()
            .is_none_or(|device| device.is_empty() || device == self.address)
    }
}
