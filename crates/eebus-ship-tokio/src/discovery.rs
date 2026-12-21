//! Announcing and finding SHIP nodes with mDNS / DNS-SD (SHIP TS 7), using `mdns-sd`.

use core::net::IpAddr;

use eebus_ship::discovery::{TxtError, TxtRecord};
use eebus_ship::pairing::PairingRequest;
use mdns_sd::{DaemonEvent, IfKind, ServiceDaemon, ServiceEvent, ServiceInfo};
use tracing::debug;

/// The SHIP service type in the mDNS domain.
pub const SERVICE_DOMAIN: &str = "_ship._tcp.local.";

/// The service type of SHIP Pairing Service requests in the mDNS domain.
pub const PAIRING_DOMAIN: &str = "_shippairing._tcp.local.";

/// TTL of the announced records in seconds (SHIP TS 7).
const RECORD_TTL: u32 = 120;

/// Error of the mDNS service.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum DiscoveryError {
    /// The mDNS daemon reported an error.
    #[error("mDNS error")]
    Mdns(#[from] mdns_sd::Error),
    /// The TXT record to announce is invalid.
    #[error("invalid TXT record")]
    Txt(#[from] TxtError),
}

/// What a SHIP node announces about itself (SHIP TS 7).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Announcement {
    /// Instance name: user friendly and at most 63 bytes, such as
    /// `Dishwasher ExampleCompany EEB01M3EU` (SHIP TS 7.1).
    pub instance: String,
    /// Unique host name without `.local.`, at most 63 bytes; SHIP TS 7.3 suggests the
    /// SHIP ID.
    pub host: String,
    /// Port of the [`ShipListener`](crate::ShipListener).
    pub port: u16,
    /// The TXT record.
    pub txt: TxtRecord,
}

/// The full DNS-SD name of an announced service, used to withdraw it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ServiceName(String);

impl ServiceName {
    /// The name, e.g. `Dishwasher ExampleCompany EEB01M3EU._ship._tcp.local.`.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A SHIP node found on the network.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredNode {
    /// Full DNS-SD name of the service.
    pub name: ServiceName,
    /// mDNS host name, e.g. `EXAMPLEBRAND-EEB01M3EU-001122334455.local.`; pass it to
    /// [`ShipConnector::connect`](crate::ShipConnector::connect).
    pub host: String,
    /// Port of the node's SHIP server.
    pub port: u16,
    /// Addresses of the host.
    pub addresses: Vec<IpAddr>,
    /// The node's TXT record.
    pub txt: TxtRecord,
}

/// A change of the SHIP nodes on the network.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum DiscoveryEvent {
    /// A node was found, or its announcement changed.
    Found(DiscoveredNode),
    /// A node withdrew its announcement or its announcement expired; it is offline
    /// (SHIP TS 8.2).
    Removed(ServiceName),
}

/// The network interfaces mDNS uses, to announce this node and to find others.
///
/// By default it uses every interface: those of the local network, but also loopback,
/// container bridges and VPN tunnels, whose addresses then appear in the announcement
/// as well. Select the interfaces of the network the other SHIP nodes are on to leave
/// the rest out. Interfaces that come up later, or get new addresses, are selected the
/// same way.
///
/// # Example
///
/// ```
/// use eebus_ship_tokio::{Interface, Interfaces, MdnsConfig};
///
/// let mut mdns = MdnsConfig::new("Example heat pump");
/// // The local network only, not the Docker bridges or a VPN.
/// mdns.interfaces = Interfaces::Only(vec![Interface::Name("eth0".to_owned())]);
/// // Or: IPv4 everywhere except on the Docker bridge.
/// mdns.interfaces = Interfaces::Except(vec![
///     Interface::Ipv6,
///     Interface::Name("docker0".to_owned()),
/// ]);
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Interfaces {
    /// Every interface.
    #[default]
    All,
    /// Only the interfaces that match one of these. With none, mDNS neither sends nor
    /// receives anything.
    Only(Vec<Interface>),
    /// Every interface except those that match one of these.
    Except(Vec<Interface>),
}

impl Interfaces {
    /// Applies the selection to `daemon`, which starts with every interface enabled and
    /// applies its selections in order, the last match winning.
    fn apply(&self, daemon: &ServiceDaemon) -> Result<(), mdns_sd::Error> {
        match self {
            Self::All => Ok(()),
            Self::Only(selected) => {
                daemon.disable_interface(IfKind::All)?;
                daemon.enable_interface(if_kinds(selected))
            }
            Self::Except(excluded) => daemon.disable_interface(if_kinds(excluded)),
        }
    }
}

