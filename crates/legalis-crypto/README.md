# legalis-crypto

The single audited home of cryptography for Legalis-RS. Every Legalis crate
that hashes, authenticates, encrypts or proves something does it through
this crate. It is Pure Rust (built on the OxiCrypto stack plus a few
RustCrypto primitives; no C, no assembly, no system libraries) and depends
on no other Legalis crate.

Status (0.1.7): the symmetric and asymmetric layers are implemented. The
advanced layers (`sharing`, `paillier`, `zk`) are reserved, empty modules
that later 0.1.7 work fills in.

## What is in it

| Module | Contents |
|---|---|
| `hash` | SHA-256, SHA-512, SHA3-256, Keccak-256 (Ethereum variant), BLAKE3; `Digest<N>` (hex, serde, constant-time `==`); streaming `Hasher`; `PrefixedDigest` (`"sha256:<hex>"`); `Transcript`, the domain-separated, length-prefixed hasher |
| `canonical` | RFC 8785 JSON Canonicalization Scheme for `serde_json::Value` and any `Serialize`, and `canonical_digest(domain, value)`; `parse_strict` reads JSON text rejecting duplicate members and integers a double cannot hold, so no two texts share a digest |
| `encoding` | strict hex and unpadded base64url |
| `mac` | HMAC-SHA256 / HMAC-SHA512 with constant-time verification returning `Result` |
| `kdf` | HKDF-SHA256 (extract / expand); Argon2id password hashes (PHC strings) and password-derived key-wrapping keys, with parameter bounds |
| `rand` | the workspace's only CSPRNG entry point: bytes, arrays, tokens; a seeded generator for tests behind the `test-util` feature |
| `aead` | versioned, self-describing AEAD envelopes (XChaCha20-Poly1305 by default, AES-256-GCM for interoperability), zeroising keys, key rings with rotation and re-encryption |
| `merkle` | RFC 6962 Merkle trees with inclusion and consistency proofs (RFC 9162 verification) |
| `chain` | versioned hash chains for append-only logs, first-broken-index reporting, read-only legacy link verification |
| `secret` | zeroising secret byte containers |
| `sign` | Ed25519, ML-DSA-65 (FIPS 204) and the default hybrid Ed25519+ML-DSA-65 in which both halves must verify; versioned, algorithm-tagged key and signature encodings; a mandatory domain-separation context on every call; key id = digest of the encoded public key; object-safe `Signer` / `Verifier`; `TrustStore` with validity windows and revocation (re-inserting a present key is refused, so a revocation cannot be undone by reloading) that reports which key verified |
| `kem` | X25519, ML-KEM-768 (FIPS 203) and the default hybrid X25519+ML-KEM-768, whose combiner binds both shared secrets, both ciphertexts and both public keys; versioned sealed boxes with associated data, anonymous or sender-authenticated (sign-then-encrypt with the recipient bound into the signature) |
| `keystore` | `KeyBackend` trait (generate, import, sign, decapsulate, export public key, list, retire; never returns private keys); `SoftwareKeyStore` (one Argon2id + XChaCha20-Poly1305 wrapped file per key, mode 0600 in a directory kept at 0700, atomic replace, writer lock, documented versioned format); `MemoryKeyStore` for tests |
| `jwt` | compact JWS / JWT: HS256 and EdDSA signing; HS256, EdDSA, ES256, RS256, PS256 verification (RSA ≥ 2048 bits) against explicit (key, algorithm) pairs; `none` and algorithm confusion rejected by construction; `exp` / `nbf` / `iat` with leeway and an injected clock, `iss`, `aud`, required claims, size limit, strict base64url and duplicate-member-rejecting JSON; JWK / JWKS (OKP Ed25519, EC P-256, RSA, oct) |
| `secp256k1` | ECDSA with RFC 6979 nonces and low-S, verification, public-key recovery, Ethereum addresses with the EIP-55 checksum, EIP-191 `personal_sign` digests (for Ethereum / Bitcoin interoperability only) |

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

## Conventions

* **No fabricated success.** Every function does the real operation or
  returns a typed `CryptoError` (malformed input, verification failed,
  unsupported algorithm or version, key not found, not configured, limit
  exceeded, chain broken, randomness unavailable, internal). Errors never
  contain secret material.
* **Domain separation.** Purpose-specific hashes go through
  `hash::Transcript` with a tag `legalis/<crate-or-area>/<purpose>/v<N>`.
* **Algorithm agility.** Digests are stored as `<algorithm>:<hex>`;
  ciphertexts as envelopes naming their version, algorithm and key id.
* **Post-quantum transition.** New asymmetric schemes default to a hybrid of
  a classical and a NIST post-quantum algorithm (ML-DSA-65, ML-KEM-768);
  classical-only keys are available by explicit choice. `jwt` and
  `secp256k1` are classical because the external protocols they serve are.

## Features

| Feature | Default | Purpose |
|---|---|---|
| `test-util` | off | `rand::DeterministicRng`, a seeded generator for tests. Enable it in `[dev-dependencies]` only. |

## Test vectors

FIPS 180-4 and FIPS 202 examples, published Keccak-256 values, the official
BLAKE3 vectors, RFC 4231 (HMAC), RFC 5869 (HKDF), RFC 9106 (Argon2id),
draft-irtf-cfrg-xchacha (XChaCha20-Poly1305), RFC 8439 (ChaCha20-Poly1305),
the GCM specification's AES-256 cases, RFC 8785 (including every row of
Appendix B and 2,500 values serialised by V8), and RFC 6962 Merkle roots and
proofs computed by an independent implementation.

Asymmetric layer: RFC 8032 (Ed25519), Wycheproof ML-DSA-65 key generation,
deterministic signing and verification, Wycheproof ML-KEM-768, RFC 7748
(X25519), RFC 7515 Appendix A (HS256, RS256, ES256) and RFC 8037 A.4
(EdDSA) JWS examples, RFC 6979 secp256k1 vectors used by Bitcoin libraries,
the web3.js EIP-191 example and the EIP-55 specification examples. The
vector files and their extraction script are in `tests/data/`.

License: Apache-2.0. Part of [Legalis-RS](https://github.com/cool-japan/legalis).
