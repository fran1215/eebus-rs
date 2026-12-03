//! Pairing requests: the TXT record of a `_shippairing._tcp` service instance
//! (chapter 5), and how long devZ announces one (section 4.2).

use core::fmt::Write as _;
use core::time::Duration;
use std::time::Instant;

use super::{
    ALG, Case, Curve, Digest, Fingerprint, Nonce, PAR_TYPE, PairingTarget, TXTVERS, TYPE_ADD_CU,
    compute_digest, parse_hex, verify_digest,
};
use crate::pairing::PairingSecret;

/// devZ stops announcing once a connection with devA has held this long (section 4.2).
pub const SETTLE_DELAY: Duration = Duration::from_secs(15 * 60);

/// The keys of the TXT record, in their order (section 5.4, table 1).
const KEYS: [&str; 11] = [
    "txtvers",
    "parType",
    "forId",
    "forPar",
    "trustId",
    "trustPar",
    "trustCurve",
    "type",
    "trustNonce",
    "alg",
    "digest",
];

/// An `addCu` request: devZ asks devA to trust it (section 5.4).
///
/// It is created by devZ with [`PairingRequest::new`] and announced as the TXT record
/// [`PairingRequest::to_pairs`]; devA reads it with [`PairingRequest::from_pairs`] and
/// evaluates it ([`PairingListener::evaluate`](super::PairingListener::evaluate)).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairingRequest {
    /// SHIP ID of devA, the node asked to trust (`forId`).
    pub for_id: String,
    /// Fingerprint of devA's certificate (`forPar`).
    pub for_fingerprint: Fingerprint,
    /// SHIP ID of devZ, the node to be trusted (`trustId`).
    pub trust_id: String,
    /// Fingerprint of devZ's certificate (`trustPar`).
    pub trust_fingerprint: Fingerprint,
    /// Curve of devZ's key (`trustCurve`).
    pub trust_curve: Curve,
    /// The nonce of this request (`trustNonce`).
    pub nonce: Nonce,
    /// The digest (`digest`).
    pub digest: Digest,
}

impl PairingRequest {
    /// A request of devZ, identified by `trust_id` and the fingerprint and curve of its
    /// certificate, to be trusted by `target`. `nonce` must be new and random.
    #[must_use]
    pub fn new(
        target: &PairingTarget,
        trust_id: impl Into<String>,
        trust_fingerprint: Fingerprint,
        trust_curve: Curve,
        nonce: Nonce,
    ) -> Self {
        let mut request = Self {
            for_id: target.ship_id.clone(),
            for_fingerprint: target.fingerprint,
            trust_id: trust_id.into(),
            trust_fingerprint,
            trust_curve,
            nonce,
            digest: Digest([0; 32]),
        };
        request.digest = compute_digest(&target.secret, &nonce, &request.message());
        request
    }

    /// The TXT record: `txtvers` first, then the other keys of table 1.
    #[must_use]
    pub fn to_pairs(&self) -> Vec<(&'static str, String)> {
        let values = [
            TXTVERS.to_owned(),
            PAR_TYPE.to_owned(),
            self.for_id.clone(),
            self.for_fingerprint.to_string(),
            self.trust_id.clone(),
            self.trust_fingerprint.to_string(),
            self.trust_curve.as_str().to_owned(),
            TYPE_ADD_CU.to_owned(),
            self.nonce.to_string(),
            ALG.to_owned(),
            self.digest.to_string(),
        ];
        KEYS.into_iter().zip(values).collect()
    }

