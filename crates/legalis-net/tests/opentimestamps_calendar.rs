//! Calendar submission and upgrade against mock calendars, end to end
//! through verification of the mined block.

#![cfg(feature = "opentimestamps")]

use std::sync::Arc;
use std::time::Duration;

use legalis_net::NetError;
use legalis_net::http::{HttpClient, RetryPolicy};
use legalis_net::opentimestamps::{
    Attestation, BitcoinNetwork, CalendarAllowList, CalendarClient, DetachedTimestamp, FileHashOp,
    HeaderSource, Op, OtsError, VerificationStatus, Verifier,
};
use legalis_net::test_util::ScriptedRandom;
use legalis_net::test_util::opentimestamps::{CalendarFault, MockCalendar, MockEsplora};

fn http(calendar: &MockCalendar) -> Result<HttpClient, NetError> {
    HttpClient::builder(calendar.client_options())
        .retry_policy(RetryPolicy::no_retries())
        .attempt_timeout(Duration::from_secs(5))
        .build()
}

fn client(calendars: &[&MockCalendar], min: usize) -> Result<CalendarClient, NetError> {
    let first = calendars
        .first()
        .copied()
        .ok_or_else(|| NetError::not_configured("calendar"))?;
    let urls: Vec<String> = calendars.iter().map(|c| c.url()).collect();
    Ok(CalendarClient::new(http(first)?)?
        .calendars(&urls)?
        .min_accepted(min))
}

async fn regtest_verifier(esplora: &MockEsplora) -> Result<Verifier, NetError> {
    let http = HttpClient::new(&esplora.client_options())?;
    Ok(Verifier::new()
        .network(BitcoinNetwork::Regtest)
        .source(HeaderSource::esplora(http, &esplora.base_url())?))
}

#[tokio::test]
async fn stamp_upgrade_verify_round_trip() -> Result<(), NetError> {
    let alice = MockCalendar::start()?;
    let bob = MockCalendar::start()?;
    let calendars = client(&[&alice, &bob], 2)?.random_source(Arc::new(ScriptedRandom::new([
        0x0102_0304_0506_0708,
        0x1112_1314_1516_1718,
    ])));
    let document = b"statute 42, version 3";
    let mut proof = DetachedTimestamp::for_document(FileHashOp::Sha256, document);
    let report = calendars.stamp(&mut proof).await?;
    assert_eq!(report.accepted.len(), 2);

    // The calendars saw only SHA-256(digest || nonce), never the digest.
    let nonce = hex::decode("01020304050607081112131415161718").unwrap_or_default();
    let expected = Op::Sha256.apply(&[proof.digest(), nonce.as_slice()].concat())?;
    assert_eq!(alice.submissions(), vec![expected.clone()]);
    assert_eq!(bob.submissions(), vec![expected]);
    for request in alice.requests() {
        assert!(!request.body().windows(32).any(|w| w == proof.digest()));
        assert_eq!(
            request.header("accept"),
            Some("application/vnd.opentimestamps.v1")
        );
    }

    // Two pending attestations; the proof survives a round trip.
    let pending = proof.timestamp().pending_commitments();
    assert_eq!(pending.len(), 2);
    let mut proof = DetachedTimestamp::parse(&proof.to_bytes()?)?;

    // Before mining: still pending.
    let report = calendars.upgrade(&mut proof).await?;
    assert!(!report.changed);
    assert_eq!(report.still_pending.len(), 2);

    // Alice mines; the upgrade brings a Bitcoin attestation.
    let header = alice
        .mine_block(1000, 1_700_000_000)?
        .ok_or_else(|| NetError::not_configured("nothing mined"))?;
    let report = calendars.upgrade(&mut proof).await?;
    assert!(
        report.changed && report.has_bitcoin_attestation,
        "{report:?}"
    );
    assert_eq!(report.still_pending.len(), 1);
    let proof = DetachedTimestamp::parse(&proof.to_bytes()?)?;
    proof.check_document(document)?;

    let esplora = MockEsplora::start()?;
    esplora.add_header(1000, header);
    let verification = regtest_verifier(&esplora).await?.verify(&proof).await?;
    let Some(confirmation) = verification.confirmation() else {
        panic!("not confirmed: {verification:?}");
    };
    assert_eq!(
        (confirmation.height, confirmation.block_time_unix),
        (1000, 1_700_000_000)
    );

    // The same proof is refused under mainnet rules (regtest work).
    let mainnet = Verifier::new().source(HeaderSource::esplora(
        HttpClient::new(&esplora.client_options())?,
        &esplora.base_url(),
    )?);
    assert!(mainnet.verify(&proof).await.is_err());
    Ok(())
}

