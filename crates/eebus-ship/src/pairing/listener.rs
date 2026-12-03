//! devA: evaluating pairing requests (chapter 9), the history of accepted ones
//! (chapter 11), and when requests are processed at all (sections 4.2, 4.3).

use core::time::Duration;
use std::time::Instant;

use super::{Curve, Digest, Fingerprint, PairingRequest, PairingSecret};

/// After the paired devZ has been unreachable this long, requests are processed again,
/// so a replaced control unit can pair (section 4.3.1).
pub const REACTIVATION_DELAY: Duration = Duration::from_secs(15 * 60);

/// Entries of the history of accepted requests (chapter 11).
const HISTORY_SIZE: usize = 10;

/// The digests of the last ten accepted requests (chapter 11): a request whose digest is
/// among them is a replay. The newest entry stands for the current pairing.
///
/// It holds no secret. The node keeps it persistently: serialize it (e.g. as JSON) when
/// [`PairingListener::evaluate`] accepted a request, and pass it back to
/// [`PairingListener::new`] after a restart. It is not the trust store: which node is
/// trusted is kept by the application (section 10.4).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PairingHistory {
    /// Digests, oldest first.
    digests: Vec<Digest>,
}

impl PairingHistory {
    /// Whether a request with this digest was accepted before.
    #[must_use]
    pub fn contains(&self, digest: &Digest) -> bool {
        self.digests.contains(digest)
    }

    /// Whether a request was accepted and not superseded: devA is paired (section
    /// 11.4).
    #[must_use]
    pub fn is_paired(&self) -> bool {
        !self.digests.is_empty()
    }

    fn push(&mut self, digest: Digest) {
        if self.digests.len() >= HISTORY_SIZE {
            self.digests.remove(0);
        }
        self.digests.push(digest);
    }
}

/// Why a request was not accepted. Section 4.2 has every case handled the same way,
/// by ignoring the announcement; the reasons help diagnosing an installation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Rejection {
    /// Addressed to another node, or naming another certificate of this one.
    #[error("the request is for another node")]
    NotForThisNode,
    /// devZ uses a curve this node does not support.
    #[error("the curve is not supported")]
    UnsupportedCurve,
    /// Requests are not processed now, because this node is paired (section 4.2).
    #[error("pairing requests are not processed")]
    NotProcessing,
    /// No secret is set, so no request can be authenticated.
    #[error("no secret is set")]
    NoSecret,
    /// The request was accepted before: a replay (chapter 11).
    #[error("the request was seen before")]
    AlreadySeen,
    /// The digest was not made with this node's secret.
    #[error("the digest does not match")]
    DigestMismatch,
}

/// devA's evaluation of pairing requests.
///
/// It starts processing requests when it has no pairing yet. Having accepted one, it
/// stops (section 4.2), and starts again once the paired node has been unreachable
/// for [`REACTIVATION_DELAY`] (section 4.3.1) or when the user asks for it
/// ([`PairingListener::activate`], section 4.3.2). Report connections with the paired
/// node ([`PairingListener::paired_connected`],
/// [`PairingListener::paired_disconnected`]) and drive the timer.
#[derive(Debug)]
pub struct PairingListener {
    own_id: String,
    own_fingerprint: Fingerprint,
    curves: Vec<Curve>,
    secret: Option<PairingSecret>,
    history: PairingHistory,
    processing: bool,
    paired_connected: bool,
    reactivate_at: Option<Instant>,
}

impl PairingListener {
    /// A listener of the node with SHIP ID `own_id` and the certificate with
    /// `own_fingerprint`, which supports the curve secp256r1 (see
    /// [`PairingListener::set_curves`]).
    ///
    /// A restored `history` with a pairing protects it until the paired node has been
    /// unreachable for [`REACTIVATION_DELAY`], counted from `now`.
    #[must_use]
    pub fn new(
        own_id: impl Into<String>,
        own_fingerprint: Fingerprint,
        secret: Option<PairingSecret>,
        history: PairingHistory,
        now: Instant,
    ) -> Self {
        let paired = history.is_paired();
        Self {
            own_id: own_id.into(),
            own_fingerprint,
            curves: vec![Curve::Secp256r1],
            secret,
            history,
            processing: !paired,
            paired_connected: false,
            reactivate_at: paired.then(|| now + REACTIVATION_DELAY),
        }
    }

    /// The curves this node can use for SHIP connections; requests of nodes with other
    /// curves are rejected (section 5.4).
    pub fn set_curves(&mut self, curves: Vec<Curve>) {
        self.curves = curves;
    }

