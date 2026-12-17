//! The primary `NodeManagement` instance: discovery, use cases, subscriptions,
//! bindings and the destination list (SPINE TS 7).

use alloc::collections::BTreeSet;
use core::num::NonZeroUsize;
use std::time::Instant;

use eebus_spine_model::{
    BindingManagementDeleteCallType, BindingManagementEntryDataType,
    BindingManagementRequestCallType, CmdClassifierType, CmdControlType, CmdType, DataChoiceGroup,
    ElementTagType, FeatureAddressType, FeatureTypeType, FilterType, FunctionType,
    NetworkManagementStateChangeType, NodeManagementBindingDataType,
    NodeManagementBindingDeleteCallType, NodeManagementBindingRequestCallType,
    NodeManagementDestinationDataType, NodeManagementDestinationListDataType,
    NodeManagementDetailedDiscoveryDataType, NodeManagementDetailedDiscoveryDeviceInformationType,
    NodeManagementSubscriptionDataType, NodeManagementSubscriptionDeleteCallType,
    NodeManagementSubscriptionRequestCallType, NodeManagementUseCaseDataType,
    SubscriptionManagementDeleteCallType, SubscriptionManagementEntryDataType,
    SubscriptionManagementRequestCallType,
};

use super::{Event, Pending, Relation, RemoteId, Request, RequestError, Spine};
use crate::{ErrorNumber, FeatureAddress, LocalEntity};

/// Whether a relation is a subscription or a binding.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Subscription,
    Binding,
}

impl Spine {
    // --- Client side --------------------------------------------------------------

    /// Subscribes the local client feature `local` to a remote server feature
    /// (SPINE TS 7.4.2). On success ([`Event::Result`] without error), the server
    /// notifies changes ([`Event::Notify`]).
    ///
    /// # Errors
    ///
    /// [`RequestError::UnknownRemote`], [`RequestError::UnknownFeature`].
    pub fn subscribe(
        &mut self,
        remote: RemoteId,
        local: &FeatureAddress,
        server: &FeatureAddress,
        now: Instant,
    ) -> Result<u64, RequestError> {
        let (relation, client, server_address, feature_type) =
            self.outgoing_relation(remote, local, server)?;
        let data = DataChoiceGroup::NodeManagementSubscriptionRequestCall(
            NodeManagementSubscriptionRequestCallType {
                subscription_request: Some(SubscriptionManagementRequestCallType {
                    client_address: Some(client),
                    server_address: Some(server_address),
                    server_feature_type: feature_type,
                }),
            },
        );
        self.node_management_call(remote, data, Pending::Subscribe(relation), now)
    }

    /// Ends a subscription of a local client feature (SPINE TS 7.4.4).
    ///
    /// # Errors
    ///
    /// [`RequestError::UnknownRemote`], [`RequestError::UnknownFeature`].
    pub fn unsubscribe(
        &mut self,
        remote: RemoteId,
        local: &FeatureAddress,
        server: &FeatureAddress,
        now: Instant,
    ) -> Result<u64, RequestError> {
        let (relation, client, server_address, _) =
            self.outgoing_relation(remote, local, server)?;
        let data = DataChoiceGroup::NodeManagementSubscriptionDeleteCall(
            NodeManagementSubscriptionDeleteCallType {
                subscription_delete: Some(SubscriptionManagementDeleteCallType {
                    subscription_id: None,
                    client_address: Some(client),
                    server_address: Some(server_address),
                }),
            },
        );
        self.node_management_call(remote, data, Pending::Unsubscribe(relation), now)
    }

    /// Binds the local client feature `local` to a remote server feature
    /// (SPINE TS 7.3.2), e.g. to be allowed to write to it.
    ///
    /// # Errors
    ///
    /// [`RequestError::UnknownRemote`], [`RequestError::UnknownFeature`].
    pub fn bind(
        &mut self,
        remote: RemoteId,
        local: &FeatureAddress,
        server: &FeatureAddress,
        now: Instant,
    ) -> Result<u64, RequestError> {
        let (relation, client, server_address, feature_type) =
            self.outgoing_relation(remote, local, server)?;
        let data = DataChoiceGroup::NodeManagementBindingRequestCall(
            NodeManagementBindingRequestCallType {
                binding_request: Some(BindingManagementRequestCallType {
                    client_address: Some(client),
                    server_address: Some(server_address),
                    server_feature_type: feature_type,
                }),
            },
        );
        self.node_management_call(remote, data, Pending::Bind(relation), now)
    }