#[tokio::test]
async fn batch_stamping_gives_every_document_its_own_verifiable_path() -> Result<(), NetError> {
    let calendar = MockCalendar::start()?;
    let calendars = client(&[&calendar], 1)?;
    let documents: Vec<Vec<u8>> = (0..7u8).map(|i| vec![i; 100]).collect();
    let mut proofs: Vec<DetachedTimestamp> = documents
        .iter()
        .map(|d| DetachedTimestamp::for_document(FileHashOp::Sha256, d))
        .collect();
    calendars.stamp_batch(&mut proofs).await?;
    assert_eq!(
        calendar.submissions().len(),
        1,
        "one submission for the batch"
    );
    let header = calendar
        .mine_block(7, 1_600_000_000)?
        .ok_or_else(|| NetError::not_configured("nothing mined"))?;
    let esplora = MockEsplora::start()?;
    esplora.add_header(7, header);
    let verifier = regtest_verifier(&esplora).await?;
    for (proof, document) in proofs.iter_mut().zip(&documents) {
        calendars.upgrade(proof).await?;
        let proof = DetachedTimestamp::parse(&proof.to_bytes()?)?;
        proof.check_document(document)?;
        assert!(verifier.verify(&proof).await?.is_confirmed());
    }
    Ok(())
}

#[tokio::test]
async fn too_few_calendars_is_an_error_and_leaves_the_proof_unchanged() -> Result<(), NetError> {
    let good = MockCalendar::start()?;
    let bad = MockCalendar::start()?;
    bad.set_fault(Some(CalendarFault::Status(503)));
    let mut proof = DetachedTimestamp::for_document(FileHashOp::Sha256, b"x");
    let before = proof.clone();
    let result = client(&[&good, &bad], 2)?.stamp(&mut proof).await;
    assert!(
        matches!(
            result.as_ref().err().and_then(NetError::as_opentimestamps),
            Some(OtsError::InsufficientCalendars {
                required: 2,
                succeeded: 1,
                ..
            })
        ),
        "{result:?}"
    );
    assert_eq!(proof, before);
    // With one required, the failure is reported but the stamp succeeds.
    let report = client(&[&good, &bad], 1)?.stamp(&mut proof).await?;
    assert_eq!((report.accepted.len(), report.failures.len()), (1, 1));
    Ok(())
}

#[tokio::test]
async fn malformed_calendar_answers_are_refused() -> Result<(), NetError> {
    for fault in [CalendarFault::Garbage, CalendarFault::Oversized] {
        let calendar = MockCalendar::start()?;
        calendar.set_fault(Some(fault.clone()));
        let mut proof = DetachedTimestamp::for_document(FileHashOp::Sha256, b"x");
        let result = client(&[&calendar], 1)?.stamp(&mut proof).await;
        assert!(result.is_err(), "{fault:?}: {result:?}");
        assert!(proof.timestamp().is_empty(), "{fault:?}");
    }
    // A well-formed but useless answer cannot be told apart at submission
    // (the format carries no message); it simply never completes.
    let calendar = MockCalendar::start()?;
    calendar.set_fault(Some(CalendarFault::Useless));
    let calendars = client(&[&calendar], 1)?;
    let mut proof = DetachedTimestamp::for_document(FileHashOp::Sha256, b"x");
    calendars.stamp(&mut proof).await?;
    calendar.set_fault(None);
    let _ = calendar.mine_block(1, 1)?;
    let report = calendars.upgrade(&mut proof).await?;
    assert!(!report.has_bitcoin_attestation);
    assert_eq!(report.still_pending.len(), 1);
    Ok(())
}

