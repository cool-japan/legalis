//! SASL credentials and the PLAIN (RFC 4616) and SCRAM-SHA-256 / 512
//! (RFC 5802, RFC 7677) client exchanges.
//!
//! SCRAM never sends the password: the client proves knowledge of a key
//! derived with PBKDF2 and verifies the server's signature (in constant
//! time) before the connection is used, so a server that does not know the
//! stored key is detected. The client nonce comes from the injected random
//! source. Usernames and passwords are used as UTF-8 without SASLprep, as
//! the Java client does.
//!
//! PBKDF2, HMAC, the hash and the constant-time check of the server
//! signature come from legalis-crypto (`kdf::pbkdf2_hmac`,
//! `mac::hmac_secret`, `hash::digest_secret`, `mac::Hmac::verify`). Every
//! intermediate key (`SaltedPassword`, `ClientKey`, `StoredKey`,
//! `ServerKey`) is a zeroised `SecretBytes`.

use std::fmt;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use legalis_crypto::hash::HashAlgorithm;
use legalis_crypto::mac::{Hmac, MacAlgorithm};
use legalis_crypto::secret::SecretBytes;
use zeroize::{Zeroize, Zeroizing};

use crate::http::RandomSource;
use crate::redact::REDACTED;

/// The lowest PBKDF2 iteration count accepted from a server (RFC 7677
/// requires at least 4096).
pub const MIN_SCRAM_ITERATIONS: u32 = 4096;
/// The highest PBKDF2 iteration count accepted from a server, which bounds
/// the CPU time a hostile server can make the client spend.
pub const MAX_SCRAM_ITERATIONS: u32 = 100_000;

/// A SASL mechanism.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum SaslMechanism {
    /// `PLAIN`: the password crosses the connection, so it is only sent
    /// over TLS (unless explicitly allowed).
    Plain,
    /// `SCRAM-SHA-256`.
    ScramSha256,
    /// `SCRAM-SHA-512`.
    ScramSha512,
}

impl SaslMechanism {
    /// The IANA mechanism name.
    pub fn name(self) -> &'static str {
        match self {
            Self::Plain => "PLAIN",
            Self::ScramSha256 => "SCRAM-SHA-256",
            Self::ScramSha512 => "SCRAM-SHA-512",
        }
    }
}

/// SASL credentials. The password is zeroised on drop and never appears in
/// `Debug` output or errors.
///
/// ```
/// use legalis_net::kafka::SaslCredentials;
///
/// let creds = SaslCredentials::scram_sha512("svc-events", "s3cr3t");
/// assert!(!format!("{creds:?}").contains("s3cr3t"));
/// ```
#[derive(Clone)]
pub struct SaslCredentials {
    mechanism: SaslMechanism,
    username: String,
    password: Zeroizing<String>,
}

impl fmt::Debug for SaslCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SaslCredentials")
            .field("mechanism", &self.mechanism)
            .field("username", &self.username)
            .field("password", &REDACTED)
            .finish()
    }
}

impl SaslCredentials {
    /// Credentials for `mechanism`.
    pub fn new(
        mechanism: SaslMechanism,
        username: impl Into<String>,
        password: impl Into<String>,
    ) -> Self {
        Self {
            mechanism,
            username: username.into(),
            password: Zeroizing::new(password.into()),
        }
    }

    /// `PLAIN` credentials.
    pub fn plain(username: impl Into<String>, password: impl Into<String>) -> Self {
        Self::new(SaslMechanism::Plain, username, password)
    }

    /// `SCRAM-SHA-256` credentials.
    pub fn scram_sha256(username: impl Into<String>, password: impl Into<String>) -> Self {
        Self::new(SaslMechanism::ScramSha256, username, password)
    }

    /// `SCRAM-SHA-512` credentials.
    pub fn scram_sha512(username: impl Into<String>, password: impl Into<String>) -> Self {
        Self::new(SaslMechanism::ScramSha512, username, password)
    }

    /// The mechanism.
    pub fn mechanism(&self) -> SaslMechanism {
        self.mechanism
    }

    /// The user name.
    pub fn username(&self) -> &str {
        &self.username
    }