    /// Releases a binding of a local client feature (SPINE TS 7.3.4).
    ///
    /// # Errors
    ///
    /// [`RequestError::UnknownRemote`], [`RequestError::UnknownFeature`].
    pub fn unbind(
        &mut self,
        remote: RemoteId,
        local: &FeatureAddress,
        server: &FeatureAddress,
        now: Instant,
    ) -> Result<u64, RequestError> {
        let (relation, client, server_address, _) =
            self.outgoing_relation(remote, local, server)?;
        let data =
            DataChoiceGroup::NodeManagementBindingDeleteCall(NodeManagementBindingDeleteCallType {
                binding_delete: Some(BindingManagementDeleteCallType {
                    binding_id: None,
                    client_address: Some(client),
                    server_address: Some(server_address),
                }),
            });
        self.node_management_call(remote, data, Pending::Unbind(relation), now)
    }

    /// The relation between a local client and a remote server, and their wire
    /// addresses.
    fn outgoing_relation(
        &self,
        remote: RemoteId,
        local: &FeatureAddress,
        server: &FeatureAddress,
    ) -> Result<
        (
            Relation,
            FeatureAddressType,
            FeatureAddressType,
            Option<FeatureTypeType>,
        ),
        RequestError,
    > {
        let state = self
            .remotes
            .get(&remote)
            .ok_or(RequestError::UnknownRemote(remote))?;
        if self.device.feature(local).is_none() {
            return Err(RequestError::UnknownFeature(local.clone()));
        }
        let client = FeatureAddress {
            device: None,
            ..local.clone()
        };
        let server = server.clone().or_device(state.device.address.as_deref());
        let feature_type = state
            .device
            .feature(&server)
            .and_then(|feature| feature.feature_type.clone());
        Ok((
            Relation {
                client: client.clone(),
                server: server.clone(),
            },
            client.with_device(self.device.address()).into(),
            server.into(),
            feature_type,
        ))
    }

    fn node_management_call(
        &mut self,
        remote: RemoteId,
        data: DataChoiceGroup,
        pending: Pending,
        now: Instant,
    ) -> Result<u64, RequestError> {
        let local = FeatureAddress::node_management(None);
        let server = self.remote_node_management(remote);
        self.request(
            remote,
            &local,
            &server,
            CmdClassifierType::Call,
            super::cmd(data),
            pending,
            now,
        )
    }

    // --- Server side --------------------------------------------------------------

    pub(super) fn use_case_data(&self) -> NodeManagementUseCaseDataType {
        NodeManagementUseCaseDataType {
            use_case_information: self.device.use_cases.clone(),
        }
    }

