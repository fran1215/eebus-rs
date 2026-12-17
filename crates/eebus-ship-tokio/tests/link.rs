//! Two nodes connect over TCP on localhost: TLS 1.2, WebSocket and SHIP up to data
//! exchange.
#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test helpers panic to fail the test"
)]

use core::net::SocketAddr;
use core::pin::Pin;

use eebus_ship::connection::{CloseReason, Config, Event, Restrictions};
use eebus_ship::model::ConnectionCloseReason;
use eebus_ship::{PROTOCOL_ID_SPINE, Role};
use eebus_ship_tokio::openssl::ssl::{
    Error as SslError, Ssl, SslCipherRef, SslContext, SslMethod, SslVerifyMode, SslVersion,
};
use eebus_ship_tokio::{
    Identity, PendingConnection, ShipConnection, ShipConnector, ShipListener, TransportError,
};
use serde_json::json;
use tokio::net::TcpStream;
use tokio_openssl::SslStream;

struct Node {
    identity: Identity,
    listener: ShipListener,
}

impl Node {
    async fn new() -> Self {
        let identity = Identity::generate("test node").unwrap();
        let listener = ShipListener::bind("127.0.0.1:0", &identity).await.unwrap();
        Self { identity, listener }
    }

    fn address(&self) -> SocketAddr {
        self.listener.local_addr().unwrap()
    }
}

/// Connects `client` to `server`; returns the client's and the server's side.
async fn connect(client: &Node, server: &Node) -> (PendingConnection, PendingConnection) {
    let connector = ShipConnector::new(&client.identity).unwrap();
    let (client_side, server_side) = tokio::join!(
        connector.connect(server.address(), "localhost", "/ship/"),
        async { server.listener.accept().await.unwrap().handshake().await }
    );
    (client_side.unwrap(), server_side.unwrap())
}

fn config(trusted: bool) -> Config {
    let mut config = Config::new("TEST-NODE");
    config.trusted = trusted;
    config
}

async fn next(connection: &mut ShipConnection) -> Event {
    connection.next_event().await.expect("connection closed")
}

#[tokio::test]
async fn nodes_exchange_data() {
    let (a, b) = (Node::new().await, Node::new().await);
    let (client, server) = connect(&a, &b).await;

    // Each side sees the other's SKI, proven by TLS; the AEAD suite is preferred.
    assert_eq!(client.peer_ski(), b.identity.ski());
    assert_eq!(server.peer_ski(), a.identity.ski());
    assert_eq!(client.role(), Role::Client);
    assert_eq!(server.role(), Role::Server);
    assert_eq!(client.cipher_suite(), Some("ECDHE-ECDSA-AES128-GCM-SHA256"));

    let mut client = client.start(config(true));
    let mut server = server.start(config(true));
    let ready = Event::DataExchangeReady(Restrictions::default());
    assert_eq!(next(&mut client).await, ready);
    assert_eq!(next(&mut server).await, ready);

    // A payload larger than one TLS record (1024 bytes) in each direction.
    let payload = json!({"datagram": [{"header": []}, {"payload": "x".repeat(5000)}]});
    client
        .sender()
        .send_data(PROTOCOL_ID_SPINE, payload.clone())
        .await
        .unwrap();
    let Event::Data(data) = next(&mut server).await else {
        panic!("expected data");
    };
    assert_eq!(data.payload, payload);
    server
        .sender()
        .send_data(PROTOCOL_ID_SPINE, json!({"datagram": []}))
        .await
        .unwrap();
    assert!(matches!(next(&mut client).await, Event::Data(_)));

    client
        .sender()
        .close(ConnectionCloseReason::Unspecific)
        .await
        .unwrap();
    let closed = |local| {
        Event::Closed(CloseReason::Terminated {
            reason: ConnectionCloseReason::Unspecific,
            local,
        })
    };
    assert_eq!(next(&mut client).await, closed(true));
    assert_eq!(next(&mut server).await, closed(false));
    assert_eq!(client.next_event().await, None);
}