    pub(crate) fn validate(&self) -> Result<(), String> {
        if self.username.is_empty() || self.password.is_empty() {
            return Err("an empty SASL user name or password".to_string());
        }
        if self.username.contains('\0') || self.password.contains('\0') {
            return Err("a SASL user name or password with a NUL byte".to_string());
        }
        Ok(())
    }
}

/// The `PLAIN` message: `\0user\0password`.
pub(crate) fn plain_message(credentials: &SaslCredentials) -> Zeroizing<Vec<u8>> {
    let mut out = Zeroizing::new(Vec::with_capacity(
        2 + credentials.username.len() + credentials.password.len(),
    ));
    out.push(0);
    out.extend_from_slice(credentials.username.as_bytes());
    out.push(0);
    out.extend_from_slice(credentials.password.as_bytes());
    out
}

/// The hash family of a SCRAM mechanism.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScramHash {
    Sha256,
    Sha512,
}

impl ScramHash {
    pub(crate) fn of(mechanism: SaslMechanism) -> Option<Self> {
        match mechanism {
            SaslMechanism::ScramSha256 => Some(Self::Sha256),
            SaslMechanism::ScramSha512 => Some(Self::Sha512),
            _ => None,
        }
    }

    fn len(self) -> usize {
        match self {
            Self::Sha256 => 32,
            Self::Sha512 => 64,
        }
    }

    fn mac_algorithm(self) -> MacAlgorithm {
        match self {
            Self::Sha256 => MacAlgorithm::HmacSha256,
            Self::Sha512 => MacAlgorithm::HmacSha512,
        }
    }

    fn hash_algorithm(self) -> HashAlgorithm {
        match self {
            Self::Sha256 => HashAlgorithm::Sha256,
            Self::Sha512 => HashAlgorithm::Sha512,
        }
    }

    /// `HMAC(key, message)` as a zeroised secret.
    pub(crate) fn hmac(self, key: &SecretBytes, message: &[u8]) -> Result<SecretBytes, String> {
        legalis_crypto::mac::hmac_secret(self.mac_algorithm(), key.expose(), message)
            .map_err(|e| format!("HMAC failed: {e}"))
    }

    /// Constant-time check that `tag` is `HMAC(key, message)`.
    pub(crate) fn verify_hmac(self, key: &SecretBytes, message: &[u8], tag: &[u8]) -> bool {
        Hmac::new(self.mac_algorithm(), key.expose())
            .map(|mut mac| {
                mac.update(message);
                mac
            })
            .and_then(|mac| mac.verify(tag))
            .is_ok()
    }

    /// `H(data)` as a zeroised secret.
    pub(crate) fn hash(self, data: &[u8]) -> SecretBytes {
        legalis_crypto::hash::digest_secret(self.hash_algorithm(), data)
    }

    /// `Hi(password, salt, i)` of RFC 5802: PBKDF2 with the mechanism's
    /// HMAC and an output of one hash length.
    pub(crate) fn salted_password(
        self,
        password: &[u8],
        salt: &[u8],
        iterations: u32,
    ) -> Result<SecretBytes, String> {
        legalis_crypto::kdf::pbkdf2_hmac(
            self.mac_algorithm(),
            password,
            salt,
            iterations,
            self.len(),
        )
        .map_err(|e| format!("PBKDF2 failed: {e}"))
    }
}

/// `saslname` escaping of RFC 5802: `=` becomes `=3D`, `,` becomes `=2C`.
pub(crate) fn escape_name(name: &str) -> String {
    name.replace('=', "=3D").replace(',', "=2C")
}

/// The attributes of a SCRAM message (`a=value,...`).
pub(crate) fn attributes(message: &str) -> Result<Vec<(char, &str)>, String> {
    message
        .split(',')
        .map(|part| {
            let mut chars = part.chars();
            match (chars.next(), chars.next()) {
                (Some(key), Some('=')) if key.is_ascii_alphabetic() => Ok((key, &part[2..])),
                _ => Err("a malformed SCRAM attribute".to_string()),
            }
        })
        .collect()
}

/// A SCRAM client exchange in progress.
pub(crate) struct ScramClient {
    hash: ScramHash,
    client_first_bare: String,
    client_nonce: String,
    password: Zeroizing<String>,
    /// `ServerKey` and `AuthMessage`, kept to verify the server-final
    /// message.
    server_check: Option<(SecretBytes, String)>,
}

