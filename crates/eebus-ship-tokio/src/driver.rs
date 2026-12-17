//! Runs a sans-IO [`Connection`] over a WebSocket in a tokio task.

use core::fmt::Display;
use core::net::SocketAddr;
use core::ops::ControlFlow;
use core::time::Duration;

use eebus_ship::connection::{CommandError, Config, Event, Output};
use eebus_ship::model::ConnectionCloseReason;
use eebus_ship::{Connection, NodePin, Role, Ski};
use futures_util::{SinkExt as _, StreamExt as _};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt as _};
use tokio::sync::{mpsc, oneshot};
use tokio::time::{Instant, sleep_until, timeout};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::{Bytes, Error as WsError, Message};
use tracing::debug;

/// SHIP TS 10.4: no more than one ping per 50 s on a connection.
const PING_INTERVAL: Duration = Duration::from_secs(50);
/// SHIP TS 10.4: the pong is due within 10 s.
const PONG_TIMEOUT: Duration = Duration::from_secs(10);
/// A peer that takes no frame for this long is gone, like one that misses a pong.
const WRITE_TIMEOUT: Duration = PONG_TIMEOUT;
/// Capacity of the command and event channels.
const CHANNEL_CAPACITY: usize = 64;

/// Error of a request to a SHIP connection.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum RequestError {
    /// The connection rejected the command in its current state.
    #[error(transparent)]
    Command(#[from] CommandError),
    /// The connection is closed.
    #[error("the SHIP connection is closed")]
    Closed,
}

#[derive(Debug)]
enum Command {
    Trust,
    Close(ConnectionCloseReason),
    SendData {
        protocol_id: String,
        payload: serde_json::Value,
        reply: oneshot::Sender<Result<(), CommandError>>,
    },
    RequestAccessMethods(oneshot::Sender<Result<(), CommandError>>),
    SendPin {
        pin: NodePin,
        reply: oneshot::Sender<Result<(), CommandError>>,
    },
    /// Ping the peer now; a missing pong closes the connection.
    Ping,
}

/// Sends commands to a running SHIP connection. Cheap to clone, so several tasks can
/// use the connection at once.
#[derive(Debug, Clone)]
pub struct ShipSender {
    commands: mpsc::Sender<Command>,
}

impl ShipSender {
    async fn command(&self, command: Command) -> Result<(), RequestError> {
        self.commands
            .send(command)
            .await
            .map_err(|_| RequestError::Closed)
    }

    async fn request(
        &self,
        command: impl FnOnce(oneshot::Sender<Result<(), CommandError>>) -> Command,
    ) -> Result<(), RequestError> {
        let (reply, result) = oneshot::channel();
        self.command(command(reply)).await?;
        Ok(result.await.map_err(|_| RequestError::Closed)??)
    }

    /// The peer is now trusted, e.g. the user verified its SKI; see
    /// [`Connection::trust`].
    ///
    /// # Errors
    ///
    /// [`RequestError::Closed`] if the connection is closed.
    pub async fn trust(&self) -> Result<(), RequestError> {
        self.command(Command::Trust).await
    }

    /// Ends the connection; see [`Connection::close`].
    ///
    /// # Errors
    ///
    /// [`RequestError::Closed`] if the connection is already closed.
    pub async fn close(&self, reason: ConnectionCloseReason) -> Result<(), RequestError> {
        self.command(Command::Close(reason)).await
    }

    /// Sends application data, e.g. a SPINE datagram; see [`Connection::send_data`].
    ///
    /// # Errors
    ///
    /// [`RequestError::Command`] before data exchange is enabled,
    /// [`RequestError::Closed`] if the connection is closed.
    pub async fn send_data(
        &self,
        protocol_id: impl Into<String>,
        payload: serde_json::Value,
    ) -> Result<(), RequestError> {
        let protocol_id = protocol_id.into();
        self.request(|reply| Command::SendData {
            protocol_id,
            payload,
            reply,
        })
        .await
    }

    /// Asks the peer for its access methods; see
    /// [`Connection::request_access_methods`].
    ///
    /// # Errors
    ///
    /// As [`ShipSender::send_data`].
    pub async fn request_access_methods(&self) -> Result<(), RequestError> {
        self.request(Command::RequestAccessMethods).await
    }

    /// Pings the peer now (SHIP TS 12.2.2); a missing pong closes the connection.
    pub(crate) async fn ping(&self) -> Result<(), RequestError> {
        self.command(Command::Ping).await
    }

    /// A handle that does not keep the connection open.
    pub(crate) fn downgrade(&self) -> WeakShipSender {
        WeakShipSender {
            commands: self.commands.downgrade(),
        }
    }