/// Network interfaces to select in [`Interfaces`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Interface {
    /// The interface with this name, such as `eth0` or `wlan0`.
    Name(String),
    /// The interface that has this address, for that address's IP version only.
    Address(IpAddr),
    /// IPv4 on every interface. SHIP permits both IPv4 and IPv6 (SHIP TS 4).
    Ipv4,
    /// IPv6 on every interface.
    Ipv6,
    /// The loopback interface (`127.0.0.1` and `::1`).
    Loopback,
}

/// The `mdns-sd` selections for `interfaces`.
fn if_kinds(interfaces: &[Interface]) -> Vec<IfKind> {
    let mut kinds = Vec::with_capacity(interfaces.len());
    for interface in interfaces {
        match interface {
            Interface::Name(name) => kinds.push(IfKind::Name(name.clone())),
            Interface::Address(address) => kinds.push(IfKind::Addr(*address)),
            Interface::Ipv4 => kinds.push(IfKind::IPv4),
            Interface::Ipv6 => kinds.push(IfKind::IPv6),
            Interface::Loopback => kinds.extend([IfKind::LoopbackV4, IfKind::LoopbackV6]),
        }
    }
    kinds
}

/// The mDNS service: announces this node and browses for others. It runs in a thread
/// of its own; cloning it gives another handle to the same service.
#[derive(Clone)]
pub struct Discovery {
    daemon: ServiceDaemon,
}

impl core::fmt::Debug for Discovery {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Discovery").finish_non_exhaustive()
    }
}

impl Discovery {
    /// Starts the mDNS service on every network interface.
    ///
    /// # Errors
    ///
    /// [`DiscoveryError::Mdns`] if the mDNS sockets cannot be opened.
    pub fn new() -> Result<Self, DiscoveryError> {
        Self::with_interfaces(&Interfaces::All)
    }

    /// Starts the mDNS service on the selected network interfaces.
    ///
    /// # Errors
    ///
    /// [`DiscoveryError::Mdns`] if the mDNS sockets cannot be opened.
    pub fn with_interfaces(interfaces: &Interfaces) -> Result<Self, DiscoveryError> {
        let daemon = ServiceDaemon::new()?;
        // The daemon handles commands in order, so this applies before anything is
        // announced or browsed.
        interfaces.apply(&daemon)?;
        Ok(Self { daemon })
    }

    /// Announces this node on the network interfaces of the service.
    ///
    /// # Errors
    ///
    /// [`DiscoveryError::Txt`] for an invalid TXT record, [`DiscoveryError::Mdns`]
    /// for an invalid name or if the service is not running.
    pub fn announce(&self, announcement: &Announcement) -> Result<ServiceName, DiscoveryError> {
        let pairs = announcement.txt.to_pairs()?;
        let host = format!("{}.local.", announcement.host.trim_end_matches(".local."));
        let mut service = ServiceInfo::new(
            SERVICE_DOMAIN,
            &announcement.instance,
            &host,
            (),
            announcement.port,
            pairs.as_slice(),
        )?
        .enable_addr_auto();
        // SHIP TS 7: DNS-SD records SHOULD have a TTL of 2 minutes.
        service.set_host_ttl(RECORD_TTL)?;
        service.set_other_ttl(RECORD_TTL)?;
        let name = ServiceName(service.get_fullname().to_owned());
        self.daemon.register(service)?;
        Ok(name)
    }

    /// Announces a SHIP Pairing Service request (devZ) as `instance` on the network
    /// interfaces of the service, on the host of this node. Use a new instance name for
    /// every request (section 5.5).
    ///
    /// # Errors
    ///
    /// [`DiscoveryError::Mdns`] for an invalid name or if the service is not running.
    pub fn announce_pairing(
        &self,
        instance: &str,
        host: &str,
        port: u16,
        request: &PairingRequest,
    ) -> Result<ServiceName, DiscoveryError> {
        let pairs = request.to_pairs();
        let pairs: Vec<(&str, &str)> = pairs
            .iter()
            .map(|(key, value)| (*key, value.as_str()))
            .collect();
        let host = format!("{}.local.", host.trim_end_matches(".local."));
        let mut service =
            ServiceInfo::new(PAIRING_DOMAIN, instance, &host, (), port, pairs.as_slice())?
                .enable_addr_auto();
        service.set_host_ttl(RECORD_TTL)?;
        service.set_other_ttl(RECORD_TTL)?;
        let name = ServiceName(service.get_fullname().to_owned());
        self.daemon.register(service)?;
        Ok(name)
    }

