//! The SPINE engine: one local device talking to any number of remote devices,
//! without I/O (SPINE TS 5, 7).

mod node_management;

use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use core::fmt;
use core::num::NonZeroUsize;
use core::time::Duration;
use std::time::Instant;

use eebus_spine_model::{
    CmdClassifierType, CmdType, DataChoiceGroup, DatagramType, FeatureAddressType, FilterType,
    FunctionType, HeaderType, PayloadType, ResultDataType,
};

use crate::{
    DeviceError, ErrorNumber, FeatureAddress, LocalDevice, LocalEntity, RemoteDevice,
    SPECIFICATION_VERSION, empty_function, function_of, restricted,
};

/// SPINE TS 5.2.5.3: `defaultMaxResponseDelay`.
const DEFAULT_MAX_RESPONSE_DELAY: Duration = Duration::from_secs(10);

/// Settings of [`Spine`]. Start from [`SpineConfig::default`] and change the fields
/// you need; more may be added.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SpineConfig {
    /// Read the detailed discovery and the use cases of every connected device, and
    /// subscribe to its `NodeManagement` to learn about changes (SPINE TS 7.1, 7.5).
    /// Default: on.
    pub auto_discovery: bool,
    /// `msgCounter` of the first message. SPINE TS 5.2.3.1 suggests persisting the
    /// counter and starting 1000 above the stored value after a restart. Default: 1.
    pub first_msg_counter: u64,
    /// Added to the response delay of a server before a request times out, for the
    /// latency of the transport (SPINE TS 5.2.5.3). Default: 2 s.
    pub latency: Duration,
    /// Maximum number of subscriptions and bindings that the client features of one
    /// remote device hold on local server features, counted together (SPINE TS 7.3,
    /// 7.4). Further requests are rejected with `CommandRejected`. A device can name
    /// any number of client features, and each subscription costs memory and a
    /// notification on every change. Default: 256; `None` is unlimited.
    pub max_relations_per_device: Option<NonZeroUsize>,
    /// Maximum number of subscriptions and bindings of all remote devices together.
    /// They are kept while devices are disconnected (SPINE TS 7.3.1, 7.4.1), so this
    /// also bounds what devices that change their address leave behind. Default:
    /// 4096; `None` is unlimited.
    pub max_relations: Option<NonZeroUsize>,
    /// Maximum number of entities kept of a remote device's detailed discovery;
    /// further ones are ignored. Partial notifications add entities (SPINE TS
    /// 7.1.5), so a device could otherwise grow its description without end.
    /// Default: 256; `None` is unlimited.
    pub max_remote_entities: Option<NonZeroUsize>,
    /// Maximum number of features kept of a remote device's detailed discovery, of
    /// all its entities together; further ones are ignored. Default: 4096; `None` is
    /// unlimited.
    pub max_remote_features: Option<NonZeroUsize>,
}

/// How much of a remote device's detailed discovery is kept.
#[derive(Debug, Clone, Copy)]
pub(crate) struct DiscoveryLimits {
    pub(crate) entities: Option<NonZeroUsize>,
    pub(crate) features: Option<NonZeroUsize>,
}

impl SpineConfig {
    const fn discovery_limits(&self) -> DiscoveryLimits {
        DiscoveryLimits {
            entities: self.max_remote_entities,
            features: self.max_remote_features,
        }
    }
}

impl Default for SpineConfig {
    fn default() -> Self {
        Self {
            auto_discovery: true,
            first_msg_counter: 1,
            latency: Duration::from_secs(2),
            max_relations_per_device: NonZeroUsize::new(256),
            max_relations: NonZeroUsize::new(4096),
            max_remote_entities: NonZeroUsize::new(256),
            max_remote_features: NonZeroUsize::new(4096),
        }
    }
}

/// Identifies a connected remote device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RemoteId(u64);

impl fmt::Display for RemoteId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "remote#{}", self.0)
    }
}

/// A received message that the application answers ([`Spine::accept_write`],
/// [`Spine::reject_write`], [`Spine::respond`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    /// Device that sent it.
    pub remote: RemoteId,
    /// Its `msgCounter`.
    pub msg_counter: u64,
    /// The sending feature, with the remote device address when known.
    pub source: FeatureAddress,
    /// The local feature it was sent to, without device part.
    pub destination: FeatureAddress,
    /// Whether the sender asked for an acknowledgement (`ackRequest`).
    pub ack_request: bool,
}

/// A subscription or binding between a client feature and a server feature
/// (SPINE TS 7.3, 7.4).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Relation {
    /// The client feature.
    pub client: FeatureAddress,
    /// The server feature.
    pub server: FeatureAddress,
}