impl fmt::Debug for ScramClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ScramClient")
            .field("hash", &self.hash)
            .finish_non_exhaustive()
    }
}

impl ScramClient {
    /// Start an exchange with a fresh 24-byte nonce from `random`.
    pub(crate) fn new(
        credentials: &SaslCredentials,
        random: &dyn RandomSource,
    ) -> Result<Self, String> {
        let hash = ScramHash::of(credentials.mechanism).ok_or("not a SCRAM mechanism")?;
        let mut nonce = Vec::with_capacity(24);
        for _ in 0..3 {
            let value = random
                .next_u64()
                .ok_or("the random source failed to produce a SCRAM nonce")?;
            nonce.extend_from_slice(&value.to_le_bytes());
        }
        Ok(Self::with_nonce(credentials, hash, &B64.encode(nonce)))
    }

    fn with_nonce(credentials: &SaslCredentials, hash: ScramHash, nonce: &str) -> Self {
        Self {
            hash,
            client_first_bare: format!("n={},r={nonce}", escape_name(&credentials.username)),
            client_nonce: nonce.to_string(),
            password: credentials.password.clone(),
            server_check: None,
        }
    }

    /// The client-first message.
    pub(crate) fn client_first(&self) -> Vec<u8> {
        format!("n,,{}", self.client_first_bare).into_bytes()
    }

    /// Process the server-first message and produce the client-final
    /// message (which carries the proof).
    pub(crate) fn client_final(
        &mut self,
        server_first: &[u8],
    ) -> Result<Zeroizing<Vec<u8>>, String> {
        let server_first = std::str::from_utf8(server_first)
            .map_err(|_| "the SCRAM server-first message is not UTF-8".to_string())?;
        let attrs = attributes(server_first)?;
        if attrs.first().map(|a| a.0) == Some('m') {
            return Err("the server requires an unsupported SCRAM extension".to_string());
        }
        let get = |key: char| {
            attrs
                .iter()
                .find(|a| a.0 == key)
                .map(|a| a.1)
                .ok_or_else(|| format!("the SCRAM server-first message has no {key}="))
        };
        let nonce = get('r')?;
        if !nonce.starts_with(&self.client_nonce) || nonce.len() <= self.client_nonce.len() {
            return Err("the server nonce does not extend the client nonce".to_string());
        }
        let salt = B64
            .decode(get('s')?)
            .map_err(|_| "the SCRAM salt is not base64".to_string())?;
        if salt.is_empty() {
            return Err("an empty SCRAM salt".to_string());
        }
        let iterations: u32 = get('i')?
            .parse()
            .map_err(|_| "the SCRAM iteration count is not a number".to_string())?;
        if !(MIN_SCRAM_ITERATIONS..=MAX_SCRAM_ITERATIONS).contains(&iterations) {
            return Err(format!(
                "the server asks for {iterations} PBKDF2 iterations (accepted: {MIN_SCRAM_ITERATIONS} to {MAX_SCRAM_ITERATIONS})"
            ));
        }
        let without_proof = format!("c=biws,r={nonce}");
        let auth_message = format!("{},{server_first},{without_proof}", self.client_first_bare);
        let salted = self
            .hash
            .salted_password(self.password.as_bytes(), &salt, iterations)?;
        let client_key = self.hash.hmac(&salted, b"Client Key")?;
        let stored_key = self.hash.hash(client_key.expose());
        let signature = self.hash.hmac(&stored_key, auth_message.as_bytes())?;
        let mut proof = Zeroizing::new(client_key.expose().to_vec());
        for (p, s) in proof.iter_mut().zip(signature.expose()) {
            *p ^= s;
        }
        let server_key = self.hash.hmac(&salted, b"Server Key")?;
        self.server_check = Some((server_key, auth_message));
        let mut out = format!("{without_proof},p={}", B64.encode(proof.as_slice()));
        let message = Zeroizing::new(out.as_bytes().to_vec());
        out.zeroize();
        Ok(message)
    }