    /// Reads a TXT record. Keys are case insensitive and the first occurrence of a key
    /// counts (RFC 6763 6.4); keys not in table 1 are ignored (section 5.4).
    ///
    /// # Errors
    ///
    /// [`RecordError`] for a record that does not conform to section 5.4: `txtvers`
    /// not first, a key missing, or a value not as defined.
    pub fn from_pairs<'a>(
        pairs: impl IntoIterator<Item = (&'a str, &'a str)>,
    ) -> Result<Self, RecordError> {
        let mut values: [Option<&str>; 11] = [None; 11];
        let mut first = true;
        for (key, value) in pairs {
            let index = KEYS
                .iter()
                .position(|known| known.eq_ignore_ascii_case(key));
            if first && index != Some(0) {
                return Err(RecordError::TxtversNotFirst);
            }
            first = false;
            if let Some(slot) = index.and_then(|index| values.get_mut(index)) {
                slot.get_or_insert(value);
            }
        }
        let value = |index: usize| -> Result<&str, RecordError> {
            let key = KEYS.get(index).copied().unwrap_or("");
            values
                .get(index)
                .copied()
                .flatten()
                .ok_or(RecordError::Missing(key))
        };
        let fixed = |index: usize, expected: &str| -> Result<(), RecordError> {
            if value(index)? == expected {
                Ok(())
            } else {
                Err(RecordError::Invalid(KEYS.get(index).copied().unwrap_or("")))
            }
        };
        let id = |index: usize| -> Result<String, RecordError> {
            let id = value(index)?;
            if id.is_empty() {
                return Err(RecordError::Invalid(KEYS.get(index).copied().unwrap_or("")));
            }
            Ok(id.to_owned())
        };
        let hex = |index: usize| -> Result<[u8; 32], RecordError> {
            parse_hex(value(index)?, Case::Upper)
                .map_err(|_| RecordError::Invalid(KEYS.get(index).copied().unwrap_or("")))
        };
        fixed(0, TXTVERS)?;
        fixed(1, PAR_TYPE)?;
        fixed(7, TYPE_ADD_CU)?;
        fixed(9, ALG)?;
        Ok(Self {
            for_id: id(2)?,
            for_fingerprint: Fingerprint(hex(3)?),
            trust_id: id(4)?,
            trust_fingerprint: Fingerprint(hex(5)?),
            trust_curve: Curve::from_name(value(6)?).ok_or(RecordError::Invalid("trustCurve"))?,
            nonce: Nonce(
                parse_hex(value(8)?, Case::Upper)
                    .map_err(|_| RecordError::Invalid("trustNonce"))?,
            ),
            digest: Digest(hex(10)?),
        })
    }

    /// Whether the digest proves knowledge of `secret` (chapter 7).
    #[must_use]
    pub fn is_authenticated_by(&self, secret: &PairingSecret) -> bool {
        verify_digest(secret, &self.nonce, &self.message(), &self.digest)
    }

    /// The message the digest covers: the first ten keys with their values, each
    /// followed by a semicolon (section 7.4).
    fn message(&self) -> String {
        self.to_pairs()
            .iter()
            .take(10)
            .fold(String::new(), |mut message, (key, value)| {
                // Writing to a String cannot fail.
                let _ = write!(message, "{key}={value};");
                message
            })
    }
}