/// Something the application may want to act on.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Event {
    /// The detailed discovery of a remote device arrived or changed; see
    /// [`Spine::remote`].
    Discovered(RemoteId),
    /// The use cases of a remote device arrived or changed.
    UseCases(RemoteId),
    /// A remote device is no longer connected ([`Spine::disconnected`]).
    Disconnected(RemoteId),
    /// Reply to a read sent with [`Spine::read`] that still waits for it. The data
    /// is also kept in [`RemoteFeature::data`](crate::RemoteFeature::data), where a
    /// late or unsolicited reply only updates it.
    Reply {
        /// The device that replied.
        remote: RemoteId,
        /// `msgCounter` of the read.
        request: u64,
        /// The replying server feature.
        from: FeatureAddress,
        /// The local feature that asked.
        to: FeatureAddress,
        /// The function data.
        data: Box<DataChoiceGroup>,
    },
    /// A server feature notified data, usually because of a subscription. The full
    /// data after the change is in [`RemoteFeature::data`](crate::RemoteFeature::data).
    Notify {
        /// The notifying device.
        remote: RemoteId,
        /// The server feature.
        from: FeatureAddress,
        /// The local feature it was sent to.
        to: FeatureAddress,
        /// The function data as sent.
        data: Box<DataChoiceGroup>,
        /// Only changes were sent: a restricted exchange with `partial` or `delete`
        /// filters (SPINE TS 5.3.4).
        restricted: bool,
    },
    /// The result (acknowledgement) of a request this node sent to `remote` and that
    /// still waits for it. Results for other requests, e.g. ones that timed out or
    /// went to another device, are ignored; a result without `errorNumber` counts as
    /// [`ErrorNumber::GeneralError`].
    Result {
        /// The device that answered.
        remote: RemoteId,
        /// `msgCounter` of the request.
        request: u64,
        /// The outcome.
        error: ErrorNumber,
        /// Optional explanation.
        description: Option<String>,
    },
    /// No reply or result arrived in time for a request (SPINE TS 5.2.5.3).
    Timeout {
        /// The device asked.
        remote: RemoteId,
        /// `msgCounter` of the request.
        request: u64,
    },
    /// A remote client wants to write a local function: answer with
    /// [`Spine::accept_write`] or [`Spine::reject_write`] within the response delay.
    WriteRequest {
        /// The request.
        request: Request,
        /// The data to write.
        data: Box<DataChoiceGroup>,
        /// Restrictions (`partial` or `delete` with selectors, SPINE TS 5.3.4); empty
        /// for a full write. [`restricted::apply_filters`] computes the full data.
        filters: Vec<FilterType>,
    },
    /// A call the engine does not handle itself: answer with [`Spine::respond`].
    Call {
        /// The request.
        request: Request,
        /// The call data.
        data: Box<DataChoiceGroup>,
    },
    /// A remote client subscribed to a local server feature.
    Subscribed(RemoteId, Relation),
    /// A subscription to a local server feature ended.
    Unsubscribed(RemoteId, Relation),
    /// A remote client bound to a local server feature.
    Bound(RemoteId, Relation),
    /// A binding to a local server feature ended.
    Unbound(RemoteId, Relation),
    /// The remote device uses this device's address: close the connection
    /// (SPINE TS 7.1.1.5.1).
    AddressConflict(RemoteId),
}

/// Something the caller of [`Spine`] has to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Output {
    /// Send this datagram to the remote device, e.g. as SHIP `data` with
    /// `protocolId` `ee1.0`.
    Send {
        /// The recipient.
        remote: RemoteId,
        /// The datagram.
        datagram: Box<DatagramType>,
    },
    /// Notification for the application.
    Event(Event),
}

/// Error of an application command.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum RequestError {
    /// The remote device is not connected.
    #[error("{0} is not connected")]
    UnknownRemote(RemoteId),
    /// No such local feature.
    #[error("no local feature {0}")]
    UnknownFeature(FeatureAddress),
    /// The local feature does not have this function.
    #[error("the feature has no function {0:?}")]
    UnknownFunction(FunctionType),
    /// The function cannot be requested with an empty instance.
    #[error("the function {0:?} cannot be read in full")]
    NotReadable(FunctionType),
}

/// What a sent request is waiting for.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Pending {
    Read,
    Discovery,
    UseCases,
    Acknowledgement,
    Subscribe(Relation),
    Unsubscribe(Relation),
    Bind(Relation),
    Unbind(Relation),
}

#[derive(Debug, Default)]
struct Remote {
    device: RemoteDevice,
    last_msg_counter: Option<u64>,
}

/// A message to send.
struct Message {
    source: FeatureAddress,
    destination: FeatureAddress,
    classifier: CmdClassifierType,
    cmd: CmdType,
    reference: Option<u64>,
    ack: bool,
}