    /// Browses for SHIP Pairing Service requests (devA).
    ///
    /// # Errors
    ///
    /// [`DiscoveryError::Mdns`] if the service is not running.
    pub fn browse_pairing(&self) -> Result<PairingBrowser, DiscoveryError> {
        Ok(PairingBrowser {
            events: self.daemon.browse(PAIRING_DOMAIN)?,
        })
    }

    /// Withdraws an announcement.
    ///
    /// # Errors
    ///
    /// [`DiscoveryError::Mdns`] if the service is not running.
    pub fn withdraw(&self, name: &ServiceName) -> Result<(), DiscoveryError> {
        // The returned channel only reports when the goodbye packets went out.
        drop(self.daemon.unregister(&name.0)?);
        Ok(())
    }

    /// Browses for SHIP nodes.
    ///
    /// # Errors
    ///
    /// [`DiscoveryError::Mdns`] if the service is not running.
    pub fn browse(&self) -> Result<Browser, DiscoveryError> {
        Ok(Browser {
            events: self.daemon.browse(SERVICE_DOMAIN)?,
        })
    }

    /// Reports when an announced name had to be changed because another node uses it:
    /// the instance name gets a suffix such as ` (2)`, the host name one such as `-2`
    /// (SHIP TS 7.1, RFC 6762 9).
    ///
    /// # Errors
    ///
    /// [`DiscoveryError::Mdns`] if the service is not running.
    pub fn renames(&self) -> Result<Renames, DiscoveryError> {
        Ok(Renames {
            events: self.daemon.monitor()?,
        })
    }

    /// Stops the mDNS service, withdrawing all announcements.
    ///
    /// # Errors
    ///
    /// [`DiscoveryError::Mdns`] if the service is not running.
    pub fn shutdown(&self) -> Result<(), DiscoveryError> {
        drop(self.daemon.shutdown()?);
        Ok(())
    }
}

/// Reports SHIP nodes appearing and disappearing.
pub struct Browser {
    events: mdns_sd::Receiver<ServiceEvent>,
}

impl core::fmt::Debug for Browser {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Browser").finish_non_exhaustive()
    }
}

impl Browser {
    /// The next change; `None` once the mDNS service stopped. Announcements without a
    /// valid SHIP TXT record are skipped (SHIP TS 7.3.2).
    pub async fn next(&mut self) -> Option<DiscoveryEvent> {
        loop {
            match self.events.recv_async().await.ok()? {
                ServiceEvent::ServiceResolved(service) => {
                    let txt = TxtRecord::from_pairs(
                        service
                            .txt_properties
                            .iter()
                            .map(|property| (property.key(), property.val_str())),
                    );
                    match txt {
                        Ok(txt) => {
                            return Some(DiscoveryEvent::Found(DiscoveredNode {
                                name: ServiceName(service.fullname.clone()),
                                host: service.host.clone(),
                                port: service.port,
                                addresses: service
                                    .addresses
                                    .iter()
                                    .map(mdns_sd::ScopedIp::to_ip_addr)
                                    .collect(),
                                txt,
                            }));
                        }
                        Err(error) => {
                            debug!(name = service.fullname, %error, "ignoring SHIP announcement");
                        }
                    }
                }
                ServiceEvent::ServiceRemoved(_, name) => {
                    return Some(DiscoveryEvent::Removed(ServiceName(name)));
                }
                ServiceEvent::SearchStarted(_)
                | ServiceEvent::ServiceFound(..)
                | ServiceEvent::SearchStopped(_)
                | _ => {}
            }
        }
    }
}

/// A change of the pairing requests on the network.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum PairingEvent {
    /// A request was announced, or its announcement changed.
    Found {
        /// Full DNS-SD name of the service instance.
        name: ServiceName,
        /// The request.
        request: PairingRequest,
    },
    /// A request was withdrawn or expired.
    Removed(ServiceName),
}

/// Reports pairing requests appearing and disappearing; see
/// [`Discovery::browse_pairing`].
pub struct PairingBrowser {
    events: mdns_sd::Receiver<ServiceEvent>,
}

impl core::fmt::Debug for PairingBrowser {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("PairingBrowser").finish_non_exhaustive()
    }
}

