//! What the use cases share: finding partners, setting up local features, numbers.

use alloc::collections::{BTreeMap, BTreeSet};
use core::fmt;
use std::time::Instant;

use eebus_spine::model::{
    DataChoiceGroup, FeatureAddressType, FeatureTypeType, FunctionType, RoleType, ScaledNumberType,
    UseCaseInformationDataType, UseCaseSupportType,
};
use eebus_spine::{
    Access, FeatureAddress, LocalDevice, LocalFeature, Operations, RemoteId, Spine, function_of,
};

/// A remote entity that takes part in a use case: a connected device and the entity
/// that announced the use case.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RemoteEntityId {
    /// The connected device.
    pub remote: RemoteId,
    /// The entity address on that device.
    pub entity: Vec<u32>,
}

impl RemoteEntityId {
    /// The first server feature of `feature_type` on this entity, with its full
    /// address.
    #[must_use]
    pub fn server(&self, spine: &Spine, feature_type: &FeatureTypeType) -> Option<FeatureAddress> {
        let device = spine.remote(self.remote)?;
        let entity = device.entities.get(&self.entity)?;
        entity
            .features
            .iter()
            .find(|(_, feature)| {
                feature.feature_type.as_ref() == Some(feature_type)
                    && feature.role == Some(RoleType::Server)
            })
            .map(|(address, _)| FeatureAddress {
                device: device.address.clone(),
                entity: self.entity.clone(),
                feature: *address,
            })
    }

    /// The data of `function` of the first server feature of `feature_type` on this
    /// entity, as last received.
    #[must_use]
    pub fn data<'a>(
        &self,
        spine: &'a Spine,
        feature_type: &FeatureTypeType,
        function: &FunctionType,
    ) -> Option<&'a DataChoiceGroup> {
        let address = self.server(spine, feature_type)?;
        spine.remote(self.remote)?.feature(&address)?.data(function)
    }

    /// Whether `address` is a feature of this entity.
    pub(crate) fn owns(&self, remote: RemoteId, address: &FeatureAddress) -> bool {
        self.remote == remote && address.entity == self.entity
    }
}

impl fmt::Display for RemoteEntityId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{:?}", self.remote, self.entity)
    }
}

/// A use case cannot be set up on the local device.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum SetupError {
    /// The local device has no entity at this address.
    #[error("the local device has no entity {0:?}")]
    NoEntity(Vec<u32>),
    /// A setting is outside the range the use case allows.
    #[error("invalid setting: {0}")]
    Invalid(&'static str),
}

/// `value` as a scaled number with up to four decimals, e.g. `230.5` as `2305`
/// with scale `-1`. Values that are not finite become 0.
#[must_use]
pub fn scaled_number(value: f64) -> ScaledNumberType {
    // Decimal formatting gives the exact digits without lossy float casts.
    let text = format!("{value:.4}");
    let text = text.trim_end_matches('0');
    let (integer, fraction) = text.split_once('.').unwrap_or((text, ""));
    let number = format!("{integer}{fraction}").parse::<i64>().ok();
    let scale = i16::try_from(fraction.len()).map_or(0, |decimals| -decimals);
    match number {
        Some(number) => ScaledNumberType {
            number: Some(number),
            scale: (scale != 0).then_some(scale),
        },
        None => ScaledNumberType {
            number: Some(0),
            scale: None,
        },
    }
}

/// The value of a scaled number (`number` × 10^`scale`).
#[must_use]
pub fn number_value(number: &ScaledNumberType) -> Option<f64> {
    let scale = number.scale.unwrap_or(0);
    format!("{}e{scale}", number.number?).parse().ok()
}

// --- Partners --------------------------------------------------------------------

/// The remote entities that announce a use case with a given actor (SPINE TS 7.5).
#[derive(Debug)]
pub(crate) struct Partners {
    actor: &'static str,
    use_case: &'static str,
    /// Partners and the scenarios they support.
    known: BTreeMap<RemoteEntityId, Vec<u32>>,
}

/// How the partners changed.
#[derive(Debug, Default)]
pub(crate) struct PartnerChanges {
    pub(crate) added: Vec<RemoteEntityId>,
    pub(crate) removed: Vec<RemoteEntityId>,
}

impl Partners {
    pub(crate) const fn new(actor: &'static str, use_case: &'static str) -> Self {
        Self {
            actor,
            use_case,
            known: BTreeMap::new(),
        }
    }