#[tokio::test]
async fn untrusted_peer_waits_until_trusted() {
    let (a, b) = (Node::new().await, Node::new().await);
    let (client, server) = connect(&a, &b).await;
    let mut client = client.start(config(true));
    // The server does not know the client's SKI yet, e.g. it asks the user first.
    let mut server = server.start(config(false));

    server.sender().trust().await.unwrap();
    let ready = Event::DataExchangeReady(Restrictions::default());
    assert_eq!(next(&mut client).await, ready);
    assert_eq!(next(&mut server).await, ready);
}

/// A TLS client with the given cipher suites and, optionally, a certificate.
async fn tls_client(
    server: SocketAddr,
    ciphers: &str,
    identity: Option<&Identity>,
) -> Result<SslStream<TcpStream>, SslError> {
    let mut context = SslContext::builder(SslMethod::tls_client()).unwrap();
    context
        .set_max_proto_version(Some(SslVersion::TLS1_2))
        .unwrap();
    context.set_cipher_list(ciphers).unwrap();
    context.set_verify(SslVerifyMode::NONE);
    if let Some(identity) = identity {
        context.set_certificate(identity.certificate()).unwrap();
        context.set_private_key(identity.private_key()).unwrap();
    }
    let ssl = Ssl::new(&context.build()).unwrap();
    let tcp = TcpStream::connect(server).await.unwrap();
    let mut stream = SslStream::new(ssl, tcp).unwrap();
    // In TLS 1.2 the server's Finished message comes after it checked the client's
    // certificate, so a rejection makes the handshake fail here.
    Pin::new(&mut stream).connect().await?;
    Ok(stream)
}

#[tokio::test]
async fn mandatory_cbc_suite_is_supported() {
    let (a, b) = (Node::new().await, Node::new().await);
    let address = b.address();
    let server = tokio::spawn(async move {
        let incoming = b.listener.accept().await.unwrap();
        // The client below does not speak WebSocket, so only TLS can succeed.
        drop(incoming.handshake().await);
    });
    let stream = tls_client(address, "ECDHE-ECDSA-AES128-SHA256", Some(&a.identity))
        .await
        .unwrap();
    assert_eq!(
        stream.ssl().current_cipher().map(SslCipherRef::name),
        Some("ECDHE-ECDSA-AES128-SHA256")
    );
    drop(stream);
    server.await.unwrap();
}

#[tokio::test]
async fn clients_without_certificate_are_rejected() {
    let node = Node::new().await;
    let address = node.address();
    let server =
        tokio::spawn(async move { node.listener.accept().await.unwrap().handshake().await });
    let client = tls_client(address, "ECDHE-ECDSA-AES128-GCM-SHA256", None).await;
    assert!(
        client.is_err(),
        "the server must require a client certificate"
    );
    assert!(matches!(server.await.unwrap(), Err(TransportError::Tls(_))));
}

#[tokio::test]
async fn outgoing_tls_sessions_are_resumed() {
    let (a, b) = (Node::new().await, Node::new().await);
    let connector = ShipConnector::new(&a.identity).unwrap();
    for resumed in [false, true] {
        let (client, server) = tokio::join!(
            connector.connect(b.address(), "localhost", "/ship/"),
            async { b.listener.accept().await.unwrap().handshake().await }
        );
        let (client, server) = (client.unwrap(), server.unwrap());
        assert_eq!(client.session_reused(), resumed);
        assert_eq!(server.session_reused(), resumed);
        // A resumed session still proves who the peers are.
        assert_eq!(client.peer_ski(), b.identity.ski());
        assert_eq!(server.peer_ski(), a.identity.ski());

        // Only sessions of properly closed connections can be resumed (RFC 5246,
        // 7.2.1), so end this one the regular way.
        let mut client = client.start(config(true));
        let mut server = server.start(config(true));
        next(&mut client).await;
        next(&mut server).await;
        client
            .sender()
            .close(ConnectionCloseReason::Unspecific)
            .await
            .unwrap();
        while client.next_event().await.is_some() {}
        while server.next_event().await.is_some() {}
    }
}