impl PairingBrowser {
    /// The next change; `None` once the mDNS service stopped. Announcements that are
    /// not valid requests are skipped, as section 4.2 has them ignored.
    pub async fn next(&mut self) -> Option<PairingEvent> {
        loop {
            match self.events.recv_async().await.ok()? {
                ServiceEvent::ServiceResolved(service) => {
                    let request = PairingRequest::from_pairs(
                        service
                            .txt_properties
                            .iter()
                            .map(|property| (property.key(), property.val_str())),
                    );
                    match request {
                        Ok(request) => {
                            return Some(PairingEvent::Found {
                                name: ServiceName(service.fullname.clone()),
                                request,
                            });
                        }
                        Err(error) => {
                            debug!(name = service.fullname, %error, "ignoring pairing announcement");
                        }
                    }
                }
                ServiceEvent::ServiceRemoved(_, name) => {
                    return Some(PairingEvent::Removed(ServiceName(name)));
                }
                ServiceEvent::SearchStarted(_)
                | ServiceEvent::ServiceFound(..)
                | ServiceEvent::SearchStopped(_)
                | _ => {}
            }
        }
    }
}

/// A name of this node changed to resolve a conflict.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rename {
    /// The name as announced.
    pub original: String,
    /// The name now in use.
    pub new: String,
}

/// Reports name changes of announcements; see [`Discovery::renames`].
pub struct Renames {
    events: mdns_sd::Receiver<DaemonEvent>,
}

impl core::fmt::Debug for Renames {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Renames").finish_non_exhaustive()
    }
}

impl Renames {
    /// The next name change; `None` once the mDNS service stopped.
    pub async fn next(&mut self) -> Option<Rename> {
        loop {
            if let DaemonEvent::NameChange(change) = self.events.recv_async().await.ok()? {
                return Some(Rename {
                    original: change.original,
                    new: change.new_name,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use core::time::Duration;

    use mdns_sd::{DaemonStatus, EnabledIntf, Membership};

    use super::*;

    /// The interfaces an mDNS service started with `interfaces` uses.
    fn enabled(interfaces: &Interfaces) -> Vec<EnabledIntf> {
        let discovery = Discovery::with_interfaces(interfaces).unwrap();
        let status = discovery
            .daemon
            .status()
            .unwrap()
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        discovery.shutdown().unwrap();
        let DaemonStatus::Running(state) = status else {
            panic!("mDNS is not running: {status:?}");
        };
        state.enabled_intfs().to_vec()
    }

    /// The addresses mDNS uses on `interface`.
    fn addresses(interface: &EnabledIntf) -> impl Iterator<Item = &IpAddr> {
        interface
            .ipv4()
            .into_iter()
            .chain(interface.ipv6())
            .flat_map(Membership::addrs)
    }

    /// The name of an interface of this host.
    fn some_interface() -> String {
        let all = enabled(&Interfaces::All);
        all.first().expect("no network interface").name().to_owned()
    }

    #[test]
    fn only_a_named_interface() {
        let name = some_interface();
        let only = enabled(&Interfaces::Only(vec![Interface::Name(name.clone())]));
        assert!(!only.is_empty());
        assert!(only.iter().all(|interface| interface.name() == name));
    }

    #[test]
    fn all_but_a_named_interface() {
        let name = some_interface();
        let except = enabled(&Interfaces::Except(vec![Interface::Name(name.clone())]));
        assert!(except.iter().all(|interface| interface.name() != name));
    }

    #[test]
    fn only_an_address() {
        let localhost = IpAddr::from([127, 0, 0, 1]);
        let only = enabled(&Interfaces::Only(vec![Interface::Address(localhost)]));
        assert!(!only.is_empty());
        assert!(only.iter().all(|interface| interface.ipv6().is_none()));
        assert!(only.iter().all(|interface| {
            interface
                .ipv4()
                .is_some_and(|membership| membership.addrs().contains(&localhost))
        }));
    }

    #[test]
    fn only_ipv4() {
        let only = enabled(&Interfaces::Only(vec![Interface::Ipv4]));
        // Every host has 127.0.0.1.
        assert!(!only.is_empty());
        assert!(only.iter().flat_map(addresses).all(IpAddr::is_ipv4));
    }

    #[test]
    fn all_but_ipv6() {
        let except = enabled(&Interfaces::Except(vec![Interface::Ipv6]));
        assert!(!except.is_empty());
        assert!(except.iter().flat_map(addresses).all(IpAddr::is_ipv4));
    }

    #[test]
    fn only_loopback() {
        let only = enabled(&Interfaces::Only(vec![Interface::Loopback]));
        assert!(!only.is_empty());
        assert!(only.iter().flat_map(addresses).all(IpAddr::is_loopback));
    }

    #[test]
    fn only_nothing() {
        assert!(enabled(&Interfaces::Only(Vec::new())).is_empty());
    }
}