    pub(crate) fn contains(&self, partner: &RemoteEntityId) -> bool {
        self.known.contains_key(partner)
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = &RemoteEntityId> {
        self.known.keys()
    }

    /// The scenarios a partner supports.
    pub(crate) fn scenarios(&self, partner: &RemoteEntityId) -> Option<&[u32]> {
        self.known.get(partner).map(Vec::as_slice)
    }

    /// The partner that owns `address` of `remote`.
    pub(crate) fn owner(
        &self,
        remote: RemoteId,
        address: &FeatureAddress,
    ) -> Option<&RemoteEntityId> {
        self.known
            .keys()
            .find(|partner| partner.owns(remote, address))
    }

    /// Follows the engine: use cases and discovery of a device change, or it
    /// disconnects.
    pub(crate) fn update(&mut self, spine: &Spine, event: &eebus_spine::Event) -> PartnerChanges {
        #[expect(
            clippy::wildcard_enum_match_arm,
            reason = "only these events change the partners"
        )]
        match event {
            eebus_spine::Event::Discovered(remote) | eebus_spine::Event::UseCases(remote) => {
                self.rescan(spine, *remote)
            }
            eebus_spine::Event::Disconnected(remote) => {
                let removed: Vec<RemoteEntityId> = self
                    .known
                    .keys()
                    .filter(|partner| partner.remote == *remote)
                    .cloned()
                    .collect();
                for partner in &removed {
                    self.known.remove(partner);
                }
                PartnerChanges {
                    added: Vec::new(),
                    removed,
                }
            }
            _ => PartnerChanges::default(),
        }
    }

    fn rescan(&mut self, spine: &Spine, remote: RemoteId) -> PartnerChanges {
        let mut found = BTreeMap::new();
        if let Some(device) = spine.remote(remote) {
            for information in &device.use_cases {
                if information.actor.as_deref() != Some(self.actor) {
                    continue;
                }
                let Some(entity) = information.address.as_ref().map(|address| &address.entity)
                else {
                    continue;
                };
                // The entity must be known from the detailed discovery.
                if !device.entities.contains_key(entity) {
                    continue;
                }
                if let Some(support) = information.use_case_support.iter().find(|support| {
                    support.use_case_name.as_deref() == Some(self.use_case)
                        && support.use_case_available != Some(false)
                }) {
                    found.insert(
                        RemoteEntityId {
                            remote,
                            entity: entity.clone(),
                        },
                        support.scenario_support.clone(),
                    );
                }
            }
        }
        let mut changes = PartnerChanges::default();
        let before: BTreeSet<RemoteEntityId> = self
            .known
            .keys()
            .filter(|partner| partner.remote == remote)
            .cloned()
            .collect();
        for partner in before {
            if !found.contains_key(&partner) {
                self.known.remove(&partner);
                changes.removed.push(partner);
            }
        }
        for (partner, scenarios) in found {
            if self.known.insert(partner.clone(), scenarios).is_none() {
                changes.added.push(partner);
            }
        }
        changes
    }
}

/// Subscribes `client` to the server feature of `feature_type` on `partner` (and
/// binds it if `bind`), then reads `functions`. Requests that cannot be sent, e.g.
/// because the partner lacks the feature, are skipped.
pub(crate) fn connect_client(
    spine: &mut Spine,
    partner: &RemoteEntityId,
    client: &FeatureAddress,
    feature_type: &FeatureTypeType,
    binding: Binding,
    functions: &[FunctionType],
    now: Instant,
) {
    let Some(server) = partner.server(spine, feature_type) else {
        return;
    };
    let remote = partner.remote;
    // Always asked for: the partner may have dropped them while disconnected.
    drop(spine.subscribe(remote, client, &server, now));
    if binding == Binding::Bind {
        drop(spine.bind(remote, client, &server, now));
    }
    for function in functions {
        drop(spine.read(remote, client, &server, function, now));
    }
}

/// Whether a client also binds to the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Binding {
    /// Subscribe only.
    Subscribe,
    /// Subscribe and bind, for writes.
    Bind,
}

// --- Local setup -----------------------------------------------------------------