    /// Sets or removes the secret, e.g. after a factory reset.
    pub fn set_secret(&mut self, secret: Option<PairingSecret>) {
        self.secret = secret;
    }

    /// The history to keep persistently.
    #[must_use]
    pub const fn history(&self) -> &PairingHistory {
        &self.history
    }

    /// Whether requests are processed now.
    #[must_use]
    pub const fn is_processing(&self) -> bool {
        self.processing
    }

    /// Whether a request could be accepted now: a secret is set and requests are
    /// processed. Browsing for requests is only worthwhile while this holds.
    #[must_use]
    pub const fn is_enabled(&self) -> bool {
        self.secret.is_some() && self.processing
    }

    /// Processes requests again (section 4.3.2): after a factory reset, after the user
    /// removed the pairing, or because the user asks for it. The history is kept, so
    /// accepted requests cannot be replayed.
    pub const fn activate(&mut self) {
        self.processing = true;
        self.reactivate_at = None;
    }

    /// Stops processing requests.
    pub const fn deactivate(&mut self) {
        self.processing = false;
        self.reactivate_at = None;
    }

    /// Evaluates a request (chapter 9). On success the request is recorded in the
    /// history and processing stops: trust the node it names (`trust_id`,
    /// `trust_fingerprint`), untrust the node paired before (section 10.3), and store
    /// the history.
    ///
    /// # Errors
    ///
    /// The [`Rejection`] reason; ignore the announcement.
    pub fn evaluate(&mut self, request: &PairingRequest, now: Instant) -> Result<(), Rejection> {
        // Step 1: is it relevant? Decided before the secret is used.
        if request.for_id != self.own_id || request.for_fingerprint != self.own_fingerprint {
            return Err(Rejection::NotForThisNode);
        }
        if !self.curves.contains(&request.trust_curve) {
            return Err(Rejection::UnsupportedCurve);
        }
        if !self.processing {
            return Err(Rejection::NotProcessing);
        }
        let secret = self.secret.as_ref().ok_or(Rejection::NoSecret)?;
        // Step 2: only new requests.
        if self.history.contains(&request.digest) {
            return Err(Rejection::AlreadySeen);
        }
        // Step 3: the digest.
        if !request.is_authenticated_by(secret) {
            return Err(Rejection::DigestMismatch);
        }
        // Step 4: record it, only now, so failed requests cannot fill the history.
        self.history.push(request.digest);
        self.processing = false;
        self.paired_connected = false;
        self.reactivate_at = Some(now + REACTIVATION_DELAY);
        Ok(())
    }

    /// A SHIP connection with the paired node reached data exchange: the pairing
    /// stands, and requests are not processed (section 4.3.1, b.ii).
    pub fn paired_connected(&mut self) {
        self.paired_connected = true;
        self.reactivate_at = None;
        if self.history.is_paired() {
            self.processing = false;
        }
    }

    /// The connection with the paired node ended: requests are processed again if it
    /// stays unreachable for [`REACTIVATION_DELAY`].
    pub fn paired_disconnected(&mut self, now: Instant) {
        self.paired_connected = false;
        if self.history.is_paired() && !self.processing {
            self.reactivate_at = Some(now + REACTIVATION_DELAY);
        }
    }

    /// When [`PairingListener::handle_timeout`] must be called next.
    #[must_use]
    pub const fn poll_timeout(&self) -> Option<Instant> {
        self.reactivate_at
    }

