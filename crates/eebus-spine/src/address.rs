//! SPINE addresses (SPINE TS 3.2, 5.2.2).

use core::fmt;

use eebus_spine_model::FeatureAddressType;

/// Entity of the primary `NodeManagement` instance (SPINE TS 3.1).
pub const NODE_MANAGEMENT_ENTITY: u32 = 0;
/// Feature of the primary `NodeManagement` instance (SPINE TS 3.1).
pub const NODE_MANAGEMENT_FEATURE: u32 = 0;

/// The full address of a feature: device, entity path and feature (SPINE TS 3.2).
///
/// `device` may be absent in simple communication mode, where it stands for the
/// device of the sender or the recipient (SPINE TS 5.2.2.1).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FeatureAddress {
    /// Device address, e.g. `d:_i:46925_ABCabc-123`.
    pub device: Option<String>,
    /// Entity path from the device's top level.
    pub entity: Vec<u32>,
    /// Feature on that entity.
    pub feature: u32,
}

impl FeatureAddress {
    /// The address of `feature` on `entity` of `device`.
    pub fn new(device: impl Into<String>, entity: impl Into<Vec<u32>>, feature: u32) -> Self {
        Self {
            device: Some(device.into()),
            entity: entity.into(),
            feature,
        }
    }

    /// The address of a feature of the own device, without the device part.
    pub fn local(entity: impl Into<Vec<u32>>, feature: u32) -> Self {
        Self {
            device: None,
            entity: entity.into(),
            feature,
        }
    }

    /// The primary `NodeManagement` instance (entity 0, feature 0) of `device`.
    #[must_use]
    pub fn node_management(device: Option<String>) -> Self {
        Self {
            device,
            entity: vec![NODE_MANAGEMENT_ENTITY],
            feature: NODE_MANAGEMENT_FEATURE,
        }
    }

    /// Whether this is the primary `NodeManagement` instance.
    #[must_use]
    pub fn is_node_management(&self) -> bool {
        self.entity == [NODE_MANAGEMENT_ENTITY] && self.feature == NODE_MANAGEMENT_FEATURE
    }

    /// The same feature with the device part set.
    #[must_use]
    pub fn with_device(self, device: impl Into<String>) -> Self {
        Self {
            device: Some(device.into()),
            ..self
        }
    }

    /// The same feature with the device part filled in if it is absent.
    #[must_use]
    pub fn or_device(self, device: Option<&str>) -> Self {
        match (&self.device, device) {
            (None, Some(device)) => self.with_device(device),
            _ => self,
        }
    }
}

impl fmt::Display for FeatureAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(device) = &self.device {
            write!(f, "{device}/")?;
        }
        let mut first = true;
        for entity in &self.entity {
            if !first {
                f.write_str(".")?;
            }
            write!(f, "{entity}")?;
            first = false;
        }
        write!(f, ":{}", self.feature)
    }
}

impl From<&FeatureAddress> for FeatureAddressType {
    fn from(address: &FeatureAddress) -> Self {
        Self {
            device: address.device.clone(),
            entity: address.entity.clone(),
            feature: Some(address.feature),
        }
    }
}

impl From<FeatureAddress> for FeatureAddressType {
    fn from(address: FeatureAddress) -> Self {
        Self {
            device: address.device,
            entity: address.entity,
            feature: Some(address.feature),
        }
    }
}

/// A feature address without a feature part.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("feature address without a feature")]
pub struct IncompleteAddress;

impl TryFrom<&FeatureAddressType> for FeatureAddress {
    type Error = IncompleteAddress;

    fn try_from(address: &FeatureAddressType) -> Result<Self, IncompleteAddress> {
        Ok(Self {
            device: address.device.clone().filter(|device| !device.is_empty()),
            entity: address.entity.clone(),
            feature: address.feature.ok_or(IncompleteAddress)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_and_formats() {
        let address = FeatureAddress::new("d:_i:1_A", [1, 4], 7);
        assert_eq!(address.to_string(), "d:_i:1_A/1.4:7");
        let wire = FeatureAddressType::from(&address);
        assert_eq!(FeatureAddress::try_from(&wire), Ok(address));
        assert_eq!(
            FeatureAddress::try_from(&FeatureAddressType::default()),
            Err(IncompleteAddress)
        );
        assert!(FeatureAddress::node_management(None).is_node_management());
    }
}