/// The SPINE engine of one local device.
#[derive(Debug)]
pub struct Spine {
    device: LocalDevice,
    config: SpineConfig,
    remotes: BTreeMap<RemoteId, Remote>,
    next_remote: u64,
    msg_counter: u64,
    /// Requests waiting for a reply or result: by `msgCounter`, with their deadline
    /// (`None`: the server's response delay is beyond what `Instant` can count).
    pending: BTreeMap<u64, (RemoteId, Option<Instant>, Pending)>,
    /// Remote clients subscribed to local server features.
    subscriptions: BTreeSet<Relation>,
    /// Remote clients bound to local server features.
    bindings: BTreeSet<Relation>,
    /// Subscriptions of local clients to remote servers.
    own_subscriptions: BTreeSet<Relation>,
    /// Bindings of local clients to remote servers.
    own_bindings: BTreeSet<Relation>,
    outputs: VecDeque<Output>,
}

impl Spine {
    /// An engine for `device`.
    #[must_use]
    pub fn new(device: LocalDevice, config: SpineConfig) -> Self {
        Self {
            msg_counter: config.first_msg_counter,
            device,
            config,
            remotes: BTreeMap::new(),
            next_remote: 0,
            pending: BTreeMap::new(),
            subscriptions: BTreeSet::new(),
            bindings: BTreeSet::new(),
            own_subscriptions: BTreeSet::new(),
            own_bindings: BTreeSet::new(),
            outputs: VecDeque::new(),
        }
    }

    /// The local device.
    #[must_use]
    pub const fn device(&self) -> &LocalDevice {
        &self.device
    }

    /// What is known about a connected remote device.
    #[must_use]
    pub fn remote(&self, remote: RemoteId) -> Option<&RemoteDevice> {
        self.remotes.get(&remote).map(|state| &state.device)
    }

    /// The connected remote device with this device address.
    #[must_use]
    pub fn remote_by_address(&self, device: &str) -> Option<RemoteId> {
        self.remotes
            .iter()
            .find(|(_, state)| state.device.address.as_deref() == Some(device))
            .map(|(id, _)| *id)
    }

    /// Remote clients subscribed to local features (SPINE TS 7.4); keep them
    /// persistently.
    pub fn subscriptions(&self) -> impl Iterator<Item = &Relation> {
        self.subscriptions.iter()
    }

    /// Remote clients bound to local features (SPINE TS 7.3).
    pub fn bindings(&self) -> impl Iterator<Item = &Relation> {
        self.bindings.iter()
    }

    /// Subscriptions of local clients to remote features.
    pub fn own_subscriptions(&self) -> impl Iterator<Item = &Relation> {
        self.own_subscriptions.iter()
    }

    /// Bindings of local clients to remote features.
    pub fn own_bindings(&self) -> impl Iterator<Item = &Relation> {
        self.own_bindings.iter()
    }

    /// The `msgCounter` the next message will use; persist it (SPINE TS 5.2.3.1).
    #[must_use]
    pub const fn next_msg_counter(&self) -> u64 {
        self.msg_counter
    }

    /// The next output, in order.
    pub fn poll_output(&mut self) -> Option<Output> {
        self.outputs.pop_front()
    }

    /// When [`Spine::handle_timeout`] must be called next, if at all.
    #[must_use]
    pub fn poll_timeout(&self) -> Option<Instant> {
        self.pending
            .values()
            .filter_map(|(_, deadline, _)| *deadline)
            .min()
    }

    /// A remote device is connected (for SHIP: data exchange started).
    pub fn connected(&mut self, now: Instant) -> RemoteId {
        let id = RemoteId(self.next_remote);
        self.next_remote += 1;
        self.remotes.insert(id, Remote::default());
        if self.config.auto_discovery {
            // Cannot fail: the remote was just added and NodeManagement is readable.
            drop(self.request_discovery(id, now));
        }
        id
    }

    /// A remote device is no longer connected. Its subscriptions and bindings are
    /// kept (SPINE TS 7.3.1, 7.4.1); requests to it are forgotten.
    pub fn disconnected(&mut self, remote: RemoteId) {
        if self.remotes.remove(&remote).is_some() {
            self.pending.retain(|_, (id, _, _)| *id != remote);
            self.emit(Event::Disconnected(remote));
        }
    }

    /// Processes expired timers.
    pub fn handle_timeout(&mut self, now: Instant) {
        let expired: Vec<u64> = self
            .pending
            .iter()
            .filter(|(_, (_, deadline, _))| deadline.is_some_and(|deadline| deadline <= now))
            .map(|(counter, _)| *counter)
            .collect();
        for request in expired {
            if let Some((remote, _, _)) = self.pending.remove(&request) {
                self.emit(Event::Timeout { remote, request });
            }
        }
    }

