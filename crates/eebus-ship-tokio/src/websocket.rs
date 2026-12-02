//! The WebSocket opening handshake for SHIP (SHIP TS 10.2).

use eebus_ship::WEBSOCKET_SUBPROTOCOL;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_tungstenite::tungstenite::Error;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http::header::SEC_WEBSOCKET_PROTOCOL;
use tokio_tungstenite::tungstenite::http::{HeaderValue, StatusCode};
use tokio_tungstenite::{WebSocketStream, accept_hdr_async, client_async};

/// Server side: accepts the upgrade only if the client offers the subprotocol `ship`,
/// and selects it.
pub(crate) async fn accept<S>(stream: S) -> Result<WebSocketStream<S>, Error>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    accept_hdr_async(stream, |request: &Request, mut response: Response| {
        if offers_ship(request) {
            response.headers_mut().insert(
                SEC_WEBSOCKET_PROTOCOL,
                HeaderValue::from_static(WEBSOCKET_SUBPROTOCOL),
            );
            Ok(response)
        } else {
            let mut error = ErrorResponse::new(Some(
                "SHIP requires the WebSocket subprotocol \"ship\"".to_owned(),
            ));
            *error.status_mut() = StatusCode::BAD_REQUEST;
            Err(error)
        }
    })
    .await
}

fn offers_ship(request: &Request) -> bool {
    request
        .headers()
        .get_all(SEC_WEBSOCKET_PROTOCOL)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .any(|protocol| protocol.trim() == WEBSOCKET_SUBPROTOCOL)
}

/// Client side: requests `uri` (`wss://host:port/path`) with the subprotocol `ship` only
/// and no extensions. The handshake fails unless the server selects `ship`.
pub(crate) async fn connect<S>(stream: S, uri: &str) -> Result<WebSocketStream<S>, Error>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut request = uri.into_client_request()?;
    request.headers_mut().insert(
        SEC_WEBSOCKET_PROTOCOL,
        HeaderValue::from_static(WEBSOCKET_SUBPROTOCOL),
    );
    let (websocket, _response) = client_async(request, stream).await?;
    Ok(websocket)
}

#[cfg(test)]
mod tests {
    use tokio::io::duplex;

    use super::*;

    #[tokio::test]
    async fn negotiates_the_ship_subprotocol() {
        let (client, server) = duplex(4096);
        let (client, server) = tokio::join!(
            connect(client, "wss://node.local:4711/ship/"),
            accept(server)
        );
        client.unwrap();
        server.unwrap();
    }

    #[tokio::test]
    async fn rejects_clients_without_the_ship_subprotocol() {
        let (client, server) = duplex(4096);
        let (client, server) = tokio::join!(
            client_async("wss://node.local:4711/ship/", client),
            accept(server)
        );
        assert!(client.is_err());
        assert!(server.is_err());
    }
}
