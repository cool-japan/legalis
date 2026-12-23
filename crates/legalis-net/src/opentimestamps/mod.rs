//! OpenTimestamps: proofs that a document existed before a Bitcoin block
//! (feature `opentimestamps`).
//!
//! - [`DetachedTimestamp`] / [`Timestamp`]: the `.ots` proof format (header
//!   magic and version, file hash, the operation tree with `append`,
//!   `prepend`, `sha256`, `ripemd160`, `sha1`, `keccak256`, `reverse`,
//!   `hexlify`, forks, and pending / Bitcoin / Litecoin / Ethereum /
//!   unknown attestations), parsed strictly and serialized canonically.
//! - [`CalendarClient`]: submission of digests to several calendar servers
//!   (answers merged into one proof, batches combined in a Merkle tree)
//!   and upgrades of pending proofs from allowed calendars only.
//! - [`Verifier`] with [`HeaderSource`]s ([`Verifier::verify_document`] /
//!   [`Verifier::verify_digest`] bind the proof to the record first):
//!   verification of Bitcoin
//!   attestations against block headers from an Esplora-style HTTP API
//!   and / or a Bitcoin Core JSON-RPC endpoint, with proof-of-work checks
//!   and agreement between sources.
//!
//! # Example
//!
//! Verifying the OpenTimestamps project's `hello-world.txt` proof against a
//! header source (here the crate's mock Esplora serving the real header of
//! block 358391):
//!
//! ```
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() -> Result<(), legalis_net::NetError> {
//! use legalis_net::http::HttpClient;
//! use legalis_net::opentimestamps::{BlockHeader, DetachedTimestamp, HeaderSource, Verifier};
//! use legalis_net::test_util::opentimestamps::{MockEsplora, HELLO_WORLD_OTS, HELLO_WORLD_TXT};
//!
//! let esplora = MockEsplora::start()?;
//! esplora.add_header(358_391, BlockHeader::from_hex(
//!     legalis_net::test_util::opentimestamps::HEADER_358391,
//! )?);
//! let http = HttpClient::new(&esplora.client_options())?;
//! let verifier = Verifier::new().source(HeaderSource::esplora(http, &esplora.base_url())?);
//!
//! let proof = DetachedTimestamp::parse(HELLO_WORLD_OTS)?;
//! // The proof must be for this document, and its attestation must match
//! // the block.
//! let verification = verifier.verify_document(&proof, HELLO_WORLD_TXT).await?;
//! assert!(verification.is_confirmed());
//! // The same proof is no anchor for another document.
//! assert!(verifier.verify_document(&proof, b"another record").await.is_err());
//! if let Some(confirmation) = verification.confirmation() {
//!     assert_eq!(confirmation.height, 358_391);
//!     assert_eq!(confirmation.block_time_unix, 1_432_827_678);
//! }
//! # Ok(())
//! # }
//! ```
//!
//! # Security model
//!
//! What a confirmed verification guarantees: the document's digest (under
//! the proof's file hash) is connected, by the operations in the proof, to
//! the Merkle root in the header of the Bitcoin block at the attested
//! height; so, if that header is really part of the Bitcoin chain, the
//! digest existed before the block was mined. Under these assumptions:
//!
//! - **The header source is trusted for the chain.** This crate does not
//!   follow the chain of headers. A single source is trusted to report the
//!   block of the main chain at that height. Its answer is checked: the
//!   header must hash to the block hash the source named, and carry valid
//!   proof of work within the network limit and the [`WorkFloor`] (for
//!   mainnet by default: at least a quarter of the difficulty of the last
//!   checkpoint at or below the height, so forging a header costs about
//!   as much as mining a real block of that era). With several sources
//!   configured, all must return the byte-identical header, otherwise the
//!   result is the error [`OtsError::SourcesDisagree`]. A source that lies
//!   and has the mining power to meet the floor is not detected; nor is a
//!   header from a stale fork, below the floor's era (heights under
//!   100 000), or on a test network.
//! - **The hash functions hold.** SHA-256 and Keccak-256 operations and a
//!   second-preimage-resistant file hash. SHA-1 and RIPEMD-160 are read
//!   for compatibility with old proofs; SHA-1 is broken for collisions,
//!   which does not forge a timestamp, but this crate never creates proofs
//!   with them.
//! - **Block time is approximate.** The header's time is set by the miner
//!   and is accepted by the network within about two hours of the median
//!   of the previous blocks; read a confirmation as "existed before about
//!   this time".
//! - **Confirmations.** By default inclusion in the reported block is
//!   enough; [`Verifier::min_confirmations`] asks the sources for their tip
//!   and reports a lower count as pending. A reorganisation deeper than the
//!   required confirmations is not detected.
//!
//! The binding to a document is part of the check only through
//! [`Verifier::verify_document`] or [`Verifier::verify_digest`];
//! [`Verifier::verify`] alone confirms the proof's own digest, whatever
//! document it came with.
//!
//! What it does not guarantee: anything about the document's content or
//! author, and anything from attestations this crate does not verify
//! (pending, Litecoin, Ethereum and unknown ones are reported as such and
//! never count as confirmed). A proof with a Bitcoin attestation that does
//! not match its block is [`VerificationStatus::Invalid`] as a whole.
//!
//! Calendars: submission sends only `SHA-256(digest || 16-byte random
//! nonce)` (or a Merkle tip of several), so a calendar learns nothing
//! about the document. Every calendar request carries the neutral
//! [`CALENDAR_USER_AGENT`] instead of the HTTP client's User-Agent, so the
//! calendar is not told the software or its version; it still sees the
//! client's IP address and the time of each request (use a proxy in the
//! [`crate::HttpClientOptions`] to hide the address). Calendar answers are
//! bounded to
//! [`MAX_CALENDAR_REPLY`] bytes and parsed strictly; a calendar can
//! withhold or delay a proof but cannot make a false one verify. Pending
//! attestations name calendars by URI, and those URIs come from the proof:
//! [`CalendarClient::upgrade`] contacts only calendars on its
//! [`CalendarAllowList`] and never follows redirects. An answer that
//! would take the proof past the limits below is reported as that
//! calendar's failure and not merged, so a proof changed by
//! [`CalendarClient::stamp`] or [`CalendarClient::upgrade`] can always be
//! stored.
//!
//! Limits: proofs up to [`MAX_PROOF_LEN`] bytes, [`MAX_DEPTH`] messages
//! deep, [`MAX_NODES`] messages and [`MAX_ATTESTATIONS`] attestations;
//! messages up to [`MAX_MSG_LEN`] bytes. One verification looks up at most
//! [`MAX_VERIFIED_HEIGHTS`] distinct block heights (counted before any
//! request; a proof naming more is refused with
//! [`OtsError::LimitExceeded`]) and asks every source once per height and
//! once for its tip, however many attestations name a height. Parsing is strict (minimal
//! integers, no trailing bytes, no repeated operation or attestation on a
//! node) and never panics on arbitrary input.
//!
//! Not provided: Litecoin and Ethereum verification, the reference
//! client's Git commit and Bitcoin-wallet timestamping, and verification of
//! the Bitcoin transaction path beyond the Merkle root (the operations are
//! replayed as given; this is what the format defines).

mod allow;
mod attestation;
mod bitcoin;
mod calendar;
mod codec;
mod error;
mod file;
#[cfg(test)]
mod fuzz_tests;
mod op;
mod source;
mod timestamp;
mod verify;

pub use allow::{CalendarAllowList, DEFAULT_ALLOWED_CALENDARS};
pub use attestation::{Attestation, MAX_PAYLOAD_LEN, MAX_URI_LEN};
pub use bitcoin::{BitcoinNetwork, BlockHash, BlockHeader, HEADER_LEN, WorkFloor};
pub use calendar::{
    CALENDAR_USER_AGENT, CalendarClient, DEFAULT_CALENDARS, MAX_BATCH, MAX_CALENDAR_REPLY,
    NONCE_LEN, StampReport, UpgradeReport,
};
pub use codec::MAX_VARUINT_BYTES;
pub use error::OtsError;
pub use file::{DetachedTimestamp, HEADER_MAGIC, MAJOR_VERSION, MAX_PROOF_LEN};
pub use op::{FileHashOp, MAX_HEXLIFY_MSG_LEN, MAX_MSG_LEN, Op};
pub use source::HeaderSource;
pub use timestamp::{MAX_ATTESTATIONS, MAX_DEPTH, MAX_NODES, Timestamp};
pub use verify::{
    AttestationOutcome, Confirmation, MAX_VERIFIED_HEIGHTS, Verification, VerificationStatus,
    Verifier,
};