    /// Processes a datagram received from `remote`.
    pub fn handle_datagram(&mut self, remote: RemoteId, datagram: DatagramType, now: Instant) {
        let header = datagram.header;
        let (Some(classifier), Some(msg_counter)) = (header.cmd_classifier, header.msg_counter)
        else {
            return;
        };
        let address = |address: Option<&FeatureAddressType>| {
            address.and_then(|address| FeatureAddress::try_from(address).ok())
        };
        let (Some(source), Some(destination)) = (
            address(header.address_source.as_ref()),
            address(header.address_destination.as_ref()),
        ) else {
            return;
        };
        // SPINE TS 5.2.2.1: messages for another device are illegal.
        if header
            .address_destination
            .as_ref()
            .is_some_and(|destination| !self.device.owns(destination))
        {
            return;
        }
        let own = self.device.address().to_owned();
        let Some(state) = self.remotes.get_mut(&remote) else {
            return;
        };
        match &source.device {
            Some(device) if *device == own => {
                return self.emit(Event::AddressConflict(remote));
            }
            Some(device) => match &state.device.address {
                // SPINE TS 5.2.2.1: the sender's device address must not change.
                Some(known) if known != device => return,
                Some(_) => {}
                None => state.device.address = Some(device.clone()),
            },
            None => {}
        }
        // SPINE TS 5.2.3.1: a lower counter is accepted, and becomes the last one.
        state.last_msg_counter = Some(msg_counter);
        let request = Request {
            remote,
            msg_counter,
            source: source.or_device(state.device.address.as_deref()),
            destination: FeatureAddress {
                device: None,
                ..destination
            },
            ack_request: header.ack_request == Some(true),
        };
        // SPINE TS 5.3.2: only the first cmd is considered.
        let Some(cmd) = datagram.payload.cmd.into_iter().next() else {
            return;
        };
        let reference = header.msg_counter_reference;
        match classifier {
            CmdClassifierType::Read => self.read_received(&request, cmd),
            CmdClassifierType::Reply => self.reply_received(&request, reference, cmd, now),
            CmdClassifierType::Notify => self.notify_received(&request, cmd),
            CmdClassifierType::Write => self.write_received(request, cmd),
            CmdClassifierType::Call => self.call_received(request, cmd),
            CmdClassifierType::Result => self.result_received(&request, reference, cmd),
        }
    }

    // --- Client side --------------------------------------------------------------

    /// Reads the full `function` of a remote server feature for the local feature
    /// `local`. The answer is [`Event::Reply`] or [`Event::Result`], or
    /// [`Event::Timeout`].
    ///
    /// # Errors
    ///
    /// [`RequestError::UnknownRemote`], [`RequestError::UnknownFeature`] for an
    /// unknown local feature, [`RequestError::NotReadable`] if the function has no
    /// empty form.
    pub fn read(
        &mut self,
        remote: RemoteId,
        local: &FeatureAddress,
        server: &FeatureAddress,
        function: &FunctionType,
        now: Instant,
    ) -> Result<u64, RequestError> {
        let data =
            empty_function(function).ok_or_else(|| RequestError::NotReadable(function.clone()))?;
        self.request(
            remote,
            local,
            server,
            CmdClassifierType::Read,
            cmd(data),
            Pending::Read,
            now,
        )
    }

    /// Writes the full `data` to a remote server feature, asking for an
    /// acknowledgement ([`Event::Result`]).
    ///
    /// # Errors
    ///
    /// [`RequestError::UnknownRemote`], [`RequestError::UnknownFeature`].
    pub fn write(
        &mut self,
        remote: RemoteId,
        local: &FeatureAddress,
        server: &FeatureAddress,
        data: DataChoiceGroup,
        now: Instant,
    ) -> Result<u64, RequestError> {
        self.write_restricted(remote, local, server, data, Vec::new(), now)
    }

    /// Writes changes to a remote server feature with `partial` or `delete` filters
    /// (SPINE TS 5.3.4, see [`restricted`]), asking for an acknowledgement. The
    /// server must permit partial writes of the function.
    ///
    /// # Errors
    ///
    /// [`RequestError::UnknownRemote`], [`RequestError::UnknownFeature`].
    pub fn write_restricted(
        &mut self,
        remote: RemoteId,
        local: &FeatureAddress,
        server: &FeatureAddress,
        data: DataChoiceGroup,
        filters: Vec<FilterType>,
        now: Instant,
    ) -> Result<u64, RequestError> {
        let cmd = if filters.is_empty() {
            cmd(data)
        } else {
            // SPINE TS 5.3.4: a cmd with filters names its function.
            CmdType {
                function: Some(function_of(&data)),
                filter: filters,
                data: Some(data),
                ..CmdType::default()
            }
        };
        let pending = Pending::Acknowledgement;
        self.request(
            remote,
            local,
            server,
            CmdClassifierType::Write,
            cmd,
            pending,
            now,
        )
    }

    /// Sends a call to a remote feature, asking for an acknowledgement.
    ///
    /// # Errors
    ///
    /// [`RequestError::UnknownRemote`], [`RequestError::UnknownFeature`].
    pub fn call(
        &mut self,
        remote: RemoteId,
        local: &FeatureAddress,
        server: &FeatureAddress,
        data: DataChoiceGroup,
        now: Instant,
    ) -> Result<u64, RequestError> {
        let pending = Pending::Acknowledgement;
        self.request(
            remote,
            local,
            server,
            CmdClassifierType::Call,
            cmd(data),
            pending,
            now,
        )
    }