    /// Verify the server-final message.
    pub(crate) fn verify_server_final(&self, server_final: &[u8]) -> Result<(), String> {
        let text = std::str::from_utf8(server_final)
            .map_err(|_| "the SCRAM server-final message is not UTF-8".to_string())?;
        let attrs = attributes(text)?;
        if let Some((_, error)) = attrs.iter().find(|a| a.0 == 'e') {
            return Err(format!("the server reported {error:?}"));
        }
        let verifier = attrs
            .iter()
            .find(|a| a.0 == 'v')
            .map(|a| a.1)
            .ok_or("the SCRAM server-final message has no verifier")?;
        let received = B64
            .decode(verifier)
            .map_err(|_| "the SCRAM server signature is not base64".to_string())?;
        let (server_key, auth_message) = self
            .server_check
            .as_ref()
            .ok_or("the SCRAM exchange is out of order")?;
        if self
            .hash
            .verify_hmac(server_key, auth_message.as_bytes(), &received)
        {
            Ok(())
        } else {
            Err(
                "the server signature does not verify (the server does not know the credentials)"
                    .to_string(),
            )
        }
    }
}

/// Compare two byte strings in time independent of where they differ
/// (the mock broker's password check).
#[cfg(any(test, feature = "test-util"))]
pub(crate) fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0_u8;
    for (x, y) in a.iter().zip(b) {
        diff |= x ^ y;
    }
    std::hint::black_box(diff) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RFC 7677, section 3: the SCRAM-SHA-256 example exchange.
    #[test]
    fn rfc7677_sha256_exchange() -> Result<(), String> {
        let creds = SaslCredentials::scram_sha256("user", "pencil");
        let mut client = ScramClient::with_nonce(&creds, ScramHash::Sha256, "rOprNGfwEbeRWgbNEkqO");
        assert_eq!(client.client_first(), b"n,,n=user,r=rOprNGfwEbeRWgbNEkqO");
        let final_message = client.client_final(
            b"r=rOprNGfwEbeRWgbNEkqO%hvYDpWUa2RaTCAfuxFIlj)hNlF$k0,s=W22ZaJ0SNY7soEsUEjb6gQ==,i=4096",
        )?;
        assert_eq!(
            std::str::from_utf8(&final_message).map_err(|e| e.to_string())?,
            "c=biws,r=rOprNGfwEbeRWgbNEkqO%hvYDpWUa2RaTCAfuxFIlj)hNlF$k0,p=dHzbZapWIk4jUhN+Ute9ytag9zjfMHgsqmmiz7AndVQ="
        );
        client.verify_server_final(b"v=6rriTRBi23WpRR/wtup+mMhUZUn/dB5nLTJRsjl95G4=")?;
        assert!(
            client
                .verify_server_final(b"v=6rriTRBi23WpRR/wtup+mMhUZUn/dB5nLTJRsjl95G5=")
                .is_err()
        );
        assert!(client.verify_server_final(b"e=invalid-proof").is_err());
        Ok(())
    }

    /// SCRAM-SHA-512 has no RFC example; the expected values were computed
    /// with Python's `hashlib.pbkdf2_hmac` and `hmac` (see the comment in
    /// `tests/kafka_fixtures/scram_sha512.txt`).
    #[test]
    fn sha512_exchange_matches_an_independent_computation() -> Result<(), String> {
        let text = include_str!("../../tests/kafka_fixtures/scram_sha512.txt");
        let lines: Vec<&str> = text.lines().filter(|l| !l.starts_with('#')).collect();
        let [server_first, client_final, server_final] = lines.as_slice() else {
            return Err("fixture needs three lines".into());
        };
        let creds = SaslCredentials::scram_sha512("user", "pencil");
        let mut client = ScramClient::with_nonce(&creds, ScramHash::Sha512, "rOprNGfwEbeRWgbNEkqO");
        let message = client.client_final(server_first.as_bytes())?;
        assert_eq!(
            std::str::from_utf8(&message).map_err(|e| e.to_string())?,
            *client_final
        );
        client.verify_server_final(server_final.as_bytes())
    }

    #[test]
    fn hostile_server_first_messages_are_refused() {
        let creds = SaslCredentials::scram_sha256("user", "pencil");
        for bad in [
            &b"r=other,s=W22ZaJ0SNY7soEsUEjb6gQ==,i=4096"[..],
            b"r=rOprNGfwEbeRWgbNEkqO,s=W22ZaJ0SNY7soEsUEjb6gQ==,i=4096",
            b"r=rOprNGfwEbeRWgbNEkqOx,s=W22ZaJ0SNY7soEsUEjb6gQ==,i=1",
            b"r=rOprNGfwEbeRWgbNEkqOx,s=W22ZaJ0SNY7soEsUEjb6gQ==,i=4000000000",
            b"m=ext,r=rOprNGfwEbeRWgbNEkqOx,s=W22ZaJ0SNY7soEsUEjb6gQ==,i=4096",
            b"r=rOprNGfwEbeRWgbNEkqOx,s=!!,i=4096",
            b"garbage",
            b"\xff",
        ] {
            let mut client =
                ScramClient::with_nonce(&creds, ScramHash::Sha256, "rOprNGfwEbeRWgbNEkqO");
            assert!(client.client_final(bad).is_err(), "{bad:?}");
        }
    }

    /// The server-first and server-final messages of the RFC 7677 exchange
    /// truncated, bit-flipped, with every number edited (the iteration
    /// count included) and structurally mutated: a message or a typed
    /// error, never a panic; a changed server signature never verifies.
    #[test]
    fn mutated_server_messages_never_panic() {
        const FIRST: &[u8] = b"r=rOprNGfwEbeRWgbNEkqO%hvYDpWUa2RaTCAfuxFIlj)hNlF$k0,s=W22ZaJ0SNY7soEsUEjb6gQ==,i=4096";
        const FINAL: &[u8] = b"v=6rriTRBi23WpRR/wtup+mMhUZUn/dB5nLTJRsjl95G4=";
        let creds = SaslCredentials::scram_sha256("user", "pencil");
        let run = |first: &[u8], last: &[u8]| -> bool {
            let mut client =
                ScramClient::with_nonce(&creds, ScramHash::Sha256, "rOprNGfwEbeRWgbNEkqO");
            client.client_final(first).is_ok() && client.verify_server_final(last).is_ok()
        };
        assert!(run(FIRST, FINAL));
        let mut firsts: Vec<Vec<u8>> = crate::fuzz_support::every_truncation(FIRST)
            .map(<[u8]>::to_vec)
            .collect();
        firsts.extend(crate::fuzz_support::every_field_edit(FIRST, true));
        // Bit flips run the full key derivation each time: sample them.
        firsts.extend(crate::fuzz_support::every_bit_flip(FIRST).step_by(17));
        for first in firsts {
            let _ = run(&first, FINAL);
        }
        for cut in crate::fuzz_support::every_truncation(FINAL) {
            assert!(!run(FIRST, cut), "{cut:?}");
        }
        for flipped in crate::fuzz_support::every_bit_flip(FINAL) {
            // A flip in a base64 padding bit can decode to the same bytes.
            let _ = run(FIRST, &flipped);
        }
        for edited in crate::fuzz_support::every_field_edit(FINAL, true) {
            let _ = run(FIRST, &edited);
        }
    }

    proptest::proptest! {
        #[test]
        fn arbitrary_server_messages_never_panic(
            first in proptest::collection::vec(proptest::prelude::any::<u8>(), 0..200),
            last in proptest::collection::vec(proptest::prelude::any::<u8>(), 0..120),
        ) {
            let creds = SaslCredentials::scram_sha256("user", "pencil");
            let mut client =
                ScramClient::with_nonce(&creds, ScramHash::Sha256, "rOprNGfwEbeRWgbNEkqO");
            proptest::prop_assert!(client.client_final(&first).is_err());
            let mut client =
                ScramClient::with_nonce(&creds, ScramHash::Sha256, "rOprNGfwEbeRWgbNEkqO");
            let _ = client.client_final(
                b"r=rOprNGfwEbeRWgbNEkqO%hvYDpWUa2RaTCAfuxFIlj)hNlF$k0,s=W22ZaJ0SNY7soEsUEjb6gQ==,i=4096",
            );
            proptest::prop_assert!(client.verify_server_final(&last).is_err());
        }
    }

    #[test]
    fn names_are_escaped_and_plain_is_formatted() {
        assert_eq!(escape_name("a=b,c"), "a=3Db=2Cc");
        let creds = SaslCredentials::plain("alice", "pw");
        assert_eq!(plain_message(&creds).as_slice(), b"\0alice\0pw");
        assert!(SaslCredentials::plain("", "x").validate().is_err());
    }
}