    pub(super) fn node_management_read_received(
        &mut self,
        request: &Request,
        function: &FunctionType,
    ) {
        let own = self.device.address().to_owned();
        let entry_addresses = |relation: &Relation| {
            (
                Some(FeatureAddressType::from(&relation.client)),
                Some(FeatureAddressType::from(
                    relation.server.clone().with_device(&own),
                )),
            )
        };
        #[expect(
            clippy::wildcard_enum_match_arm,
            reason = "no other function is read on NodeManagement"
        )]
        let data = match function {
            FunctionType::NodeManagementDetailedDiscoveryData => {
                DataChoiceGroup::NodeManagementDetailedDiscoveryData(
                    self.device.detailed_discovery(),
                )
            }
            FunctionType::NodeManagementUseCaseData => {
                DataChoiceGroup::NodeManagementUseCaseData(self.use_case_data())
            }
            FunctionType::NodeManagementSubscriptionData => {
                let subscription_entry = relations_of(&self.subscriptions, request)
                    .map(|relation| {
                        let (client_address, server_address) = entry_addresses(relation);
                        SubscriptionManagementEntryDataType {
                            client_address,
                            server_address,
                            ..SubscriptionManagementEntryDataType::default()
                        }
                    })
                    .collect();
                DataChoiceGroup::NodeManagementSubscriptionData(
                    NodeManagementSubscriptionDataType { subscription_entry },
                )
            }
            FunctionType::NodeManagementBindingData => {
                let binding_entry = relations_of(&self.bindings, request)
                    .map(|relation| {
                        let (client_address, server_address) = entry_addresses(relation);
                        BindingManagementEntryDataType {
                            client_address,
                            server_address,
                            ..BindingManagementEntryDataType::default()
                        }
                    })
                    .collect();
                DataChoiceGroup::NodeManagementBindingData(NodeManagementBindingDataType {
                    binding_entry,
                })
            }
            FunctionType::NodeManagementDestinationListData => {
                // SPINE TS 7.2: this device is the only destination it can reach.
                DataChoiceGroup::NodeManagementDestinationListData(
                    NodeManagementDestinationListDataType {
                        node_management_destination_data: vec![NodeManagementDestinationDataType {
                            device_description: Some(self.device.description_data()),
                        }],
                    },
                )
            }
            _ => return self.reject(request, ErrorNumber::CommandNotSupported, None),
        };
        self.reply(request, data);
    }

    pub(super) fn node_management_call_received(
        &mut self,
        request: &Request,
        data: DataChoiceGroup,
    ) {
        #[expect(
            clippy::wildcard_enum_match_arm,
            reason = "no other function is called on NodeManagement"
        )]
        match data {
            DataChoiceGroup::NodeManagementSubscriptionRequestCall(call) => {
                let call = call.subscription_request.unwrap_or_default();
                self.relation_requested(
                    request,
                    Kind::Subscription,
                    call.client_address.as_ref(),
                    call.server_address.as_ref(),
                    call.server_feature_type.as_ref(),
                );
            }
            DataChoiceGroup::NodeManagementSubscriptionDeleteCall(call) => {
                let call = call.subscription_delete.unwrap_or_default();
                self.relation_deleted(
                    request,
                    Kind::Subscription,
                    call.client_address.as_ref(),
                    call.server_address.as_ref(),
                );
            }
            DataChoiceGroup::NodeManagementBindingRequestCall(call) => {
                let call = call.binding_request.unwrap_or_default();
                self.relation_requested(
                    request,
                    Kind::Binding,
                    call.client_address.as_ref(),
                    call.server_address.as_ref(),
                    call.server_feature_type.as_ref(),
                );
            }
            DataChoiceGroup::NodeManagementBindingDeleteCall(call) => {
                let call = call.binding_delete.unwrap_or_default();
                self.relation_deleted(
                    request,
                    Kind::Binding,
                    call.client_address.as_ref(),
                    call.server_address.as_ref(),
                );
            }
            _ => self.acknowledge(request, ErrorNumber::CommandNotSupported, None),
        }
    }

    /// A remote client asks to subscribe or bind to a local server feature
    /// (SPINE TS 7.3.2, 7.4.2).
    fn relation_requested(
        &mut self,
        request: &Request,
        kind: Kind,
        client: Option<&FeatureAddressType>,
        server: Option<&FeatureAddressType>,
        feature_type: Option<&FeatureTypeType>,
    ) {
        let Some(relation) = self.requested_relation(request, client, server, feature_type) else {
            return self.acknowledge(request, ErrorNumber::CommandRejected, None);
        };
        if kind == Kind::Binding {
            let max = self
                .device
                .feature(&relation.server)
                .and_then(|feature| feature.binding.max_bindings);
            let existing = self
                .bindings
                .iter()
                .filter(|binding| binding.server == relation.server && **binding != relation)
                .count();
            if max.is_some_and(|max| existing >= max) {
                return self.acknowledge(request, ErrorNumber::CommandRejected, None);
            }
        }
        let held = match kind {
            Kind::Subscription => self.subscriptions.contains(&relation),
            Kind::Binding => self.bindings.contains(&relation),
        };
        if !held && !self.room_for_relation(&relation) {
            return self.acknowledge(request, ErrorNumber::CommandRejected, None);
        }
        let relations = match kind {
            Kind::Subscription => &mut self.subscriptions,
            Kind::Binding => &mut self.bindings,
        };
        let added = relations.insert(relation.clone());
        self.acknowledge(request, ErrorNumber::NoError, None);
        if added {
            let event = match kind {
                Kind::Subscription => Event::Subscribed(request.remote, relation),
                Kind::Binding => Event::Bound(request.remote, relation),
            };
            self.emit(event);
        }
    }

    /// Whether remote clients may hold another relation like `relation`
    /// ([`SpineConfig::max_relations_per_device`], [`SpineConfig::max_relations`]).
    fn room_for_relation(&self, relation: &Relation) -> bool {
        let held = || self.subscriptions.iter().chain(&self.bindings);
        let below = |limit: Option<NonZeroUsize>, count: usize| {
            limit.is_none_or(|limit| count < limit.get())
        };
        let of_device = held()
            .filter(|held| held.client.device == relation.client.device)
            .count();
        below(self.config.max_relations_per_device, of_device)
            && below(self.config.max_relations, held().count())
    }

    /// The relation a request asks for, if it is valid: the client is on the
    /// requesting device, the server is a local server feature of the stated type.
    fn requested_relation(
        &self,
        request: &Request,
        client: Option<&FeatureAddressType>,
        server: Option<&FeatureAddressType>,
        feature_type: Option<&FeatureTypeType>,
    ) -> Option<Relation> {
        let client = FeatureAddress::try_from(client?)
            .ok()?
            .or_device(request.source.device.as_deref());
        if request.source.device.is_some() && client.device != request.source.device {
            return None;
        }
        let server_address = server?;
        if !self.device.owns(server_address) {
            return None;
        }
        let server = FeatureAddress {
            device: None,
            ..FeatureAddress::try_from(server_address).ok()?
        };
        let feature = self.device.feature(&server)?;
        let type_matches = feature_type.is_none_or(|wanted| *wanted == feature.feature_type);
        (feature.is_server() && type_matches).then_some(Relation { client, server })
    }

    /// A remote client ends subscriptions or bindings (SPINE TS 7.3.4, 7.4.4). Missing
    /// address parts match everything (e.g. all relations between two devices).
    fn relation_deleted(
        &mut self,
        request: &Request,
        kind: Kind,
        client: Option<&FeatureAddressType>,
        server: Option<&FeatureAddressType>,
    ) {
        let matching = |relation: &Relation| {
            relation.client.device == request.source.device
                && matches(client, &relation.client)
                && matches(server, &relation.server)
        };
        let relations = match kind {
            Kind::Subscription => &mut self.subscriptions,
            Kind::Binding => &mut self.bindings,
        };
        let removed: Vec<Relation> = relations.iter().filter(|r| matching(r)).cloned().collect();
        for relation in &removed {
            relations.remove(relation);
        }
        self.acknowledge(request, ErrorNumber::NoError, None);
        for relation in removed {
            let event = match kind {
                Kind::Subscription => Event::Unsubscribed(request.remote, relation),
                Kind::Binding => Event::Unbound(request.remote, relation),
            };
            self.emit(event);
        }
    }

    /// SPINE TS 7.1.5: tells the subscribers of `NodeManagement` about added and removed
    /// entities with a partial notify.
    pub(super) fn notify_discovery_change(
        &mut self,
        added: &[Vec<u32>],
        removed: &[(Vec<u32>, LocalEntity)],
    ) {
        let device = self.device.address().to_owned();
        let mut data = NodeManagementDetailedDiscoveryDataType {
            device_information: Some(NodeManagementDetailedDiscoveryDeviceInformationType {
                description: Some(self.device.description_data()),
            }),
            ..NodeManagementDetailedDiscoveryDataType::default()
        };
        for address in added {
            let Some(entity) = self.device.entity(address) else {
                continue;
            };
            let mut information = entity.information(&device, address);
            if let Some(description) = &mut information.description {
                description.last_state_change = Some(NetworkManagementStateChangeType::Added);
            }
            data.entity_information.push(information);
            for (feature, local) in &entity.features {
                let feature_address = self.device.feature_address(address, *feature);
                data.feature_information
                    .push(local.information(&feature_address));
            }
        }
        for (address, entity) in removed {
            let mut information = entity.information(&device, address);
            if let Some(description) = &mut information.description {
                description.last_state_change = Some(NetworkManagementStateChangeType::Removed);
            }
            data.entity_information.push(information);
        }
        let cmd = CmdType {
            function: Some(FunctionType::NodeManagementDetailedDiscoveryData),
            filter: vec![FilterType {
                cmd_control: Some(CmdControlType {
                    partial: Some(ElementTagType {}),
                    delete: None,
                }),
                ..FilterType::default()
            }],
            data: Some(DataChoiceGroup::NodeManagementDetailedDiscoveryData(data)),
            ..CmdType::default()
        };
        self.notify_subscribers(&FeatureAddress::node_management(None), &cmd);
    }
}

/// Whether `address` matches an address pattern with optional parts.
fn matches(pattern: Option<&FeatureAddressType>, address: &FeatureAddress) -> bool {
    let Some(pattern) = pattern else {
        return true;
    };
    let device = pattern
        .device
        .as_deref()
        .filter(|device| !device.is_empty());
    let device_matches = match (device, address.device.as_deref()) {
        (Some(wanted), Some(actual)) => wanted == actual,
        _ => true,
    };
    let entity_matches = pattern.entity.is_empty() || pattern.entity == address.entity;
    let feature_matches = pattern
        .feature
        .is_none_or(|feature| feature == address.feature);
    device_matches && entity_matches && feature_matches
}

/// Relations whose client is on the device that sent `request`.
fn relations_of<'a>(
    relations: &'a BTreeSet<Relation>,
    request: &'a Request,
) -> impl Iterator<Item = &'a Relation> {
    relations
        .iter()
        .filter(move |relation| relation.client.device == request.source.device)
}
