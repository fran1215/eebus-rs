//! TLS 1.2 as SHIP requires it (SHIP TS 9), with OpenSSL.

use core::pin::Pin;
use core::task::{Context, Poll};
use std::collections::HashMap;
use std::io;
use std::sync::{Mutex, PoisonError};

use openssl::error::ErrorStack;
use openssl::ssl::{
    Ssl, SslContext, SslContextBuilder, SslContextRef, SslMethod, SslOptions, SslRef, SslSession,
    SslVerifyMode, SslVersion,
};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

use crate::Identity;

/// SHIP TS 9.1: `TLS_ECDHE_ECDSA_WITH_AES_128_CBC_SHA256` is mandatory,
/// `TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256` optional. The AEAD suite is preferred
/// when both sides support it. (`TLS_ECDHE_ECDSA_WITH_AES_128_CCM_8`, also optional,
/// is not offered.)
pub(crate) const CIPHER_SUITES: &str = "ECDHE-ECDSA-AES128-GCM-SHA256:ECDHE-ECDSA-AES128-SHA256";

/// SHIP TS 9.2: outgoing TLS records carry at most 1024 bytes of plaintext.
pub(crate) const MAX_FRAGMENT: usize = 1024;

/// The TLS context for both roles: TLS 1.2 only, the SHIP cipher suites, curve P-256,
/// no compression or renegotiation, and mutual authentication with any certificate.
///
/// Certificates are not verified here: SHIP trusts the peer's public key (its SKI),
/// which the application checks in the SHIP Hello phase (SHIP TS 12.1.1). Sessions
/// of incoming connections are resumed by OpenSSL's server cache, those of outgoing
/// connections by [`ClientTls`] (SHIP TS 9.6).
pub(crate) fn context(identity: &Identity) -> Result<SslContext, ErrorStack> {
    let mut builder = SslContextBuilder::new(SslMethod::tls())?;
    builder.set_min_proto_version(Some(SslVersion::TLS1_2))?;
    builder.set_max_proto_version(Some(SslVersion::TLS1_2))?;
    builder.set_cipher_list(CIPHER_SUITES)?;
    builder.set_groups_list("P-256")?;
    builder.set_sigalgs_list("ECDSA+SHA256")?;
    builder.set_options(
        SslOptions::NO_COMPRESSION
            | SslOptions::NO_RENEGOTIATION
            | SslOptions::CIPHER_SERVER_PREFERENCE,
    );
    builder.set_certificate(identity.certificate())?;
    builder.set_private_key(identity.private_key())?;
    builder.check_private_key()?;
    builder.set_verify_callback(
        SslVerifyMode::PEER | SslVerifyMode::FAIL_IF_NO_PEER_CERT,
        |_preverified, _store| true,
    );
    // Needed for session resumption when client certificates are requested.
    builder.set_session_id_context(b"eebus-ship")?;
    Ok(builder.build())
}

/// Maximum number of TLS sessions kept for resumption of outgoing connections.
const MAX_SESSIONS: usize = 64;

/// The TLS context for outgoing connections, with the sessions to resume
/// (SHIP TS 9.6).
pub(crate) struct ClientTls {
    context: SslContext,
    /// Sessions by peer (host and address). Every one was established with `context`.
    sessions: Mutex<HashMap<String, SslSession>>,
}

impl core::fmt::Debug for ClientTls {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let sessions = self.sessions.lock().map_or(0, |sessions| sessions.len());
        f.debug_struct("ClientTls")
            .field("sessions", &sessions)
            .finish_non_exhaustive()
    }
}

impl ClientTls {
    pub(crate) fn new(identity: &Identity) -> Result<Self, ErrorStack> {
        Ok(Self {
            context: context(identity)?,
            sessions: Mutex::new(HashMap::new()),
        })
    }

    /// A new TLS session for `peer`, resuming the previous one if there is one.
    pub(crate) fn ssl(&self, peer: &str) -> Result<Ssl, ErrorStack> {
        let mut ssl = Ssl::new(&self.context)?;
        let sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(session) = sessions.get(peer) {
            #[expect(
                unsafe_code,
                reason = "OpenSSL needs the session to come from the same context"
            )]
            // SAFETY: `set_session` requires `session` to belong to the `SslContext` of
            // `ssl`. `ssl` was created from `self.context` above, and `remember` only
            // stores sessions of connections whose context is `self.context`, which
            // never changes.
            unsafe {
                ssl.set_session(session)?;
            }
        }
        Ok(ssl)
    }

    /// Keeps the session of an established outgoing connection to `peer`.
    pub(crate) fn remember(&self, peer: String, ssl: &SslRef) {
        let own: &SslContextRef = &self.context;
        if !core::ptr::eq(
            core::ptr::from_ref(ssl.ssl_context()),
            core::ptr::from_ref(own),
        ) {
            return;
        }
        let Some(session) = ssl.session() else {
            return;
        };
        let mut sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        if sessions.len() >= MAX_SESSIONS && !sessions.contains_key(&peer) {
            sessions.clear();
        }
        sessions.insert(peer, session.to_owned());
    }
}

/// Hands at most [`MAX_FRAGMENT`] bytes to each write of the TLS stream, so that every
/// TLS record stays within the SHIP limit (SHIP TS 9.2) even though OpenSSL's own
/// limit cannot be configured through its Rust bindings.
#[derive(Debug)]
pub(crate) struct LimitedWrites<S> {
    inner: S,
}

impl<S> LimitedWrites<S> {
    pub(crate) const fn new(inner: S) -> Self {
        Self { inner }
    }

    pub(crate) const fn get_ref(&self) -> &S {
        &self.inner
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for LimitedWrites<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for LimitedWrites<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let len = buf.len().min(MAX_FRAGMENT);
        Pin::new(&mut self.inner).poll_write(cx, &buf[..len])
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::AsyncWriteExt as _;

    use super::*;

    /// Records the size of every write.
    #[derive(Default)]
    struct Recorder(Vec<usize>);

    impl AsyncWrite for Recorder {
        fn poll_write(
            mut self: Pin<&mut Self>,
            _: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<io::Result<usize>> {
            self.0.push(buf.len());
            Poll::Ready(Ok(buf.len()))
        }

        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }

        fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    #[tokio::test]
    async fn writes_are_cut_into_fragments() {
        let mut writer = LimitedWrites::new(Recorder::default());
        writer.write_all(&[0; 2500]).await.unwrap();
        assert_eq!(writer.inner.0, [1024, 1024, 452]);
    }
}