    /// Processes the timer; returns whether requests are processed again. Evaluate the
    /// requests announced right now then, as they will not be reported again.
    pub fn handle_timeout(&mut self, now: Instant) -> bool {
        if self.reactivate_at.is_none_or(|at| at > now) {
            return false;
        }
        self.reactivate_at = None;
        if self.paired_connected {
            return false;
        }
        self.processing = true;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::super::request::tests::{annex_request, annex_target};
    use super::super::tests::annex_a;
    use super::super::{Nonce, PairingTarget};
    use super::*;

    fn listener(now: Instant) -> PairingListener {
        PairingListener::new(
            annex_a::FOR_ID,
            annex_a::FOR_PAR.parse().unwrap(),
            Some(annex_a::SECRET.parse().unwrap()),
            PairingHistory::default(),
            now,
        )
    }

    fn request(nonce: u8) -> PairingRequest {
        PairingRequest::new(
            &annex_target(),
            annex_a::TRUST_ID,
            annex_a::TRUST_PAR.parse().unwrap(),
            Curve::Secp256r1,
            Nonce::from_bytes([nonce; 16]),
        )
    }

    #[test]
    fn accepts_one_request_and_then_stops() {
        let now = Instant::now();
        let mut listener = listener(now);
        assert!(listener.is_enabled());
        assert_eq!(listener.evaluate(&annex_request(), now), Ok(()));
        assert!(listener.history().is_paired());
        assert!(!listener.is_enabled());
        // A further request, even a genuine one, cannot displace the pairing.
        assert_eq!(
            listener.evaluate(&request(1), now),
            Err(Rejection::NotProcessing)
        );
        // Asked to process again, a replay is still recognized.
        listener.activate();
        assert_eq!(
            listener.evaluate(&annex_request(), now),
            Err(Rejection::AlreadySeen)
        );
        assert_eq!(listener.evaluate(&request(2), now), Ok(()));
    }

    #[test]
    fn rejects_requests_that_do_not_qualify() {
        let now = Instant::now();
        let mut listener = listener(now);
        let wrong_secret = PairingTarget {
            secret: PairingSecret::from_bytes([1; 16]),
            ..annex_target()
        };
        let forged = PairingRequest::new(
            &wrong_secret,
            annex_a::TRUST_ID,
            annex_a::TRUST_PAR.parse().unwrap(),
            Curve::Secp256r1,
            Nonce::from_bytes([3; 16]),
        );
        assert_eq!(
            listener.evaluate(&forged, now),
            Err(Rejection::DigestMismatch)
        );
        let mut elsewhere = request(4);
        elsewhere.for_id = "i:1_u:other".to_owned();
        assert_eq!(
            listener.evaluate(&elsewhere, now),
            Err(Rejection::NotForThisNode)
        );
        let mut brainpool = request(5);
        brainpool.trust_curve = Curve::BrainpoolP256r1;
        assert_eq!(
            listener.evaluate(&brainpool, now),
            Err(Rejection::UnsupportedCurve)
        );
        // Changing any field breaks the digest.
        let mut tampered = request(6);
        tampered.trust_id = "i:666_u:intruder".to_owned();
        assert_eq!(
            listener.evaluate(&tampered, now),
            Err(Rejection::DigestMismatch)
        );
        listener.set_secret(None);
        assert_eq!(
            listener.evaluate(&request(7), now),
            Err(Rejection::NoSecret)
        );
        // None of them was recorded.
        assert!(!listener.history().is_paired());
    }

    #[test]
    fn reactivates_when_the_paired_node_stays_away() {
        let now = Instant::now();
        let mut listener = listener(now);
        listener.evaluate(&annex_request(), now).unwrap();
        // devZ connects and disconnects again.
        listener.paired_connected();
        assert_eq!(listener.poll_timeout(), None);
        let gone = now + Duration::from_secs(600);
        listener.paired_disconnected(gone);
        assert!(!listener.handle_timeout(gone + Duration::from_secs(899)));
        assert!(listener.handle_timeout(gone + REACTIVATION_DELAY));
        assert!(listener.is_enabled());
        // The old devZ comes back before a new one paired: the pairing stands.
        listener.paired_connected();
        assert!(!listener.is_processing());
    }

    #[test]
    fn restored_history_protects_the_pairing() {
        let now = Instant::now();
        let mut first = listener(now);
        first.evaluate(&annex_request(), now).unwrap();
        let stored = serde_json::to_string(first.history()).unwrap();
        let history: PairingHistory = serde_json::from_str(&stored).unwrap();
        let mut restarted = PairingListener::new(
            annex_a::FOR_ID,
            annex_a::FOR_PAR.parse().unwrap(),
            Some(annex_a::SECRET.parse().unwrap()),
            history,
            now,
        );
        assert!(!restarted.is_processing());
        assert_eq!(restarted.poll_timeout(), Some(now + REACTIVATION_DELAY));
        assert!(restarted.handle_timeout(now + REACTIVATION_DELAY));
        assert_eq!(
            restarted.evaluate(&annex_request(), now),
            Err(Rejection::AlreadySeen)
        );
    }

    #[test]
    fn history_keeps_ten_digests() {
        let now = Instant::now();
        let mut listener = listener(now);
        for nonce in 0..=10 {
            listener.activate();
            listener.evaluate(&request(nonce), now).unwrap();
        }
        listener.activate();
        // The oldest was dropped, the others are still known.
        assert_eq!(listener.evaluate(&request(0), now), Ok(()));
        listener.activate();
        assert_eq!(
            listener.evaluate(&request(5), now),
            Err(Rejection::AlreadySeen)
        );
    }
}