#[tokio::test]
async fn upgrades_contact_only_allowed_calendars() -> Result<(), NetError> {
    let calendar = MockCalendar::start()?;
    let calendars = client(&[&calendar], 1)?;
    let mut proof = DetachedTimestamp::for_document(FileHashOp::Sha256, b"y");
    calendars.stamp(&mut proof).await?;
    // A proof that also names a calendar we never configured.
    let mut evil = proof.clone();
    evil.timestamp_mut()
        .add_op(Op::Sha256)?
        .add_attestation(Attestation::pending("http://169.254.169.254")?);
    let report = calendars.upgrade(&mut evil).await?;
    assert_eq!(
        report.not_allowed,
        vec!["http://169.254.169.254".to_string()]
    );
    // A client whose allow list is empty refuses outright.
    let strict = calendars.clone().allow_list(CalendarAllowList::empty());
    let before = calendar.requests().len();
    let result = strict.upgrade(&mut proof).await;
    assert!(
        matches!(
            result.as_ref().err().and_then(NetError::as_opentimestamps),
            Some(OtsError::CalendarNotAllowed { .. })
        ),
        "{result:?}"
    );
    assert_eq!(calendar.requests().len(), before, "nothing was sent");
    Ok(())
}

#[tokio::test]
async fn calendar_failures_during_upgrade_are_reported() -> Result<(), NetError> {
    let calendar = MockCalendar::start()?;
    let calendars = client(&[&calendar], 1)?;
    let mut proof = DetachedTimestamp::for_document(FileHashOp::Sha256, b"z");
    calendars.stamp(&mut proof).await?;
    calendar.set_fault(Some(CalendarFault::Status(500)));
    let report = calendars.upgrade(&mut proof).await?;
    assert_eq!(report.failures.len(), 1, "{report:?}");
    assert!(!report.changed);
    let _ = VerificationStatus::Pending;
    Ok(())
}

#[tokio::test]
async fn no_calendar_is_not_configured() -> Result<(), NetError> {
    let calendar = MockCalendar::start()?;
    let empty = CalendarClient::new(http(&calendar)?)?.calendars(Vec::<String>::new())?;
    let mut proof = DetachedTimestamp::for_document(FileHashOp::Sha256, b"x");
    let result = empty.stamp(&mut proof).await;
    assert!(
        matches!(result, Err(ref e) if e.is_not_configured()),
        "{result:?}"
    );
    Ok(())
}