    /// Sends the PIN the peer expects; see [`Connection::send_pin`].
    ///
    /// # Errors
    ///
    /// [`RequestError::Command`] if the peer does not expect a PIN,
    /// [`RequestError::Closed`] if the connection is closed.
    pub async fn send_pin(&self, pin: NodePin) -> Result<(), RequestError> {
        self.request(|reply| Command::SendPin { pin, reply }).await
    }
}

/// A [`ShipSender`] that does not keep the connection open, so dropping the
/// [`ShipConnection`] and every [`ShipSender`] still closes it.
#[derive(Debug, Clone)]
pub(crate) struct WeakShipSender {
    commands: mpsc::WeakSender<Command>,
}

impl WeakShipSender {
    /// The sender, unless the connection is closed or nobody holds it any more.
    pub(crate) fn upgrade(&self) -> Option<ShipSender> {
        self.commands
            .upgrade()
            .map(|commands| ShipSender { commands })
    }
}

/// A SHIP connection, run by a background task from the end of the WebSocket handshake
/// until [`Event::Closed`].
///
/// Read its events with [`ShipConnection::next_event`] and send commands through
/// [`ShipConnection::sender`]. Keep reading events: the connection waits while the
/// event queue is full. Dropping the connection and all its senders closes it.
#[derive(Debug)]
pub struct ShipConnection {
    sender: ShipSender,
    events: mpsc::Receiver<Event>,
    role: Role,
    peer_ski: Ski,
    peer_addr: SocketAddr,
}

impl ShipConnection {
    /// The next event; `None` after [`Event::Closed`].
    pub async fn next_event(&mut self) -> Option<Event> {
        self.events.recv().await
    }

    /// Sends commands to this connection.
    #[must_use]
    pub const fn sender(&self) -> &ShipSender {
        &self.sender
    }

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

    /// Address of the peer.
    #[must_use]
    pub const fn peer_addr(&self) -> SocketAddr {
        self.peer_addr
    }

    /// Hands out the events of the connection: the connection delivers `events`
    /// instead, and the original event queue is returned.
    pub(crate) fn redirect(
        mut self,
        events: mpsc::Receiver<Event>,
    ) -> (Self, mpsc::Receiver<Event>) {
        let original = core::mem::replace(&mut self.events, events);
        (self, original)
    }
}

/// Starts SHIP on an established WebSocket in a new task.
pub(crate) fn spawn<S>(
    websocket: WebSocketStream<S>,
    role: Role,
    config: Config,
    peer_ski: Ski,
    peer_addr: SocketAddr,
) -> ShipConnection
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (command_tx, commands) = mpsc::channel(CHANNEL_CAPACITY);
    let (events, event_rx) = mpsc::channel(CHANNEL_CAPACITY);
    let now = Instant::now();
    let driver = Driver {
        connection: Connection::new(role, config, now.into_std()),
        websocket,
        commands,
        commands_open: true,
        writable: true,
        events,
        next_ping: now + PING_INTERVAL,
        pong_due: None,
    };
    tokio::spawn(driver.run());
    ShipConnection {
        sender: ShipSender {
            commands: command_tx,
        },
        events: event_rx,
        role,
        peer_ski,
        peer_addr,
    }
}

struct Driver<S> {
    connection: Connection,
    websocket: WebSocketStream<S>,
    commands: mpsc::Receiver<Command>,
    commands_open: bool,
    /// No write to the peer failed or timed out yet.
    writable: bool,
    events: mpsc::Sender<Event>,
    next_ping: Instant,
    pong_due: Option<Instant>,
}

impl<S: AsyncRead + AsyncWrite + Unpin> Driver<S> {
    async fn run(mut self) {
        loop {
            if self.flush().await.is_break() {
                return;
            }
            let timeout = self.connection.poll_timeout().map(Instant::from_std);
            let keepalive = self.pong_due.unwrap_or(self.next_ping);
            tokio::select! {
                frame = self.websocket.next() => self.frame(frame).await,
                command = self.commands.recv(), if self.commands_open => self.command(command),
                () = sleep_until_some(timeout) => self.connection.handle_timeout(now()),
                () = sleep_until(keepalive) => self.keepalive().await,
            }
        }
    }