    /// Reads the detailed discovery of a remote device (SPINE TS 7.1.2); done
    /// automatically on connection with [`SpineConfig::auto_discovery`].
    ///
    /// # Errors
    ///
    /// [`RequestError::UnknownRemote`].
    pub fn request_discovery(
        &mut self,
        remote: RemoteId,
        now: Instant,
    ) -> Result<u64, RequestError> {
        let function = FunctionType::NodeManagementDetailedDiscoveryData;
        self.node_management_read(remote, &function, Pending::Discovery, now)
    }

    /// Reads the use cases of a remote device (SPINE TS 7.5.2).
    ///
    /// # Errors
    ///
    /// [`RequestError::UnknownRemote`].
    pub fn request_use_cases(
        &mut self,
        remote: RemoteId,
        now: Instant,
    ) -> Result<u64, RequestError> {
        let function = FunctionType::NodeManagementUseCaseData;
        self.node_management_read(remote, &function, Pending::UseCases, now)
    }

    fn node_management_read(
        &mut self,
        remote: RemoteId,
        function: &FunctionType,
        pending: Pending,
        now: Instant,
    ) -> Result<u64, RequestError> {
        let node_management = FeatureAddress::node_management(None);
        let data =
            empty_function(function).ok_or_else(|| RequestError::NotReadable(function.clone()))?;
        let read = CmdClassifierType::Read;
        self.request(
            remote,
            &node_management,
            &node_management,
            read,
            cmd(data),
            pending,
            now,
        )
    }