/// Two calendars whose answers are each valid but together exceed the
/// proof's attestation limit: the second answer is a failure, and the
/// proof stays serializable (it was previously merged and then could not be
/// written).
#[tokio::test]
async fn answers_that_together_exceed_the_limits_are_failures() -> Result<(), NetError> {
    let alice = MockCalendar::start()?;
    let bob = MockCalendar::start()?;
    for calendar in [&alice, &bob] {
        calendar.set_fault(Some(CalendarFault::ExtraAttestations(600)));
    }
    // Stamping: with both required, too few accepted and the proof is
    // unchanged.
    let mut proof = DetachedTimestamp::for_document(FileHashOp::Sha256, b"limits");
    let before = proof.clone();
    let result = client(&[&alice, &bob], 2)?.stamp(&mut proof).await;
    assert!(
        matches!(
            result.as_ref().err().and_then(NetError::as_opentimestamps),
            Some(OtsError::InsufficientCalendars { succeeded: 1, .. })
        ),
        "{result:?}"
    );
    assert_eq!(proof, before);
    // With one required: one accepted, one failure, a storable proof.
    let report = client(&[&alice, &bob], 1)?.stamp(&mut proof).await?;
    assert_eq!(
        (report.accepted.len(), report.failures.len()),
        (1, 1),
        "{report:?}"
    );
    assert!(report.failures[0].contains("attestations"), "{report:?}");
    DetachedTimestamp::parse(&proof.to_bytes()?)?;

    // Upgrading: both calendars answer with too much; the first answer is
    // merged, the second is a failure, and the proof is still storable.
    alice.set_fault(None);
    bob.set_fault(None);
    let calendars = client(&[&alice, &bob], 2)?;
    let mut proof = DetachedTimestamp::for_document(FileHashOp::Sha256, b"upgrade limits");
    calendars.stamp(&mut proof).await?;
    let _ = alice.mine_block(5, 1_600_000_000)?;
    let _ = bob.mine_block(5, 1_600_000_000)?;
    alice.set_fault(Some(CalendarFault::ExtraAttestations(600)));
    bob.set_fault(Some(CalendarFault::ExtraAttestations(600)));
    let report = calendars.upgrade(&mut proof).await?;
    assert!(report.changed, "{report:?}");
    assert_eq!(report.failures.len(), 1, "{report:?}");
    assert!(report.failures[0].contains("attestations"), "{report:?}");
    DetachedTimestamp::parse(&proof.to_bytes()?)?;
    Ok(())
}

/// A batch in which one proof cannot take the calendar's answer is refused
/// as a whole, and no proof of the batch is changed.
#[tokio::test]
async fn a_batch_is_all_or_nothing() -> Result<(), NetError> {
    let calendar = MockCalendar::start()?;
    let calendars = client(&[&calendar], 1)?;
    let mut full = DetachedTimestamp::for_document(FileHashOp::Sha256, b"full");
    for index in 0..legalis_net::opentimestamps::MAX_ATTESTATIONS {
        full.timestamp_mut().add_attestation(Attestation::Unknown {
            tag: [0xee; 8],
            payload: (index as u32).to_be_bytes().to_vec(),
        });
    }
    full.to_bytes()?;
    let mut proofs = vec![
        DetachedTimestamp::for_document(FileHashOp::Sha256, b"first"),
        full,
    ];
    let before = proofs.clone();
    let result = calendars.stamp_batch(&mut proofs).await;
    assert!(
        matches!(
            result.as_ref().err().and_then(NetError::as_opentimestamps),
            Some(OtsError::LimitExceeded { .. })
        ),
        "{result:?}"
    );
    assert_eq!(proofs, before, "no proof of the batch was changed");
    Ok(())
}

/// Calendars are not told which software (and version) submits.
#[tokio::test]
async fn calendar_requests_carry_a_neutral_user_agent() -> Result<(), NetError> {
    let calendar = MockCalendar::start()?;
    // A client built with the crate's default options (whose User-Agent
    // names this crate and its version).
    let calendars = CalendarClient::new(HttpClient::new(&calendar.client_options())?)?
        .calendars([calendar.url()])?
        .min_accepted(1);
    let mut proof = DetachedTimestamp::for_document(FileHashOp::Sha256, b"ua");
    calendars.stamp(&mut proof).await?;
    let _ = calendar.mine_block(3, 1_600_000_000)?;
    calendars.upgrade(&mut proof).await?;
    let requests = calendar.requests();
    assert_eq!(requests.len(), 2);
    for request in requests {
        assert_eq!(
            request.header("user-agent"),
            Some(legalis_net::opentimestamps::CALENDAR_USER_AGENT),
            "{} {}",
            request.method(),
            request.path()
        );
    }
    assert!(!legalis_net::opentimestamps::CALENDAR_USER_AGENT.contains("legalis"));
    Ok(())
}