    /// Sends the queued messages and passes on the queued events. Breaks after
    /// [`Event::Closed`], having closed the WebSocket.
    async fn flush(&mut self) -> ControlFlow<()> {
        while let Some(output) = self.connection.poll_output() {
            match output {
                Output::Send(message) if self.writable => {
                    let frame = Message::Binary(message.encode().into());
                    if !bounded(self.websocket.send(frame), "sending a SHIP message").await {
                        self.writable = false;
                        self.connection.handle_transport_closed();
                    }
                }
                // The transport failed: the connection is closing anyway.
                Output::Send(_) => {}
                Output::Event(event) => {
                    let closed = matches!(event, Event::Closed(_));
                    if self.events.send(event).await.is_err() {
                        debug!("the application no longer reads SHIP events");
                    }
                    if closed {
                        if self.writable {
                            bounded(self.websocket.close(None), "closing the WebSocket").await;
                            // The WebSocket leaves its transport open; shutting it down
                            // ends TLS with close_notify, so the session can be resumed
                            // later (SHIP TS 9.6, RFC 5246 7.2.1).
                            bounded(
                                self.websocket.get_mut().shutdown(),
                                "shutting down the transport",
                            )
                            .await;
                        }
                        return ControlFlow::Break(());
                    }
                }
            }
        }
        ControlFlow::Continue(())
    }

    async fn frame(&mut self, frame: Option<Result<Message, WsError>>) {
        match frame {
            Some(Ok(Message::Binary(data))) => self.connection.handle_frame(&data, now()),
            Some(Ok(Message::Pong(_))) => self.pong_due = None,
            // Pings are answered by tungstenite; raw frames are not produced by reads.
            Some(Ok(Message::Ping(_) | Message::Frame(_))) => {}
            // SHIP TS 10.3: data frames must be binary.
            Some(Ok(Message::Text(_))) => {
                self.abort(CloseCode::Unsupported, "SHIP uses binary frames only")
                    .await;
            }
            Some(Ok(Message::Close(_))) | None => self.connection.handle_transport_closed(),
            Some(Err(error)) => {
                debug!(%error, "WebSocket error");
                if matches!(error, WsError::Protocol(_)) {
                    // SHIP TS 10.3: e.g. a reserved opcode.
                    self.abort(CloseCode::Protocol, "WebSocket protocol error")
                        .await;
                } else {
                    self.connection.handle_transport_closed();
                }
            }
        }
    }

    /// Closes the WebSocket with `code` and ends the SHIP connection.
    async fn abort(&mut self, code: CloseCode, reason: &'static str) {
        let frame = CloseFrame {
            code,
            reason: reason.into(),
        };
        if !bounded(self.websocket.close(Some(frame)), "closing the WebSocket").await {
            self.writable = false;
        }
        self.connection.handle_transport_closed();
    }

    fn command(&mut self, command: Option<Command>) {
        let now = now();
        let Some(command) = command else {
            // Every sender is gone: nobody can use the connection any more.
            self.commands_open = false;
            return self
                .connection
                .close(ConnectionCloseReason::Unspecific, now);
        };
        match command {
            Command::Trust => self.connection.trust(now),
            Command::Close(reason) => self.connection.close(reason, now),
            Command::SendData {
                protocol_id,
                payload,
                reply,
            } => {
                // The requester may have given up waiting; nothing to do then.
                let _ = reply.send(self.connection.send_data(protocol_id, payload));
            }
            Command::RequestAccessMethods(reply) => {
                let _ = reply.send(self.connection.request_access_methods());
            }
            Command::SendPin { pin, reply } => {
                let _ = reply.send(self.connection.send_pin(&pin, now));
            }
            Command::Ping => {
                if self.pong_due.is_none() {
                    self.next_ping = Instant::now();
                }
            }
        }
    }

    /// SHIP TS 10.4: pings the peer every 50 s and gives up if the pong does not
    /// arrive within 10 s.
    async fn keepalive(&mut self) {
        let now = Instant::now();
        if self.pong_due.is_some_and(|due| due <= now) {
            debug!("no WebSocket pong in time");
            return self.connection.handle_transport_closed();
        }
        if self.next_ping <= now {
            let ping = self.websocket.send(Message::Ping(Bytes::new()));
            if !bounded(ping, "sending a WebSocket ping").await {
                self.writable = false;
                return self.connection.handle_transport_closed();
            }
            self.next_ping = now + PING_INTERVAL;
            self.pong_due = Some(now + PONG_TIMEOUT);
        }
    }
}

/// Runs a write to the peer, giving up after [`WRITE_TIMEOUT`]: a peer that stops
/// reading must not stall the connection. Whether it succeeded.
async fn bounded<E: Display>(write: impl Future<Output = Result<(), E>>, what: &str) -> bool {
    match timeout(WRITE_TIMEOUT, write).await {
        Ok(Ok(())) => true,
        Ok(Err(error)) => {
            debug!(%error, "{what} failed");
            false
        }
        Err(_) => {
            debug!("{what} timed out: the peer takes no data");
            false
        }
    }
}

fn now() -> std::time::Instant {
    Instant::now().into_std()
}

pub(crate) async fn sleep_until_some(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => sleep_until(deadline).await,
        None => core::future::pending().await,
    }
}

