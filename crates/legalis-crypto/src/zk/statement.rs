//! Statements: a predicate together with the context it is proven in.

use super::commitment::ZK_FORMAT_VERSION;
use super::context::ProofContext;
use super::predicate::Predicate;
use crate::codec::{Reader, base64url_text_impls, put_bytes_u32};
use crate::error::Result;

/// Magic bytes of an encoded [`Statement`]: `"LGZS"`.
pub const STATEMENT_MAGIC: [u8; 4] = *b"LGZS";

/// Longest encoded predicate inside a statement, in bytes.
const MAX_PREDICATE_BYTES: usize = 1 << 20;

const WHAT: &str = "zk statement";

/// What is proven: a [`Predicate`] over named attributes, in a
/// [`ProofContext`] (purpose, statute or record, optional verifier nonce).
///
/// The verifier builds the statement it wants proven (or checks that the
/// one it received is the one it expects) and gives it to
/// [`verify`](super::verify). Every byte of the statement is hashed into
/// the proof's challenges: a proof verifies for exactly one statement.
///
/// Building a statement validates the predicate and puts it in canonical
/// form (the values of a set sorted, without duplicates), so that two
/// spellings of the same condition are the same statement.
///
/// # Byte layout (version 1)
///
/// | Field | Length | Content |
/// |---|---|---|
/// | magic | 4 | `"LGZS"` |
/// | version | 1 | `0x01` |
/// | context | | domain (`u8` length + ASCII), subject (`u16` length + bytes), nonce marker (`0` or `1`), nonce (`u8` length + bytes, if marked) |
/// | predicate | `u32` length + bytes | the canonical predicate encoding |
///
/// Text form (`Display`, `FromStr`, serde): unpadded base64url. For a
/// readable form print [`Statement::predicate`].
///
/// # Example
///
/// ```
/// use legalis_crypto::zk::{Predicate, ProofContext, Statement};
///
/// let statement = Statement::new(
///     Predicate::at_least("age", 18u64).and(Predicate::is_in("country", ["US", "JP"])),
///     ProofContext::new("legalis/example/eligibility/v1", "JP-NENKIN-26")?,
/// )?;
/// assert_eq!(statement.predicate().to_string(), "age >= 18 and country in {\"JP\", \"US\"}");
/// assert_eq!(statement.attribute_names(), ["age", "country"]);
/// assert_eq!(Statement::from_bytes(&statement.to_bytes())?, statement);
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Statement {
    predicate: Predicate,
    context: ProofContext,
    predicate_bytes: Vec<u8>,
}

impl Statement {
    /// Validates `predicate` and binds it to `context`.
    ///
    /// # Errors
    ///
    /// [`crate::CryptoError::Unsupported`] when the predicate contains a
    /// condition these proofs cannot express (an order on text or
    /// booleans, a negated [`Predicate::knows`], a
    /// [`Predicate::unsupported`] marker); the error names it.
    /// [`crate::CryptoError::Malformed`] for an invalid attribute name, an
    /// empty or mixed-kind set, an empty conjunction or disjunction;
    /// [`crate::CryptoError::LimitExceeded`] beyond
    /// [`MAX_PREDICATE_NODES`](super::MAX_PREDICATE_NODES),
    /// [`MAX_PREDICATE_DEPTH`](super::MAX_PREDICATE_DEPTH) or
    /// [`MAX_SET_SIZE`](super::MAX_SET_SIZE).
    pub fn new(predicate: Predicate, context: ProofContext) -> Result<Self> {
        let predicate = predicate.canonical()?;
        let mut predicate_bytes = Vec::new();
        predicate.encode(&mut predicate_bytes)?;
        Ok(Self {
            predicate,
            context,
            predicate_bytes,
        })
    }

    /// The predicate, in canonical form.
    #[must_use]
    pub fn predicate(&self) -> &Predicate {
        &self.predicate
    }

    /// The context.
    #[must_use]
    pub fn context(&self) -> &ProofContext {
        &self.context
    }

    /// The same predicate in another context, for example with the nonce a
    /// verifier has just sent.
    #[must_use]
    pub fn with_context(mut self, context: ProofContext) -> Self {
        self.context = context;
        self
    }

    /// The names of the attributes the predicate refers to, in ascending
    /// order, each once.
    #[must_use]
    pub fn attribute_names(&self) -> Vec<&str> {
        let mut names = Vec::new();
        self.predicate.collect_names(&mut names);
        names.sort_unstable();
        names.dedup();
        names
    }

    /// The canonical encoding of the predicate.
    pub(crate) fn predicate_bytes(&self) -> &[u8] {
        &self.predicate_bytes
    }

    /// Appends the context and the predicate (the encoding without its
    /// header).
    pub(crate) fn encode_body(&self, out: &mut Vec<u8>) -> Result<()> {
        self.context.encode(out)?;
        put_bytes_u32(out, &self.predicate_bytes)
    }

    /// Reads what [`Statement::encode_body`] wrote.
    pub(crate) fn decode_body(r: &mut Reader<'_>) -> Result<Self> {
        let context = ProofContext::decode(r)?;
        let predicate_bytes = r.bytes_u32(MAX_PREDICATE_BYTES)?;
        let mut inner = Reader::new(WHAT, predicate_bytes);
        let predicate = Predicate::decode(&mut inner)?;
        inner.finish()?;
        Ok(Self {
            predicate,
            context,
            predicate_bytes: predicate_bytes.to_vec(),
        })
    }

    /// Parses the encoded form.
    ///
    /// # Errors
    ///
    /// As [`Statement::new`], and [`crate::CryptoError::Malformed`] for
    /// anything but a canonical encoding;
    /// [`crate::CryptoError::UnsupportedVersion`] for an unknown version.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new(WHAT, bytes);
        r.header(&STATEMENT_MAGIC, ZK_FORMAT_VERSION)?;
        let statement = Self::decode_body(&mut r)?;
        r.finish()?;
        Ok(statement)
    }

    /// The encoded form.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(16 + self.predicate_bytes.len());
        out.extend_from_slice(&STATEMENT_MAGIC);
        out.push(ZK_FORMAT_VERSION);
        // A statement that exists has passed every length check this
        // encoding can fail on.
        if self.encode_body(&mut out).is_err() {
            out.truncate(5);
        }
        out
    }
}

base64url_text_impls!(Statement, "a base64url-encoded statement");
