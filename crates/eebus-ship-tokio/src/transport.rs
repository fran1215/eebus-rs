//! Accepting and opening SHIP connections: TCP, TLS 1.2 and the WebSocket handshake.

use alloc::sync::Arc;
use core::net::{IpAddr, SocketAddr};
use core::pin::Pin;
use core::time::Duration;
use std::io;

use eebus_ship::connection::Config;
use eebus_ship::pairing::Fingerprint;
use eebus_ship::{Role, Ski};
use openssl::error::ErrorStack;
use openssl::ssl::{self, Ssl, SslCipherRef, SslContext};
use tokio::net::{TcpListener, TcpStream, ToSocketAddrs};
use tokio_openssl::SslStream;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite;

use crate::driver::{self, ShipConnection};
use crate::tls::{self, ClientTls, LimitedWrites};
use crate::{Identity, IdentityError, fingerprint_of, ski_of, websocket};

/// Time allowed for the TLS and WebSocket handshakes together.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// SHIP TS 8.3: establishing a TCP connection takes at most about 10 s.
const TCP_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

type TlsStream = LimitedWrites<SslStream<TcpStream>>;

/// Error establishing a SHIP connection.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum TransportError {
    /// A socket operation failed.
    #[error("I/O error")]
    Io(#[from] io::Error),
    /// The TLS context or session could not be set up.
    #[error("TLS setup failed")]
    TlsSetup(#[from] ErrorStack),
    /// The TLS handshake failed.
    #[error("TLS handshake failed")]
    Tls(#[source] ssl::Error),
    /// The peer's certificate is missing or unusable (SHIP requires ECDSA P-256).
    #[error("unusable peer certificate")]
    PeerCertificate(#[source] Option<IdentityError>),
    /// The WebSocket handshake failed, e.g. the peer does not speak the `ship`
    /// subprotocol.
    #[error("WebSocket handshake failed")]
    WebSocket(#[from] tungstenite::Error),
    /// The handshakes did not complete within 10 s.
    #[error("handshake timed out")]
    Timeout,
}

/// Accepts incoming SHIP connections.
#[derive(Debug)]
pub struct ShipListener {
    listener: TcpListener,
    tls: SslContext,
}

impl ShipListener {
    /// Listens on `address`; port 0 picks a free port (see
    /// [`ShipListener::local_addr`]).
    ///
    /// # Errors
    ///
    /// [`TransportError::Io`] if the address cannot be bound,
    /// [`TransportError::TlsSetup`] if the identity cannot be used for TLS.
    pub async fn bind(
        address: impl ToSocketAddrs,
        identity: &Identity,
    ) -> Result<Self, TransportError> {
        Ok(Self {
            tls: tls::context(identity)?,
            listener: TcpListener::bind(address).await?,
        })
    }

    /// The address the listener is bound to.
    ///
    /// # Errors
    ///
    /// As [`TcpListener::local_addr`].
    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    /// Waits for the next TCP connection. Complete it with [`Incoming::handshake`],
    /// preferably in its own task so that a slow peer does not hold up the others.
    ///
    /// # Errors
    ///
    /// As [`TcpListener::accept`].
    pub async fn accept(&self) -> io::Result<Incoming> {
        let (stream, peer_addr) = self.listener.accept().await?;
        Ok(Incoming {
            stream,
            peer_addr,
            tls: self.tls.clone(),
        })
    }
}

/// An accepted TCP connection whose TLS and WebSocket handshakes are still to come.
#[derive(Debug)]
pub struct Incoming {
    stream: TcpStream,
    peer_addr: SocketAddr,
    tls: SslContext,
}

impl Incoming {
    /// Address of the peer.
    #[must_use]
    pub const fn peer_addr(&self) -> SocketAddr {
        self.peer_addr
    }

    /// Runs the TLS and WebSocket handshakes as server.
    ///
    /// # Errors
    ///
    /// Any [`TransportError`] but [`TransportError::Io`] from binding.
    pub async fn handshake(self) -> Result<PendingConnection, TransportError> {
        let ssl = Ssl::new(&self.tls)?;
        with_timeout(async {
            let (stream, (peer_ski, peer_fingerprint)) =
                tls_handshake(self.stream, ssl, Role::Server).await?;
            let websocket = websocket::accept(stream).await?;
            Ok(PendingConnection {
                websocket,
                role: Role::Server,
                peer_ski,
                peer_fingerprint,
                peer_addr: self.peer_addr,
            })
        })
        .await
    }
}

/// Opens SHIP connections to other nodes. Clones share the TLS sessions kept for
/// resumption (SHIP TS 9.6).
#[derive(Debug, Clone)]
pub struct ShipConnector {
    tls: Arc<ClientTls>,
}

impl ShipConnector {
    /// A connector that authenticates with `identity`.
    ///
    /// # Errors
    ///
    /// [`TransportError::TlsSetup`] if the identity cannot be used for TLS.
    pub fn new(identity: &Identity) -> Result<Self, TransportError> {
        Ok(Self {
            tls: Arc::new(ClientTls::new(identity)?),
        })
    }

    /// Connects to the SHIP node at `address`, usually found with
    /// [`Discovery`](crate::Discovery): `host` is its mDNS host name (sent as TLS
    /// server name, SHIP TS 9.4) and `path` the `path` of its TXT record.
    ///
    /// Check [`PendingConnection::peer_ski`] before starting SHIP: whoever answers at
    /// the address may be a different node than expected. A previous TLS session with
    /// the same host and address is resumed if the peer still knows it.
    ///
    /// # Errors
    ///
    /// [`TransportError::Io`] if the TCP connection fails, [`TransportError::Timeout`]
    /// if it takes longer than 10 s (SHIP TS 8.3), any other [`TransportError`] if a
    /// handshake fails.
    pub async fn connect(
        &self,
        address: SocketAddr,
        host: &str,
        path: &str,
    ) -> Result<PendingConnection, TransportError> {
        let host = host.trim_end_matches('.');
        let peer = format!("{host}|{address}");
        let mut ssl = self.tls.ssl(&peer)?;
        if !host.is_empty() && host.parse::<IpAddr>().is_err() {
            ssl.set_hostname(host)?;
        }
        let uri = websocket_uri(address, host, path);
        let stream = tokio::time::timeout(TCP_CONNECT_TIMEOUT, TcpStream::connect(address))
            .await
            .map_err(|_| TransportError::Timeout)??;
        with_timeout(async {
            let (stream, (peer_ski, peer_fingerprint)) =
                tls_handshake(stream, ssl, Role::Client).await?;
            self.tls.remember(peer, stream.get_ref().ssl());
            let websocket = websocket::connect(stream, &uri).await?;
            Ok(PendingConnection {
                websocket,
                role: Role::Client,
                peer_ski,
                peer_fingerprint,
                peer_addr: address,
            })
        })
        .await
    }
}

/// `wss://host:port/path`, with the address as host if no host name is known.
fn websocket_uri(address: SocketAddr, host: &str, path: &str) -> String {
    let path = if path.starts_with('/') {
        path.to_owned()
    } else {
        format!("/{path}")
    };
    let port = address.port();
    match (host, address.ip()) {
        ("", IpAddr::V6(ip)) => format!("wss://[{ip}]:{port}{path}"),
        ("", ip) => format!("wss://{ip}:{port}{path}"),
        (host, _) => format!("wss://{host}:{port}{path}"),
    }
}

async fn with_timeout<T>(
    handshake: impl Future<Output = Result<T, TransportError>>,
) -> Result<T, TransportError> {
    tokio::time::timeout(HANDSHAKE_TIMEOUT, handshake)
        .await
        .map_err(|_| TransportError::Timeout)?
}

/// The TLS handshake; returns the stream and the peer's SKI and certificate
/// fingerprint.
async fn tls_handshake(
    stream: TcpStream,
    ssl: Ssl,
    role: Role,
) -> Result<(TlsStream, (Ski, Fingerprint)), TransportError> {
    stream.set_nodelay(true)?;
    let mut stream = SslStream::new(ssl, stream)?;
    match role {
        Role::Server => Pin::new(&mut stream).accept().await,
        Role::Client => Pin::new(&mut stream).connect().await,
    }
    .map_err(TransportError::Tls)?;
    let certificate = stream
        .ssl()
        .peer_certificate()
        .ok_or(TransportError::PeerCertificate(None))?;
    let peer_ski =
        ski_of(&certificate).map_err(|error| TransportError::PeerCertificate(Some(error)))?;
    let fingerprint = fingerprint_of(&certificate)
        .map_err(|error| TransportError::PeerCertificate(Some(error)))?;
    Ok((LimitedWrites::new(stream), (peer_ski, fingerprint)))
}

/// A connection whose TLS and WebSocket handshakes are complete; SHIP has not started.
///
/// The peer's SKI is known now, so the application can choose the SHIP
/// [`Config`] for this peer (is it trusted? does it need this node's PIN?) and
/// [`start`](PendingConnection::start) the connection, or drop it.
#[derive(Debug)]
pub struct PendingConnection {
    websocket: WebSocketStream<TlsStream>,
    role: Role,
    peer_ski: Ski,
    peer_fingerprint: Fingerprint,
    peer_addr: SocketAddr,
}

impl PendingConnection {
    /// Role of this node on the connection.
    #[must_use]
    pub const fn role(&self) -> Role {
        self.role
    }

    /// SKI of the peer, proven by the TLS handshake.
    #[must_use]
    pub const fn peer_ski(&self) -> Ski {
        self.peer_ski
    }

    /// SHA-256 fingerprint of the peer's certificate (SHIP Pairing Service).
    #[must_use]
    pub const fn peer_fingerprint(&self) -> Fingerprint {
        self.peer_fingerprint
    }

    /// Address of the peer.
    #[must_use]
    pub const fn peer_addr(&self) -> SocketAddr {
        self.peer_addr
    }

    /// Whether the TLS session of a previous connection was resumed (SHIP TS 9.6).
    #[must_use]
    pub fn session_reused(&self) -> bool {
        self.websocket.get_ref().get_ref().ssl().session_reused()
    }

    /// Name of the negotiated TLS cipher suite, e.g. `ECDHE-ECDSA-AES128-GCM-SHA256`.
    #[must_use]
    pub fn cipher_suite(&self) -> Option<&'static str> {
        self.websocket
            .get_ref()
            .get_ref()
            .ssl()
            .current_cipher()
            .map(SslCipherRef::name)
    }

    /// Starts SHIP with the configuration chosen for this peer, in a new task.
    ///
    /// # Panics
    ///
    /// Outside a tokio runtime.
    #[must_use]
    pub fn start(self, config: Config) -> ShipConnection {
        driver::spawn(
            self.websocket,
            self.role,
            config,
            self.peer_ski,
            self.peer_addr,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn websocket_uris() {
        let v4: SocketAddr = "192.168.1.2:4711".parse().unwrap();
        let v6: SocketAddr = "[fe80::1]:4711".parse().unwrap();
        assert_eq!(
            websocket_uri(v4, "node.local", "/ship/"),
            "wss://node.local:4711/ship/"
        );
        assert_eq!(websocket_uri(v4, "", "ship"), "wss://192.168.1.2:4711/ship");
        assert_eq!(websocket_uri(v6, "", "/"), "wss://[fe80::1]:4711/");
    }
}