/// The feature of `feature_type` and `role` on a local entity, added if missing.
pub(crate) fn local_feature(
    device: &mut LocalDevice,
    entity: &[u32],
    feature_type: FeatureTypeType,
    role: RoleType,
) -> Result<FeatureAddress, SetupError> {
    let local = device
        .entity_mut(entity)
        .ok_or_else(|| SetupError::NoEntity(entity.to_vec()))?;
    let feature = local
        .find_feature(&feature_type, role)
        .unwrap_or_else(|| local.add_feature(LocalFeature::new(feature_type, role)));
    Ok(FeatureAddress::local(entity, feature))
}

/// Adds `function` to a local feature, or widens the operations of an existing one.
pub(crate) fn add_function(
    device: &mut LocalDevice,
    feature: &FeatureAddress,
    function: FunctionType,
    operations: Operations,
) {
    let Some(feature) = device.feature_mut(feature) else {
        return;
    };
    let entry = feature
        .functions
        .entry(function)
        .or_insert(eebus_spine::LocalFunction {
            operations,
            data: None,
        });
    entry.operations = Operations {
        read: wider(entry.operations.read, operations.read),
        write: wider(entry.operations.write, operations.write),
    };
}

const fn wider(a: Access, b: Access) -> Access {
    match (a, b) {
        (Access::Partial, _) | (_, Access::Partial) => Access::Partial,
        (Access::Full, _) | (_, Access::Full) => Access::Full,
        (Access::None, Access::None) => Access::None,
    }
}

/// The data of a local function.
pub(crate) fn local_data<'a>(
    device: &'a LocalDevice,
    feature: &FeatureAddress,
    function: &FunctionType,
) -> Option<&'a DataChoiceGroup> {
    device
        .feature(feature)?
        .functions
        .get(function)?
        .data
        .as_ref()
}

/// Sets the data of a local function during setup, before anyone subscribed.
pub(crate) fn set_local_data(
    device: &mut LocalDevice,
    feature: &FeatureAddress,
    data: DataChoiceGroup,
) {
    let function = function_of(&data);
    if let Some(local) = device
        .feature_mut(feature)
        .and_then(|feature| feature.functions.get_mut(&function))
    {
        local.data = Some(data);
    }
}

/// The lowest id above all `ids`, for new list entries.
pub(crate) fn next_id(ids: impl Iterator<Item = u32>) -> u32 {
    ids.max().map_or(0, |max| max.saturating_add(1))
}

/// Announces that `entity` supports a use case as `actor` (SPINE TS 7.5).
pub(crate) fn declare_use_case(
    device: &mut LocalDevice,
    entity: &[u32],
    actor: &str,
    use_case: &str,
    scenarios: Vec<u32>,
) {
    let address = FeatureAddressType {
        device: Some(device.address().to_owned()),
        entity: entity.to_vec(),
        feature: None,
    };
    let support = UseCaseSupportType {
        use_case_name: Some(use_case.to_owned()),
        use_case_version: Some("1.0.0".to_owned()),
        use_case_available: Some(true),
        scenario_support: scenarios,
        use_case_document_sub_revision: Some("release".to_owned()),
    };
    match device.use_cases.iter_mut().find(|information| {
        information.actor.as_deref() == Some(actor)
            && information.address.as_ref().map(|a| &a.entity) == Some(&address.entity)
    }) {
        Some(information) => {
            information
                .use_case_support
                .retain(|existing| existing.use_case_name.as_deref() != Some(use_case));
            information.use_case_support.push(support);
        }
        None => device.use_cases.push(UseCaseInformationDataType {
            address: Some(address),
            actor: Some(actor.to_owned()),
            use_case_support: vec![support],
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scaled_numbers_round_trip() {
        let cases = [
            (4_200.0, 4_200, None),
            (230.5, 2_305, Some(-1)),
            (-0.25, -25, Some(-2)),
            (0.0, 0, None),
            (49.987_65, 499_877, Some(-4)),
        ];
        for (value, number, scale) in cases {
            let scaled = scaled_number(value);
            assert_eq!(
                scaled,
                ScaledNumberType {
                    number: Some(number),
                    scale
                },
                "{value}"
            );
        }
        let value = |number, scale| {
            number_value(&ScaledNumberType {
                number: Some(number),
                scale,
            })
        };
        assert_eq!(value(2_305, Some(-1)), Some(230.5));
        assert_eq!(value(42, Some(2)), Some(4_200.0));
        assert_eq!(value(7, None), Some(7.0));
        assert_eq!(number_value(&ScaledNumberType::default()), None);
        assert_eq!(scaled_number(f64::NAN).number, Some(0));
    }
}