    /// Sends a request and remembers what it waits for.
    #[expect(
        clippy::too_many_arguments,
        reason = "internal helper of the request API"
    )]
    fn request(
        &mut self,
        remote: RemoteId,
        local: &FeatureAddress,
        server: &FeatureAddress,
        classifier: CmdClassifierType,
        cmd: CmdType,
        pending: Pending,
        now: Instant,
    ) -> Result<u64, RequestError> {
        let state = self
            .remotes
            .get(&remote)
            .ok_or(RequestError::UnknownRemote(remote))?;
        if self.device.feature(local).is_none() {
            return Err(RequestError::UnknownFeature(local.clone()));
        }
        let delay = state
            .device
            .feature(server)
            .and_then(|feature| feature.max_response_delay)
            .filter(|delay| !delay.is_zero())
            .unwrap_or(DEFAULT_MAX_RESPONSE_DELAY);
        let ack = classifier != CmdClassifierType::Read;
        let counter = self.send(
            remote,
            Message {
                source: local.clone(),
                destination: server.clone(),
                classifier,
                cmd,
                reference: None,
                ack,
            },
        );
        // The delay comes from the remote device and may be too long to count.
        let deadline = now.checked_add(delay.saturating_add(self.config.latency));
        self.pending.insert(counter, (remote, deadline, pending));
        Ok(counter)
    }

    // --- Server side --------------------------------------------------------------

    /// Sets the data of a local server function and notifies the subscribed clients
    /// (SPINE TS 7.4).
    ///
    /// # Errors
    ///
    /// [`RequestError::UnknownFeature`], [`RequestError::UnknownFunction`].
    pub fn set_data(
        &mut self,
        feature: &FeatureAddress,
        data: DataChoiceGroup,
    ) -> Result<(), RequestError> {
        let function = function_of(&data);
        let local = self
            .device
            .feature_mut(feature)
            .ok_or_else(|| RequestError::UnknownFeature(feature.clone()))?;
        let slot = local
            .functions
            .get_mut(&function)
            .ok_or_else(|| RequestError::UnknownFunction(function.clone()))?;
        slot.data = Some(data.clone());
        self.notify_subscribers(feature, &cmd(data));
        Ok(())
    }

    /// Accepts a [`Event::WriteRequest`]: `data` becomes the function's data (for a
    /// partial write, the result of applying the changes), the writer gets a positive
    /// result if it asked for one, and subscribers are notified.
    ///
    /// # Errors
    ///
    /// As [`Spine::set_data`].
    pub fn accept_write(
        &mut self,
        request: &Request,
        data: DataChoiceGroup,
    ) -> Result<(), RequestError> {
        self.set_data(&request.destination, data)?;
        self.acknowledge(request, ErrorNumber::NoError, None);
        Ok(())
    }

    /// Rejects a [`Event::WriteRequest`]; the writer gets the error if it asked for a
    /// result.
    pub fn reject_write(
        &mut self,
        request: &Request,
        error: ErrorNumber,
        description: Option<String>,
    ) {
        self.acknowledge(request, error, description);
    }

    /// Answers a [`Event::Call`]: the caller gets the result if it asked for one.
    pub fn respond(&mut self, request: &Request, error: ErrorNumber, description: Option<String>) {
        self.acknowledge(request, error, description);
    }

    /// Adds an entity at runtime and tells the subscribers of `NodeManagement`
    /// (SPINE TS 7.1.5).
    ///
    /// # Errors
    ///
    /// As [`LocalDevice::add_entity`].
    pub fn add_entity(
        &mut self,
        address: Vec<u32>,
        entity: LocalEntity,
    ) -> Result<(), DeviceError> {
        self.device.add_entity(address.clone(), entity)?;
        self.notify_discovery_change(&[address], &[]);
        Ok(())
    }

    /// Removes an entity (and its children) at runtime, ends the subscriptions and
    /// bindings of its features, and tells the subscribers of `NodeManagement`.
    ///
    /// # Errors
    ///
    /// As [`LocalDevice::remove_entity`].
    pub fn remove_entity(&mut self, address: &[u32]) -> Result<(), DeviceError> {
        let removed = self.device.remove_entity(address)?;
        let gone = |relation: &Relation| relation.server.entity.starts_with(address);
        self.subscriptions.retain(|relation| !gone(relation));
        self.bindings.retain(|relation| !gone(relation));
        self.notify_discovery_change(&[], &removed);
        Ok(())
    }

    /// Replaces the use cases of the local device and notifies the subscribers of
    /// `NodeManagement` (SPINE TS 7.5.4).
    pub fn set_use_cases(&mut self, use_cases: Vec<eebus_spine_model::UseCaseInformationDataType>) {
        self.device.use_cases = use_cases;
        let data = DataChoiceGroup::NodeManagementUseCaseData(self.use_case_data());
        self.notify_subscribers(&FeatureAddress::node_management(None), &cmd(data));
    }

    // --- Receiving ----------------------------------------------------------------

    fn read_received(&mut self, request: &Request, cmd: CmdType) {
        let Some(data) = cmd.data else {
            return self.reject(request, ErrorNumber::CommandNotSupported, None);
        };
        let function = function_of(&data);
        if request.destination.is_node_management() {
            return self.node_management_read_received(request, &function);
        }
        let Some(feature) = self.device.feature(&request.destination) else {
            return self.reject(request, ErrorNumber::DestinationUnknown, None);
        };
        let readable = feature.is_server()
            && feature
                .functions
                .get(&function)
                .is_some_and(|local| local.operations.read.is_allowed());
        if !readable {
            return self.reject(request, ErrorNumber::CommandNotSupported, None);
        }
        // SPINE TS 7.1.1.5.5: unsupported restrictions may be ignored, so the reply
        // is always the full function.
        let data = feature
            .functions
            .get(&function)
            .and_then(|local| local.data.clone())
            .or_else(|| empty_function(&function));
        match data {
            Some(data) => self.reply(request, data),
            None => self.reject(request, ErrorNumber::GeneralError, None),
        }
    }

    fn reply_received(
        &mut self,
        request: &Request,
        reference: Option<u64>,
        mut cmd: CmdType,
        now: Instant,
    ) {
        // SPINE TS 5.2.4: a reply is acknowledged as received.
        self.acknowledge(request, ErrorNumber::NoError, None);
        let remote = request.remote;
        let pending = reference
            .filter(|counter| {
                self.pending
                    .get(counter)
                    .is_some_and(|(id, _, _)| *id == remote)
            })
            .and_then(|counter| self.pending.remove(&counter))
            .map(|(_, _, pending)| pending);
        let Some(data) = cmd_data(&mut cmd) else {
            return;
        };
        #[expect(
            clippy::wildcard_enum_match_arm,
            reason = "every other function is passed to the application"
        )]
        match data {
            DataChoiceGroup::NodeManagementDetailedDiscoveryData(discovery) => {
                let limits = self.config.discovery_limits();
                if let Some(state) = self.remotes.get_mut(&remote) {
                    state.device.replace(&discovery, limits);
                }
                self.emit(Event::Discovered(remote));
                if pending == Some(Pending::Discovery) && self.config.auto_discovery {
                    self.after_discovery(remote, now);
                }
            }
            DataChoiceGroup::NodeManagementUseCaseData(use_cases) => {
                if let Some(state) = self.remotes.get_mut(&remote) {
                    state.device.use_cases = use_cases.use_case_information;
                }
                self.emit(Event::UseCases(remote));
            }
            data => {
                self.store(remote, &request.source, &data, &cmd.filter);
                // Only a read that waits for it gets a reply event.
                if let (Some(request_counter), Some(_)) = (reference, pending) {
                    self.emit(Event::Reply {
                        remote,
                        request: request_counter,
                        from: request.source.clone(),
                        to: request.destination.clone(),
                        data: Box::new(data),
                    });
                }
            }
        }
    }

    /// With auto discovery: read the use cases and subscribe to the remote
    /// `NodeManagement`.
    fn after_discovery(&mut self, remote: RemoteId, now: Instant) {
        // Cannot fail: the remote is connected and NodeManagement exists.
        drop(self.request_use_cases(remote, now));
        let node_management = FeatureAddress::node_management(None);
        let server = self.remote_node_management(remote);
        drop(self.subscribe(remote, &node_management, &server, now));
    }

    fn notify_received(&mut self, request: &Request, mut cmd: CmdType) {
        self.acknowledge(request, ErrorNumber::NoError, None);
        let partial = restricted::is_restricted(&cmd.filter);
        let remote = request.remote;
        let Some(data) = cmd_data(&mut cmd) else {
            return;
        };
        #[expect(
            clippy::wildcard_enum_match_arm,
            reason = "every other function is passed to the application"
        )]
        match data {
            DataChoiceGroup::NodeManagementDetailedDiscoveryData(discovery) => {
                let limits = self.config.discovery_limits();
                if let Some(state) = self.remotes.get_mut(&remote) {
                    if partial {
                        state.device.apply(&discovery, true, limits);
                    } else {
                        state.device.replace(&discovery, limits);
                    }
                }
                self.emit(Event::Discovered(remote));
            }
            DataChoiceGroup::NodeManagementUseCaseData(use_cases) => {
                if let Some(state) = self.remotes.get_mut(&remote) {
                    state.device.use_cases = use_cases.use_case_information;
                }
                self.emit(Event::UseCases(remote));
            }
            data => {
                self.store(remote, &request.source, &data, &cmd.filter);
                self.emit(Event::Notify {
                    remote,
                    from: request.source.clone(),
                    to: request.destination.clone(),
                    data: Box::new(data),
                    restricted: partial,
                });
            }
        }
    }

    fn write_received(&mut self, request: Request, mut cmd: CmdType) {
        let Some(data) = cmd_data(&mut cmd) else {
            return self.acknowledge(&request, ErrorNumber::CommandNotSupported, None);
        };
        let function = function_of(&data);
        let Some(feature) = self.device.feature(&request.destination) else {
            return self.acknowledge(&request, ErrorNumber::DestinationUnknown, None);
        };
        let Some(operations) = feature
            .functions
            .get(&function)
            .filter(|_| feature.is_server())
            .map(|local| local.operations)
            .filter(|operations| operations.write.is_allowed())
        else {
            return self.acknowledge(&request, ErrorNumber::CommandNotSupported, None);
        };
        if restricted::is_restricted(&cmd.filter) && !operations.write.allows_partial() {
            let error = ErrorNumber::RestrictedFunctionExchangeCombinationNotSupported;
            return self.acknowledge(&request, error, None);
        }
        let relation = Relation {
            client: request.source.clone(),
            server: request.destination.clone(),
        };
        if feature.binding.required_for_write && !self.bindings.contains(&relation) {
            let error = ErrorNumber::BindingIsNecessaryForThisCommand;
            return self.acknowledge(&request, error, None);
        }
        self.emit(Event::WriteRequest {
            request,
            data: Box::new(data),
            filters: cmd.filter,
        });
    }

    fn call_received(&mut self, request: Request, cmd: CmdType) {
        let Some(data) = cmd.data else {
            return self.acknowledge(&request, ErrorNumber::CommandNotSupported, None);
        };
        if request.destination.is_node_management() {
            return self.node_management_call_received(&request, data);
        }
        if self.device.feature(&request.destination).is_none() {
            return self.acknowledge(&request, ErrorNumber::DestinationUnknown, None);
        }
        self.emit(Event::Call {
            request,
            data: Box::new(data),
        });
    }

    fn result_received(&mut self, request: &Request, reference: Option<u64>, cmd: CmdType) {
        // SPINE TS 5.2.4: results are never acknowledged.
        let Some(reference) = reference else {
            return;
        };
        let remote = request.remote;
        let ours = self
            .pending
            .get(&reference)
            .is_some_and(|(id, _, _)| *id == remote);
        // A device can only answer what this node asked it.
        let Some((_, _, pending)) = ours.then(|| self.pending.remove(&reference)).flatten() else {
            return;
        };
        // SPINE TS 5.2.5.2: the error number is mandatory; without one, the
        // request did not succeed.
        let (error, description) = match cmd.data {
            Some(DataChoiceGroup::ResultData(result)) => (
                result
                    .error_number
                    .map_or(ErrorNumber::GeneralError, ErrorNumber::from),
                result.description,
            ),
            _ => (ErrorNumber::GeneralError, None),
        };
        if error.is_success() {
            match pending {
                Pending::Subscribe(relation) => {
                    self.own_subscriptions.insert(relation);
                }
                Pending::Unsubscribe(relation) => {
                    self.own_subscriptions.remove(&relation);
                }
                Pending::Bind(relation) => {
                    self.own_bindings.insert(relation);
                }
                Pending::Unbind(relation) => {
                    self.own_bindings.remove(&relation);
                }
                Pending::Read
                | Pending::Discovery
                | Pending::UseCases
                | Pending::Acknowledgement => {}
            }
        }
        self.emit(Event::Result {
            remote,
            request: reference,
            error,
            description,
        });
    }

    /// Keeps received function data of a remote server feature, applying restricted
    /// exchanges to what was received before.
    fn store(
        &mut self,
        remote: RemoteId,
        server: &FeatureAddress,
        data: &DataChoiceGroup,
        filters: &[FilterType],
    ) {
        let Some(feature) = self
            .remotes
            .get_mut(&remote)
            .and_then(|state| state.device.feature_mut(server))
        else {
            return;
        };
        let function = function_of(data);
        // Data that does not fit is not kept; the event still reports it.
        if let Ok(merged) =
            restricted::apply_filters(&function, feature.data.get(&function), Some(data), filters)
        {
            feature.data.insert(function, merged);
        }
    }

    // --- Sending ------------------------------------------------------------------

    fn emit(&mut self, event: Event) {
        self.outputs.push_back(Output::Event(event));
    }

    fn reply(&mut self, request: &Request, data: DataChoiceGroup) {
        self.send(
            request.remote,
            Message {
                source: request.destination.clone(),
                destination: request.source.clone(),
                classifier: CmdClassifierType::Reply,
                cmd: cmd(data),
                reference: Some(request.msg_counter),
                ack: false,
            },
        );
    }

    /// A result message (SPINE TS 5.2.5.2), sent regardless of `ackRequest`.
    fn reject(&mut self, request: &Request, error: ErrorNumber, description: Option<String>) {
        let data = DataChoiceGroup::ResultData(ResultDataType {
            error_number: Some(error.into()),
            description,
        });
        self.send(
            request.remote,
            Message {
                source: request.destination.clone(),
                destination: request.source.clone(),
                classifier: CmdClassifierType::Result,
                cmd: cmd(data),
                reference: Some(request.msg_counter),
                ack: false,
            },
        );
    }

    /// A result message if the request asked for one (SPINE TS 5.2.5.1).
    fn acknowledge(&mut self, request: &Request, error: ErrorNumber, description: Option<String>) {
        if request.ack_request {
            self.reject(request, error, description);
        }
    }

    /// Notifies `cmd` from a local server feature to its subscribers that are
    /// connected.
    fn notify_subscribers(&mut self, feature: &FeatureAddress, cmd: &CmdType) {
        let server = FeatureAddress {
            device: None,
            ..feature.clone()
        };
        let clients: Vec<FeatureAddress> = self
            .subscriptions
            .iter()
            .filter(|relation| relation.server == server)
            .map(|relation| relation.client.clone())
            .collect();
        for client in clients {
            let Some(remote) = client
                .device
                .as_deref()
                .and_then(|device| self.remote_by_address(device))
            else {
                continue;
            };
            self.send(
                remote,
                Message {
                    source: server.clone(),
                    destination: client,
                    classifier: CmdClassifierType::Notify,
                    cmd: cmd.clone(),
                    reference: None,
                    ack: false,
                },
            );
        }
    }

    fn send(&mut self, remote: RemoteId, message: Message) -> u64 {
        let counter = self.msg_counter;
        // SPINE TS 5.2.3.1: ascending, restarting at 0 after the largest value.
        self.msg_counter = self.msg_counter.checked_add(1).unwrap_or(0);
        let remote_device = self
            .remotes
            .get(&remote)
            .and_then(|state| state.device.address.clone());
        let header = HeaderType {
            specification_version: Some(SPECIFICATION_VERSION.to_owned()),
            address_source: Some(message.source.with_device(self.device.address()).into()),
            address_destination: Some(
                message
                    .destination
                    .or_device(remote_device.as_deref())
                    .into(),
            ),
            msg_counter: Some(counter),
            msg_counter_reference: message.reference,
            cmd_classifier: Some(message.classifier),
            ack_request: message.ack.then_some(true),
            ..HeaderType::default()
        };
        let datagram = DatagramType {
            header,
            payload: PayloadType {
                cmd: vec![message.cmd],
            },
        };
        self.outputs.push_back(Output::Send {
            remote,
            datagram: Box::new(datagram),
        });
        counter
    }

    fn remote_node_management(&self, remote: RemoteId) -> FeatureAddress {
        let device = self
            .remotes
            .get(&remote)
            .and_then(|state| state.device.address.clone());
        FeatureAddress::node_management(device)
    }
}

/// The data of a received cmd. A restricted exchange may name its function without
/// data, e.g. a delete: that is its empty instance.
fn cmd_data(cmd: &mut CmdType) -> Option<DataChoiceGroup> {
    cmd.data
        .take()
        .or_else(|| cmd.function.as_ref().and_then(empty_function))
}

/// A full function exchange `cmd`.
fn cmd(data: DataChoiceGroup) -> CmdType {
    CmdType {
        data: Some(data),
        ..CmdType::default()
    }
}