#[cfg(test)]
mod tests {
    use eebus_ship::connection::{CloseReason, Restrictions};
    use tokio::io::{DuplexStream, duplex};
    use tokio_tungstenite::tungstenite::protocol::Role as WsRole;

    use super::*;

    const SKI: Ski = Ski::from_bytes([7; 20]);

    fn config() -> Config {
        let mut config = Config::new("TEST-NODE");
        config.trusted = true;
        config
    }

    async fn websockets() -> (WebSocketStream<DuplexStream>, WebSocketStream<DuplexStream>) {
        let (client, server) = duplex(64 * 1024);
        tokio::join!(
            WebSocketStream::from_raw_socket(client, WsRole::Client, None),
            WebSocketStream::from_raw_socket(server, WsRole::Server, None)
        )
    }

    fn start(websocket: WebSocketStream<DuplexStream>, role: Role) -> ShipConnection {
        spawn(
            websocket,
            role,
            config(),
            SKI,
            "127.0.0.1:4711".parse().unwrap(),
        )
    }

    async fn until_ready(connection: &mut ShipConnection) {
        while let Some(event) = connection.next_event().await {
            if event == Event::DataExchangeReady(Restrictions::default()) {
                return;
            }
        }
        panic!("closed before data exchange");
    }

    #[tokio::test(start_paused = true)]
    async fn pings_keep_an_idle_connection_alive() {
        let (client, server) = websockets().await;
        let (mut client, mut server) = (start(client, Role::Client), start(server, Role::Server));
        until_ready(&mut client).await;
        until_ready(&mut server).await;

        // Many ping intervals pass without SHIP traffic; the pongs keep it open.
        tokio::time::sleep(Duration::from_secs(600)).await;
        client
            .sender()
            .send_data("ee1.0", serde_json::json!({}))
            .await
            .unwrap();
        assert!(matches!(server.next_event().await, Some(Event::Data(_))));
    }

    #[tokio::test]
    async fn text_frames_close_the_connection_with_1003() {
        let (mut peer, server) = websockets().await;
        let mut server = start(server, Role::Server);
        peer.send(Message::Text("{}".into())).await.unwrap();

        assert_eq!(
            server.next_event().await,
            Some(Event::Closed(CloseReason::TransportClosed))
        );
        assert_eq!(server.next_event().await, None);
        let close = loop {
            match peer.next().await {
                Some(Ok(Message::Close(frame))) => break frame,
                Some(Ok(_)) => {}
                other => panic!("expected a close frame, got {other:?}"),
            }
        };
        assert_eq!(close.map(|frame| frame.code), Some(CloseCode::Unsupported));
    }

    /// A peer that neither sends nor takes any data.
    struct Stuck;

    impl AsyncRead for Stuck {
        fn poll_read(
            self: core::pin::Pin<&mut Self>,
            _: &mut core::task::Context<'_>,
            _: &mut tokio::io::ReadBuf<'_>,
        ) -> core::task::Poll<std::io::Result<()>> {
            core::task::Poll::Pending
        }
    }

    impl AsyncWrite for Stuck {
        fn poll_write(
            self: core::pin::Pin<&mut Self>,
            _: &mut core::task::Context<'_>,
            _: &[u8],
        ) -> core::task::Poll<std::io::Result<usize>> {
            core::task::Poll::Pending
        }

        fn poll_flush(
            self: core::pin::Pin<&mut Self>,
            _: &mut core::task::Context<'_>,
        ) -> core::task::Poll<std::io::Result<()>> {
            core::task::Poll::Pending
        }

        fn poll_shutdown(
            self: core::pin::Pin<&mut Self>,
            _: &mut core::task::Context<'_>,
        ) -> core::task::Poll<std::io::Result<()>> {
            core::task::Poll::Pending
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_peer_that_takes_no_data_is_closed() {
        let websocket = WebSocketStream::from_raw_socket(Stuck, WsRole::Client, None).await;
        let started = Instant::now();
        // The client's first message, the CMI, never leaves.
        let mut client = spawn(
            websocket,
            Role::Client,
            config(),
            SKI,
            "127.0.0.1:4711".parse().unwrap(),
        );
        assert_eq!(
            client.next_event().await,
            Some(Event::Closed(CloseReason::TransportClosed))
        );
        assert_eq!(started.elapsed(), WRITE_TIMEOUT);
    }

    #[tokio::test]
    async fn dropping_the_connection_closes_it() {
        let (client, server) = websockets().await;
        let (mut client, mut server) = (start(client, Role::Client), start(server, Role::Server));
        until_ready(&mut client).await;
        until_ready(&mut server).await;
        drop(client);
        assert!(matches!(
            server.next_event().await,
            Some(Event::Closed(CloseReason::Terminated { local: false, .. }))
        ));
    }
}
