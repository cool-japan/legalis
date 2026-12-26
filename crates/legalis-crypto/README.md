# legalis-crypto

The single home of cryptography for Legalis-RS (reviewed in one place).
Every Legalis crate that hashes, authenticates, encrypts or proves
something does it through this crate. This crate has had no
independent security review. It is Pure Rust (built on the OxiCrypto stack plus a few
RustCrypto primitives; no C, no assembly, no system libraries) and depends
on no other Legalis crate.

Status (0.1.7): the symmetric and asymmetric layers, the zero-knowledge
proofs (`zk`), salted commitments and selective disclosure (`commit`),
secret sharing and MPC (`sharing`), Paillier encryption (`paillier`),
multi-party signing (`sign::quorum`, and FROST behind a feature),
differential privacy (`dp`) and secure aggregation (`secagg`) are
implemented.

## What is in it

| Module | Contents |
|---|---|
| `hash` | SHA-256, SHA-384, SHA-512, SHA3-256, Keccak-256 (Ethereum variant), BLAKE3; for records and contracts that name them SHA-512/256, SHA3-224 / 384 / 512, BLAKE3 with a caller-chosen output length, Whirlpool and Groestl; `Digest<N>` (hex, serde, constant-time `==`); streaming `Hasher` and digests of any `Read` for every algorithm; `PrefixedDigest` (`"sha256:<hex>"`); `Transcript`, the domain-separated, length-prefixed hasher; SHAKE256 with a caller-chosen output length (bounded); digests of secret input returned zeroised; multihash names of `HashAlgorithm` from the multicodec table; `hash::legacy`: SHA-1, MD5, RIPEMD-160 (and Bitcoin HASH160), one-shot and streaming, behind separate `Legacy*` types so nothing that expects a secure digest accepts them (for checking recorded legacy digests only) |
| `canonical` | RFC 8785 JSON Canonicalization Scheme for `serde_json::Value` and any `Serialize`, and `canonical_digest(domain, value)`; `parse_strict` reads JSON text rejecting duplicate members and integers a double cannot hold, so no two texts share a digest |
| `encoding` | strict hex, base64 / base64url, PEM, base32 (RFC 4648, padded and unpadded, upper or lower case), base58btc and Base58Check, bech32 / bech32m (BIP-173 / BIP-350, with segwit addresses) |
| `multiformats` | unsigned varint, multibase (base16, base32, base58btc, base64 and base64url, upper and lower case, with and without padding where defined), the multicodec table, multihash (SHA-2, SHA-3, Keccak, BLAKE3, identity), CIDv0 / CIDv1, `did:key` for Ed25519, P-256, P-384 and secp256k1 |
| `classical` | **classical-only** signatures and encryption for interoperability, never a default: ECDSA P-256 / SHA-256, P-384 / SHA-384 and P-521 / SHA-512 (RFC 6979 with the HMAC hash of the message digest, DER and fixed `r ‖ s`, strictly parsed), RSA PKCS#1 v1.5 and PSS with SHA-256 / 384 / 512 (sign and verify; moduli 2048 to 8192 bits, odd exponents ≥ 3 and up to 32 bits), RSA key generation at 2048 / 3072 / 4096 bits, RSA-OAEP-SHA256 encryption and decryption (with or without a label); SPKI, PKCS#8 and PKCS#1 RSA keys as DER and PEM, public and private JWK, RFC 7638 thumbprints. ECDSA verification accepts both `s` halves (as X.509 and JWS need), so ECDSA signatures are malleable and must never serve as identifiers or de-duplication keys. `jwt` uses this module for ES* / RS* / PS* |
| `mac` | HMAC-SHA256 / HMAC-SHA512 with constant-time verification returning `Result`; `hmac_secret` for a tag that is itself a secret (zeroised) |
| `kdf` | HKDF-SHA256 (extract / expand); PBKDF2-HMAC-SHA256 / SHA512 (RFC 8018, bounded iterations and output, for protocols such as SCRAM that fix it); Argon2id password hashes (PHC strings) and password-derived key-wrapping keys, with parameter bounds |
| `rand` | the workspace's only CSPRNG entry point: bytes, arrays, tokens; a seeded generator for tests behind the `test-util` feature |
| `aead` | versioned, self-describing AEAD envelopes (XChaCha20-Poly1305 by default, AES-256-GCM for interoperability), zeroising keys, key rings with rotation and re-encryption; `aead::raw`: unframed AES-128-GCM / AES-256-GCM with a 12-byte nonce for external formats (XML Encryption), never a default |
| `merkle` | RFC 6962 Merkle trees with inclusion and consistency proofs (RFC 9162 verification) |
| `chain` | versioned hash chains for append-only logs, first-broken-index reporting, read-only legacy link verification |
| `secret` | zeroising secret byte containers |
| `sign` | Ed25519, ML-DSA-65 and ML-DSA-87 (FIPS 204), SLH-DSA (FIPS 205: SHA2 and SHAKE, 128 / 192 / 256, `s` and `f` sets, with this crate's mandatory context passed as the FIPS 205 context), and the hybrids Ed25519+ML-DSA-65 (the default) and Ed25519+ML-DSA-87, in which both halves must verify; Ed25519 public keys must be canonical encodings (RFC 8032 section 5.1.3) of points not of small order; versioned, algorithm-tagged key and signature encodings; a mandatory domain-separation context on every call; key id = digest of the encoded public key; object-safe `Signer` / `Verifier`; `TrustStore` with validity windows and revocation (re-inserting a present key is refused, so a revocation cannot be undone by reloading) that reports which key verified; `sign::quorum`: k-of-n policies and certificates of signatures by distinct registered keys, with an explicit policy for invalid entries, reporting who signed (post-quantum by default, classical members only by opt-in); `sign::frost` (feature `frost-ed25519`): FROST(Ed25519, SHA-512) threshold signatures (RFC 9591) whose result is an ordinary Ed25519 signature, classical only |
| `kem` | X25519, ML-KEM-768 and ML-KEM-1024 (FIPS 203), and the hybrids X25519+ML-KEM-768 (the default) and X25519+ML-KEM-1024, whose combiner binds both shared secrets, both ciphertexts and both public keys; `kem::raw`: unframed X25519 and ML-KEM-768 for external protocols (the TLS hybrid key exchange), never a default; versioned sealed boxes with associated data, anonymous or sender-authenticated (sign-then-encrypt with the recipient bound into the signature) |
| `keystore` | `KeyBackend` trait (generate, import, sign, decapsulate, export public key, list, retire, rotate with old versions kept for verification and decryption; classical keys with raw signatures and RSA-OAEP unwrap; raw (unframed) Ed25519 / ML-DSA / SLH-DSA signatures for external protocols, where raw Ed25519 refuses any message that begins with this crate's signing-transcript prefix so that it can never mint a framed signature; symmetric data keys that never leave the store, for sealing and envelope encryption, and `GeneratedDataKey::new` for back ends whose wrapped format is their own; typed `Remote` errors for a remote key service (unavailable, access denied, throttled, outcome unknown); never returns private keys); `SoftwareKeyStore` (one Argon2id + XChaCha20-Poly1305 wrapped file per key, mode 0600 in a directory kept at 0700, atomic replace, writer lock, documented versioned format, version 1 stores still open; a passphrase check record written atomically with the first key, so a wrong passphrase is a typed error before anything is written; key metadata authenticated before it is reported); `MemoryKeyStore` for tests |
| `external` | **raw, unframed** signatures for formats this crate does not define (X.509, CMS, SAML, NATS, cloud key services), never a default: RSA PKCS#1 v1.5 and PSS (any salt length when verifying) over SHA-256 / 384 / 512, ECDSA on P-256 / P-384 / P-521 with any SHA-2 digest in DER or fixed form, Ed25519 (a caller-held seed, zeroised; refuses messages that begin with this crate's signing prefix), Ed448 (verification only), ML-DSA-44 / 65 / 87 with a caller context (contexts that begin with `legalis-crypto/` are refused) and the FIPS 204 external mu; SHA-1 schemes only under `ExternalKeyPolicy::legacy()`; key import from SPKI, PKCS#8 (RFC 9881 ML-DSA seed and both forms), PKCS#1, SEC1 and raw encodings, with one acceptance policy per key type |
| `jwt` | compact JWS / JWT: HS256 and EdDSA signing; HS256, EdDSA, ES256, ES384, RS256 / RS384 / RS512, PS256 / PS384 / PS512 verification (through `classical`; RSA ≥ 2048 bits) against explicit (key, algorithm) pairs; `none` and algorithm confusion rejected by construction; `exp` / `nbf` / `iat` with leeway and an injected clock, `iss`, `aud`, required claims, size limit, strict base64url and duplicate-member-rejecting JSON; OpenID Connect `at_hash` / `c_hash` for every accepted algorithm (EdDSA with SHA-512); JWK / JWKS (OKP Ed25519, EC P-256 / P-384, RSA, oct) |
| `secp256k1` | ECDSA with RFC 6979 nonces and low-S, verification, public-key recovery, Ethereum addresses with the EIP-55 checksum, EIP-191 `personal_sign` digests, EIP-155 `v` values, EIP-712 typed structured data (strictly parsed, bounded) and its signing digest (for Ethereum / Bitcoin interoperability only) |
| `zk` | zero-knowledge proofs for statute predicates over committed attributes: Pedersen commitments in ristretto255 with hashed generators; attributes as unsigned / signed 64-bit integers, fixed-scale amounts, booleans, dates and text; `Predicate` (comparisons with a constant or between two attributes, intervals, set membership and non-membership, equality, AND / OR / NOT) bound to a `ProofContext` (purpose, statute or record, verifier nonce) in a `Statement`; `prove` / `verify`; sigma protocols with AND / OR composition (`zk::sigma`) and aggregated Bulletproofs range proofs with an independent bit-decomposition cross-check (`zk::range`); the issuer flow (`Credential`, `SignedCommitments`, `Presentation`) on the hybrid signatures of `sign` and a `TrustStore`, with expiry. Sound under the discrete-logarithm assumption in the random-oracle model, so **not** post-quantum sound; hiding is unconditional. No general-purpose proof system (Groth16, PLONK, STARK): what cannot be proven is a typed `Unsupported` error |
| `commit` | salted hash commitments (256-bit salt, domain-separated); selective disclosure: one commitment per named field, an RFC 6962 Merkle root signed with `sign` together with the field count, and disclosures of chosen fields with salts and inclusion proofs; names, positions and the record context are bound. Post-quantum safe; disclosures of one record are linkable |
| `sharing` | Shamir sharing of byte strings over GF(2⁸) (constant time, no tables), plain and authenticated by a salted commitment; Shamir over the prime field of the Ed25519 group order for integers; additive sharing, Beaver triples from a trusted dealer and an in-process n-party harness with sums, products and comparisons by bit decomposition (semi-honest parties) |
| `dp` | differential privacy. Exact samplers for the discrete Laplace and discrete Gaussian distributions (Canonne, Kamath and Steinke 2020), integer arithmetic only, no floating point, driven by the crate's injectable CSPRNG. Mechanisms with explicit sensitivity: Laplace (pure ε), Gaussian (zCDP, or calibrated to (ε, δ)), randomised response, and the exponential mechanism by permute-and-flip (exact Bernoulli draws, no floating-point weights). Real values enter only through an explicit fixed-point `Resolution`. `PrivacyAccountant` for budgets in ε, (ε, δ) with basic or advanced composition, or zCDP ρ (pure costs converted exactly, conversion to (ε, δ)); every charge is checked first and a refusal is a typed `BudgetExhausted` error with the requested and the remaining cost; versioned, strictly parsed state. Helpers: noisy count, sum, mean and histogram with clamping, L2 clipping with Gaussian noise for vectors. Guarantees are per release under the stated sensitivity; timing is not protected |
| `secagg` | secure aggregation by pairwise masking (Bonawitz et al., CCS 2017), active-server variant: roster-signed messages and a consistency-check round. Pairwise mask secrets come from the hybrid KEM (X25519+ML-KEM-768 by default) through HKDF bound to the session (one session is one aggregation round, named by its session id) and both client ids, expanded with ChaCha20; self-mask and mask seeds are Shamir-shared with authenticated shares. Sums of integer and fixed-point vectors modulo 2^k (k ≤ 64) or a 64-bit prime, with overflow checks. Data-in / data-out round state machines for client and server, dropouts up to the threshold (fewer than `t` clients is a typed `QuorumNotReached` error, never a partial sum), an in-process harness with dropouts at every round. Up to 255 clients; no protection against malicious inputs |
| `paillier` | Paillier encryption (3072-bit modulus by default, 2048 at least) with CRT decryption and a fault check; signed integers and fixed-point amounts; ciphertext addition, plaintext addition, scalar multiplication and re-randomisation; a public plaintext bound so that a sum that may have wrapped the modulus is an error. Not post-quantum and not constant time |

## Example

```rust
use legalis_crypto::aead::{AeadAlgorithm, KeyId, KeyRing, SymmetricKey};
use legalis_crypto::canonical::canonical_digest;

fn main() -> Result<(), legalis_crypto::CryptoError> {
    // Content address of a statute, independent of key order and formatting.
    let statute = serde_json::json!({"id": "JP-CIVIL-709", "version": 3});
    let digest = canonical_digest("legalis/core/statute/v1", &statute)?;
    println!("{digest}");

    // Field encryption with rotation.
    let mut ring = KeyRing::new();
    ring.insert_primary(
        KeyId::new("pii:2026-12")?,
        SymmetricKey::generate(AeadAlgorithm::default())?,
    )?;
    let envelope = ring.encrypt(b"123-45-6789", b"person/17")?;
    assert_eq!(ring.decrypt(&envelope, b"person/17")?, b"123-45-6789");
    Ok(())
}
```

Signatures and encryption to a public key (post-quantum hybrid by default):

```rust
use legalis_crypto::kem::{RecipientSecretKey, open_authenticated, seal_authenticated};
use legalis_crypto::sign::{SigningKey, TrustStore, Validity};
use std::time::SystemTime;

fn main() -> Result<(), legalis_crypto::CryptoError> {
    let judge = SigningKey::generate(Default::default())?; // Ed25519 + ML-DSA-65
    let sig = judge.sign("legalis/audit/record/v1", b"ruling 42")?;

    let mut trusted = TrustStore::new();
    trusted.insert(judge.public_key().clone(), Validity::unbounded())?;
    let now = SystemTime::now();
    let who = trusted.verify_at(now, "legalis/audit/record/v1", b"ruling 42", &sig)?;
    assert_eq!(who, judge.key_id());

    let clerk = RecipientSecretKey::generate(Default::default())?; // X25519 + ML-KEM-768
    let sealed = seal_authenticated(clerk.public_key(), &judge, "legalis/docket/v1", b"sealed order", b"case 7")?;
    let (plain, sender) = open_authenticated(&clerk, &trusted.at(now), "legalis/docket/v1", &sealed, b"case 7")?;
    assert_eq!((plain.as_slice(), sender), (&b"sealed order"[..], judge.key_id()));
    Ok(())
}
```

A zero-knowledge proof that an attested attribute satisfies a statute
condition, without showing the attribute:

```rust
use legalis_crypto::sign::{SigningKey, TrustStore, Validity};
use legalis_crypto::zk::{
    Credential, CredentialHeader, CredentialId, Predicate, ProofContext, Statement, Witness,
};
use std::time::{Duration, SystemTime};

fn main() -> Result<(), legalis_crypto::CryptoError> {
    // The municipal office attests the applicant's attributes.
    let office = SigningKey::generate(Default::default())?;
    let mut attributes = Witness::new();
    attributes.commit("age", 34u64)?;
    attributes.commit("prefecture", "Tokyo")?;
    let now = SystemTime::now();
    let header = CredentialHeader::new(
        CredentialId::new("resident-2026-000017")?,
        now,
        now + Duration::from_secs(365 * 86_400),
    )?;
    let credential = Credential::issue(&office, header, attributes)?;

    // The agency asks; the applicant proves; the agency verifies.
    let nonce: [u8; 32] = legalis_crypto::rand::random_array()?;
    let statement = Statement::new(
        Predicate::at_least("age", 18u64)
            .and(Predicate::is_in("prefecture", ["Tokyo", "Kanagawa"])),
        ProofContext::new("legalis/example/housing-benefit/v1", "JP-HOUSING-ACT-12")?
            .with_nonce(nonce)?,
    )?;
    let presentation = credential.present(&statement)?;

    let mut trusted = TrustStore::new();
    trusted.insert(office.public_key().clone(), Validity::unbounded())?;
    presentation.verify(&trusted, SystemTime::now(), &statement)?;
    Ok(())
}
```

The module documentation of `zk` has a "Security model" section written
for the person who decides whether a verified proof can be relied on: what
it means, under which assumptions, what a verifier still learns (the
presentations of one credential are linkable) and what is not provided.
`commit`, `sharing`, `paillier`, `sign::quorum`, `sign::frost`, `dp` and
`secagg` have one too.

## Conventions

* **No fabricated success.** Every function does the real operation or
  returns a typed `CryptoError` (malformed input, verification failed,
  unsupported algorithm or version, with a machine-readable
  `UnsupportedKind`, key not found, not configured, limit exceeded, chain
  broken, privacy budget exhausted, quorum not reached, remote key service
  failure, randomness unavailable, internal). Errors never
  contain secret material.
* **Domain separation.** Purpose-specific hashes go through
  `hash::Transcript` with a tag `legalis/<crate-or-area>/<purpose>/v<N>`.
* **Algorithm agility.** Digests are stored as `<algorithm>:<hex>`;
  ciphertexts as envelopes naming their version, algorithm and key id.
* **Post-quantum transition.** New asymmetric schemes default to a hybrid of
  a classical and a NIST post-quantum algorithm (ML-DSA-65, ML-KEM-768);
  ML-DSA-87 and ML-KEM-1024 are available by explicit choice, and so are
  classical-only keys. `jwt` and `secp256k1` are classical because the
  external protocols they serve are; `paillier` and FROST are classical
  and documented as such. Quorum certificates, commitments, disclosures and
  Shamir sharing are post-quantum safe. `secagg` uses the hybrid KEM and
  hybrid signatures by default; `dp` uses no public-key cryptography.
  The proofs of `zk` are classical too: their privacy does not depend on
  any hardness assumption, but their soundness rests on discrete
  logarithms, and no post-quantum proof system of comparable size is
  standardised. Credentials are signed with the hybrid scheme.

## Not provided in 0.1.7

Consumers that need one of these plan for it: there is no look-alike, and
every public enum is `#[non_exhaustive]`, so adding them later breaks
nothing.

* **JWS signing with ES\* / RS\* / PS\*.** `jwt` verifies them; sign the
  JWS signing input with `classical::ClassicalPrivateKey::sign` or
  `keystore::KeyBackend::sign_raw` instead.
* **JWS `ES512` and P-521 JWKs.** P-521 keys are available in `classical`
  and `external`, not in `jwt`.
* **Multi-prime RSA keys** (private JWK `oth`, more than two primes).
* **PKCS#1 v1.5 encryption, RSA-OAEP with other hashes, ECDH on
  P-256 / P-384 / P-521, and other curves (brainpool).**
* **In `external`:** Ed448 signing, RSA-PSS signing with a salt other than
  the digest length, ML-DSA private keys in the expanded-key-only PKCS#8
  form, and raw SLH-DSA (use `keystore::KeyBackend::sign_raw`): typed
  `Unsupported`.
* **Multibase alphabets other than those listed above** (base2, base8,
  base10, base32hex, base32z, base36, base256emoji, proquint) and `did:key` for other key
  types (X25519, BLS12-381, RSA): typed `Unsupported`.
* **Blind signatures and general-purpose proof systems** (Groth16, PLONK,
  STARK): see the `zk` documentation.

## Features

| Feature | Default | Purpose |
|---|---|---|
| `test-util` | off | `rand::DeterministicRng`, a seeded generator for tests. Enable it in `[dev-dependencies]` only. |
| `frost-ed25519` | off | `sign::frost`, FROST threshold Ed25519 signatures. Classical only. |

## Test vectors

FIPS 180-4 and FIPS 202 examples, published Keccak-256 values, the official
BLAKE3 vectors, RFC 4231 (HMAC), RFC 5869 (HKDF), RFC 9106 (Argon2id),
draft-irtf-cfrg-xchacha (XChaCha20-Poly1305), RFC 8439 (ChaCha20-Poly1305),
the GCM specification's AES-256 cases, RFC 8785 (including every row of
Appendix B and 2,500 values serialised by V8), and RFC 6962 Merkle roots and
proofs computed by an independent implementation.

Asymmetric layer: RFC 8032 (Ed25519), Wycheproof ML-DSA-65 and ML-DSA-87
key generation, deterministic signing and verification, Wycheproof
ML-KEM-768 and ML-KEM-1024 (plus an ML-KEM-1024 cross-implementation round
trip), RFC 7748
(X25519), RFC 7515 Appendix A (HS256, RS256, ES256) and RFC 8037 A.4
(EdDSA) JWS examples, RFC 6979 secp256k1 vectors used by Bitcoin libraries,
the web3.js EIP-191 example, the EIP-55 specification examples, the EIP-155
example transaction and the EIP-712 `Mail` example (type encoding, struct
hashes, domain separator, digest and signature). The vector files and their
extraction script are in `tests/data/`.

Interoperability layer: NIST ACVP-Server SLH-DSA keyGen, sigGen
(deterministic and hedged, external/pure interface) and sigVer vectors for
all twelve parameter sets (ACVP-Server commit `3adf0837`); RFC 6979
Appendix A.2.5 / A.2.6 / A.2.7 (P-256, P-384, P-521); Wycheproof (C2SP commit `cb2308fa`)
ECDSA P-256 / P-384 in DER and P1363 form, RSA PKCS#1 v1.5 and PSS
signatures and RSA-OAEP-SHA256 decryption; RFC 7638 (JWK thumbprint);
keys, signatures and ciphertexts made with OpenSSL 4.1.0, including ECDSA
on P-256 / P-384 / P-521 over SHA-1 and SHA-2 (and ignored tests in which
OpenSSL checks ours, ML-DSA included); RFC 7914 and RFC 7677 (PBKDF2,
SCRAM-SHA-256); the OpenID Connect Core A.3 `at_hash` / `c_hash`; RFC 3174 / RFC 1321 / the RIPEMD-160
authors' vectors; RFC 4648 (base16/32/64), the draft-msporny-base58 examples
and the Bitcoin genesis address (Base58Check), BIP-173 / BIP-350; the multiformats specification
vectors (varint, multibase, multihash), the `did:key` specification
examples, and CIDs computed by kubo 0.43.2 (`tests/data/kubo_cids.txt`,
regenerated by an ignored test that runs kubo in Docker).

Multi-party layer: the RFC 9591 Appendix E.1 FROST(Ed25519, SHA-512) key
shares, signature shares and signature; the FIPS 197 GF(2⁸) products;
Paillier known answers (the textbook example with p = 7, q = 11, and a
64-bit-prime example computed independently).

Privacy layer: the RFC 8439 ChaCha20 block function (mask expansion);
the `dp` samplers are checked by exhaustive enumeration of the random tape
for small parameters (exact probabilities against the closed forms), by
chi-square goodness of fit at significance 0.001 with fixed seeds, and by
a scan proving the sampler source contains no floating point; the
accountant against hand-computed values (cross-checked in Python).

Zero-knowledge layer: RFC 9496 (ristretto255) Appendix A.1 and A.3, and
`tests/data/zk_ristretto255.py`, a from-scratch Python implementation of
the group, the generator derivation, the commitments and a verifier for
version-1 proofs (transcript, sigma protocols, Bulletproofs checked the
textbook way, statement layer). It accepts the frozen proofs made by the
Rust prover and writes them to `tests/data/zk_ristretto255.txt`, which the
Rust tests verify in turn. No published Bulletproofs vector applies: the
existing ones are tied to another transcript construction.

License: Apache-2.0. Part of [Legalis-RS](https://github.com/cool-japan/legalis).