/// A TXT record is not a valid pairing request (section 5.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum RecordError {
    /// `txtvers` is not the first key.
    #[error("txtvers is not the first key")]
    TxtversNotFirst,
    /// A mandatory key is missing.
    #[error("the key {0} is missing")]
    Missing(&'static str),
    /// A value is not as defined, e.g. an unknown version or lowercase hex digits.
    #[error("the value of {0} is invalid")]
    Invalid(&'static str),
}

/// What devZ announces and for how long (section 4.2): the request is announced from
/// its creation until a SHIP connection with devA has held for [`SETTLE_DELAY`], or
/// until it is stopped. A stopped request is not announced again; a corrected one is a
/// new request under a new instance name (section 5.5).
#[derive(Debug, Clone)]
pub struct PairingAnnouncement {
    request: PairingRequest,
    announcing: bool,
    settled_at: Option<Instant>,
}

impl PairingAnnouncement {
    /// Starts announcing `request`.
    #[must_use]
    pub const fn new(request: PairingRequest) -> Self {
        Self {
            request,
            announcing: true,
            settled_at: None,
        }
    }

    /// The request.
    #[must_use]
    pub const fn request(&self) -> &PairingRequest {
        &self.request
    }

    /// Whether the request is to be announced now.
    #[must_use]
    pub const fn is_announcing(&self) -> bool {
        self.announcing
    }

    /// A SHIP connection with devA reached data exchange.
    pub fn connected(&mut self, now: Instant) {
        if self.announcing {
            self.settled_at = Some(now + SETTLE_DELAY);
        }
    }

    /// The connection with devA ended: the 15 minutes start again with the next one.
    pub const fn disconnected(&mut self) {
        self.settled_at = None;
    }

    /// Stops announcing, e.g. because the administrator withdrew the request.
    pub const fn stop(&mut self) {
        self.announcing = false;
        self.settled_at = None;
    }

    /// When [`PairingAnnouncement::handle_timeout`] must be called next.
    #[must_use]
    pub const fn poll_timeout(&self) -> Option<Instant> {
        self.settled_at
    }

    /// Processes the timer; returns whether the announcement just ended.
    pub fn handle_timeout(&mut self, now: Instant) -> bool {
        if self.settled_at.is_some_and(|settled| settled <= now) {
            self.stop();
            return true;
        }
        false
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::tests::annex_a;
    use super::*;

    pub(crate) fn annex_target() -> PairingTarget {
        PairingTarget {
            ship_id: annex_a::FOR_ID.to_owned(),
            fingerprint: annex_a::FOR_PAR.parse().unwrap(),
            secret: annex_a::SECRET.parse().unwrap(),
            ski: Some(annex_a::FOR_SKI.parse().unwrap()),
        }
    }

    pub(crate) fn annex_request() -> PairingRequest {
        let nonce = Nonce(parse_hex(annex_a::TRUST_NONCE, Case::Upper).unwrap());
        PairingRequest::new(
            &annex_target(),
            annex_a::TRUST_ID,
            annex_a::TRUST_PAR.parse().unwrap(),
            Curve::Secp256r1,
            nonce,
        )
    }

    #[test]
    fn computes_the_digest_of_annex_a() {
        let request = annex_request();
        assert_eq!(request.digest.to_string(), annex_a::DIGEST);
        assert!(request.is_authenticated_by(&annex_a::SECRET.parse().unwrap()));
        let other = PairingSecret::from_bytes([0; 16]);
        assert!(!request.is_authenticated_by(&other));
    }

    #[test]
    fn txt_records_round_trip() {
        let request = annex_request();
        let pairs = request.to_pairs();
        assert_eq!(pairs.first().map(|(key, _)| *key), Some("txtvers"));
        let parsed =
            PairingRequest::from_pairs(pairs.iter().map(|(key, value)| (*key, value.as_str())));
        assert_eq!(parsed, Ok(request));
    }

    #[test]
    fn invalid_records_are_rejected() {
        let request = annex_request();
        let pairs = request.to_pairs();
        let parse = |pairs: &[(&str, String)]| {
            PairingRequest::from_pairs(pairs.iter().map(|(key, value)| (*key, value.as_str())))
        };
        // Keys are case insensitive, unknown keys are ignored, the first one counts.
        let mut relaxed: Vec<(&str, String)> = pairs.clone();
        relaxed.insert(1, ("future", "x".to_owned()));
        relaxed.push(("forId", "someone else".to_owned()));
        relaxed[0].0 = "TxtVers";
        assert_eq!(parse(&relaxed), Ok(request));

        let mut reordered = pairs.clone();
        reordered.swap(0, 1);
        assert_eq!(parse(&reordered), Err(RecordError::TxtversNotFirst));
        assert_eq!(parse(&pairs[..10]), Err(RecordError::Missing("digest")));
        for (index, value) in [
            (0, "2"),
            (1, "fpSha1"),
            (3, &annex_a::FOR_PAR.to_lowercase()[..]),
            (6, "secp521r1"),
            (7, "addOther"),
            (8, "BDCE"),
            (9, "hmacSha512"),
            (4, ""),
        ] {
            let mut changed = pairs.clone();
            changed[index].1 = value.to_owned();
            assert!(
                matches!(parse(&changed), Err(RecordError::Invalid(_))),
                "{index}: {value}"
            );
        }
    }

    #[test]
    fn announcements_end_after_a_settled_connection() {
        let now = Instant::now();
        let mut announcement = PairingAnnouncement::new(annex_request());
        assert!(announcement.is_announcing());
        announcement.connected(now);
        // An interruption starts the 15 minutes again.
        announcement.disconnected();
        assert_eq!(announcement.poll_timeout(), None);
        let later = now + Duration::from_secs(60);
        announcement.connected(later);
        assert!(!announcement.handle_timeout(later + Duration::from_secs(899)));
        assert!(announcement.handle_timeout(later + SETTLE_DELAY));
        assert!(!announcement.is_announcing());
        // A stopped request stays stopped.
        announcement.connected(later + SETTLE_DELAY);
        assert_eq!(announcement.poll_timeout(), None);
    }
}
