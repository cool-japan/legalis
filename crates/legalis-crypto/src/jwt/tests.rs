//! RFC 7515 / RFC 8037 vectors and the attack suite.

use std::sync::Arc;
use std::time::Duration;

use oxicrypto_sig::{EcdsaP256Signer, RsaPssSha256Signer, SignatureFormat};
use serde_json::{Value, json};

use super::*;
use crate::CryptoError;
use crate::encoding::{base64url_decode, base64url_encode};
use crate::mac::hmac_sha256;
use crate::sign::primitives::ed25519_sign;
use crate::sign::{SignatureAlgorithm, SigningKey};

const VECTORS: &str = include_str!("../../tests/data/jws_rfc_vectors.txt");
/// One second before the RFC 7515 example tokens expire (exp 1300819380).
const RFC_NOW: u64 = 1_300_819_379;

struct Vector {
    jwk: Value,
    token: String,
}

fn vector(label: &str) -> Vector {
    let line = VECTORS
        .lines()
        .find(|l| l.split(' ').next() == Some(label))
        .unwrap();
    let mut it = line.splitn(3, ' ');
    it.next();
    let jwk: Value = serde_json::from_str(it.next().unwrap()).unwrap();
    let rest = it.next().unwrap();
    let token = rest.split(' ').next().unwrap().to_owned();
    Vector { jwk, token }
}

fn jwk_of(v: &Value) -> Jwk {
    Jwk::from_json(&v.to_string()).unwrap()
}

fn public_part(v: &Value) -> Value {
    let mut m = v.as_object().unwrap().clone();
    for k in ["d", "p", "q", "dp", "dq", "qi"] {
        m.remove(k);
    }
    Value::Object(m)
}

fn verifier_for(key: VerificationKey, now: u64) -> JwtVerifier {
    JwtVerifier::new(Validation::new())
        .with_key(key)
        .with_clock(Arc::new(FixedClock::new(now)))
}

fn b64(v: &Value, field: &str) -> Vec<u8> {
    base64url_decode(v[field].as_str().unwrap()).unwrap()
}

fn der_len(out: &mut Vec<u8>, len: usize) {
    if len < 0x80 {
        out.push(len as u8);
    } else {
        let bytes = len.to_be_bytes();
        let skip = bytes.iter().take_while(|&&b| b == 0).count();
        out.push(0x80 | (bytes.len() - skip) as u8);
        out.extend_from_slice(&bytes[skip..]);
    }
}

fn der_uint(out: &mut Vec<u8>, magnitude: &[u8]) {
    let pad = magnitude.first().is_some_and(|&b| b & 0x80 != 0);
    out.push(0x02);
    der_len(out, magnitude.len() + usize::from(pad));
    if pad {
        out.push(0);
    }
    out.extend_from_slice(magnitude);
}

/// `RSAPublicKey ::= SEQUENCE { n, e }` (PKCS #1) DER.
fn rsa_public_der(n: &[u8], e: &[u8]) -> Vec<u8> {
    let mut body = Vec::new();
    der_uint(&mut body, n);
    der_uint(&mut body, e);
    let mut der = vec![0x30];
    der_len(&mut der, body.len());
    der.extend_from_slice(&body);
    der
}

/// `RSAPrivateKey` (PKCS #1) DER from the RFC 7515 A.2 private JWK.
fn rsa_private_der(jwk: &Value) -> Vec<u8> {
    let mut body = vec![0x02, 0x01, 0x00];
    for f in ["n", "e", "d", "p", "q", "dp", "dq", "qi"] {
        der_uint(&mut body, &b64(jwk, f));
    }
    let mut der = vec![0x30];
    der_len(&mut der, body.len());
    der.extend_from_slice(&body);
    der
}

/// Builds `header.payload.signature` with an arbitrary header and an HMAC.
fn hs256_token(secret: &[u8], header: &str, payload: &str) -> String {
    let input = format!(
        "{}.{}",
        base64url_encode(header.as_bytes()),
        base64url_encode(payload.as_bytes())
    );
    let tag = hmac_sha256(secret, input.as_bytes()).unwrap();
    format!("{input}.{}", base64url_encode(tag.as_ref()))
}

fn ed25519_token(seed: &[u8; 32], header: &str, payload: &str) -> String {
    let input = format!(
        "{}.{}",
        base64url_encode(header.as_bytes()),
        base64url_encode(payload.as_bytes())
    );
    let sig = ed25519_sign(seed, input.as_bytes()).unwrap();
    format!("{input}.{}", base64url_encode(&sig))
}

fn es256_token(scalar: &[u8], header: &str, payload: &str) -> String {
    let input = format!(
        "{}.{}",
        base64url_encode(header.as_bytes()),
        base64url_encode(payload.as_bytes())
    );
    let sig = EcdsaP256Signer::from_bytes(scalar)
        .unwrap()
        .sign_fmt(input.as_bytes(), SignatureFormat::Raw)
        .unwrap();
    format!("{input}.{}", base64url_encode(&sig))
}

fn replace_signature(token: &str, sig: &[u8]) -> String {
    let cut = token.rfind('.').unwrap();
    format!("{}.{}", &token[..cut], base64url_encode(sig))
}

fn signature_of(token: &str) -> Vec<u8> {
    base64url_decode(&token[token.rfind('.').unwrap() + 1..]).unwrap()
}

// ---------------------------------------------------------------- vectors

#[test]
fn rfc7515_a1_hs256() {
    let v = vector("HS256");
    let key = VerificationKey::from_jwk(&jwk_of(&v.jwk), JwsAlgorithm::Hs256).unwrap();
    let t = verifier_for(key, RFC_NOW).verify(&v.token).unwrap();
    assert_eq!(t.algorithm(), JwsAlgorithm::Hs256);
    assert_eq!(t.claims()["iss"], "joe");
    assert_eq!(t.claims()["http://example.com/is_root"], true);
    assert_eq!(t.header()["typ"], "JWT");
}

#[test]
fn rfc7515_a2_rs256() {
    let v = vector("RS256");
    let key = VerificationKey::from_jwk(&jwk_of(&v.jwk), JwsAlgorithm::Rs256).unwrap();
    assert_eq!(key.rsa_bits(), Some(2048));
    let t = verifier_for(key, RFC_NOW).verify(&v.token).unwrap();
    assert_eq!(t.claims()["exp"], 1_300_819_380);
    assert_eq!(signature_of(&v.token)[..3], [112, 46, 33]);
}

#[test]
fn rfc7515_a3_es256() {
    let v = vector("ES256");
    let key = VerificationKey::from_jwk(&jwk_of(&v.jwk), JwsAlgorithm::Es256).unwrap();
    let t = verifier_for(key, RFC_NOW).verify(&v.token).unwrap();
    assert_eq!(t.algorithm(), JwsAlgorithm::Es256);
}

#[test]
fn rfc8037_a4_eddsa() {
    let v = vector("EdDSA");
    let key = VerificationKey::from_jwk(&jwk_of(&v.jwk), JwsAlgorithm::EdDsa).unwrap();
    let jws = verifier_for(key, RFC_NOW).verify_jws(&v.token).unwrap();
    assert_eq!(jws.payload(), b"Example of Ed25519 signing");
    // Signing the raw JWS signing input reproduces the RFC signature.
    let line = VECTORS.lines().find(|l| l.starts_with("EdDSA ")).unwrap();
    let d = base64url_decode(line.rsplit(' ').next().unwrap()).unwrap();
    let seed: [u8; 32] = d.try_into().unwrap();
    let input = &v.token[..v.token.rfind('.').unwrap()];
    assert_eq!(
        ed25519_sign(&seed, input.as_bytes()).unwrap().to_vec(),
        signature_of(&v.token)
    );
    // And the public key derived from d is the JWK's x.
    let sk = SigningKey::from_ed25519_seed(&seed).unwrap();
    let signer = JwtSigner::ed25519(&sk).unwrap();
    let derived = signer.verification_key().unwrap();
    verifier_for(derived, RFC_NOW).verify_jws(&v.token).unwrap();
}

#[test]
fn ps256_and_es256_round_trips_with_rfc_keys() {
    let rsa = vector("RSA-PRIVATE").jwk;
    let der = rsa_private_der(&rsa);
    let header = r#"{"alg":"PS256","kid":"r1"}"#;
    let payload = r#"{"sub":"x","exp":2000000000}"#;
    let input = format!(
        "{}.{}",
        base64url_encode(header.as_bytes()),
        base64url_encode(payload.as_bytes())
    );
    let sig = RsaPssSha256Signer::from_pkcs1_der(&der)
        .unwrap()
        .sign(input.as_bytes())
        .unwrap();
    let token = format!("{input}.{}", base64url_encode(&sig));
    let pub_jwk = jwk_of(&public_part(&rsa));
    let ps = VerificationKey::from_jwk(&pub_jwk, JwsAlgorithm::Ps256)
        .unwrap()
        .with_kid("r1");
    let t = verifier_for(ps, 1_900_000_000).verify(&token).unwrap();
    assert_eq!(t.algorithm(), JwsAlgorithm::Ps256);
    assert_eq!(t.kid(), Some("r1"));
    // The same key configured only for RS256 does not accept PS256.
    let rs = VerificationKey::from_jwk(&pub_jwk, JwsAlgorithm::Rs256)
        .unwrap()
        .with_kid("r1");
    assert!(
        verifier_for(rs, 1_900_000_000)
            .verify(&token)
            .unwrap_err()
            .is_key_not_found()
    );

    let ec = vector("EC-PRIVATE").jwk;
    let token = es256_token(&b64(&ec, "d"), r#"{"alg":"ES256"}"#, payload);
    let key = VerificationKey::from_jwk(&jwk_of(&public_part(&ec)), JwsAlgorithm::Es256).unwrap();
    verifier_for(key, 1_900_000_000).verify(&token).unwrap();
}

#[test]
fn signer_round_trips_and_refuses_hybrid_keys() {
    let secret = [9u8; 32];
    let s = JwtSigner::hs256(&secret).unwrap().with_kid("h");
    let token = s.sign(&json!({"exp": 50, "n": 1})).unwrap();
    let t = verifier_for(s.verification_key().unwrap(), 10)
        .verify(&token)
        .unwrap();
    assert_eq!(t.claims_as::<Value>().unwrap()["n"], 1);
    assert_eq!(t.header()["kid"], "h");
    assert!(JwtSigner::hs256(&[1u8; 31]).unwrap_err().is_malformed());
    assert!(s.sign(&json!([1])).unwrap_err().is_malformed());
    let hybrid = SigningKey::generate(SignatureAlgorithm::Ed25519MlDsa65).unwrap();
    assert!(JwtSigner::ed25519(&hybrid).unwrap_err().is_unsupported());
    assert!(format!("{s:?}").contains("HS256"));
    assert!(!format!("{s:?}").contains("9, 9"));
}

// ---------------------------------------------------------------- attacks

fn hs_verifier(secret: &[u8], now: u64, validation: Validation) -> JwtVerifier {
    JwtVerifier::new(validation)
        .with_key(VerificationKey::hs256(secret).unwrap().with_kid("k1"))
        .with_clock(Arc::new(FixedClock::new(now)))
}

const SECRET: [u8; 32] = [0x42; 32];

#[test]
fn alg_none_and_unknown_algorithms_are_rejected() {
    let v = hs_verifier(&SECRET, 0, Validation::new().require_exp(false));
    for alg in ["none", "None", "NONE", "hs256", "HS512", "ES256K", ""] {
        let header = format!(r#"{{"alg":"{alg}"}}"#);
        let input = format!(
            "{}.{}",
            base64url_encode(header.as_bytes()),
            base64url_encode(b"{}")
        );
        for sig in ["", "AAAA"] {
            let err = v.verify(&format!("{input}.{sig}")).unwrap_err();
            assert!(err.is_unsupported(), "{alg}: {err}");
        }
    }
    let err = v
        .verify(&hs256_token(&SECRET, r#"{"alg":7}"#, "{}"))
        .unwrap_err();
    assert!(err.is_malformed());
    let err = v.verify(&hs256_token(&SECRET, r#"{}"#, "{}")).unwrap_err();
    assert!(err.is_malformed());
}

#[test]
fn algorithm_confusion_is_impossible() {
    // The attacker signs HS256 with the RSA public key (as bytes, PKCS#1
    // DER, or the JWK text) as the HMAC secret.
    let v = vector("RS256");
    let jwk = jwk_of(&v.jwk);
    let verifier = verifier_for(
        VerificationKey::from_jwk(&jwk, JwsAlgorithm::Rs256).unwrap(),
        RFC_NOW,
    );
    let payload = r#"{"iss":"joe","exp":1300819380}"#;
    for secret in [
        b64(&v.jwk, "n"),
        rsa_public_der(&b64(&v.jwk, "n"), &b64(&v.jwk, "e")),
        v.jwk.to_string().into_bytes(),
    ] {
        let forged = hs256_token(&secret, r#"{"alg":"HS256"}"#, payload);
        assert!(verifier.verify(&forged).unwrap_err().is_key_not_found());
    }
    // A public key can never be configured as an HMAC key.
    for alg in [
        JwsAlgorithm::Hs256,
        JwsAlgorithm::Es256,
        JwsAlgorithm::EdDsa,
    ] {
        assert!(VerificationKey::from_jwk(&jwk, alg).is_err());
    }
    let ed = jwk_of(&vector("EdDSA").jwk);
    assert!(VerificationKey::from_jwk(&ed, JwsAlgorithm::Hs256).is_err());
    // An oct key can only be HS256.
    let oct = jwk_of(&vector("HS256").jwk);
    assert!(VerificationKey::from_jwk(&oct, JwsAlgorithm::Rs256).is_err());
    assert!(VerificationKey::rsa(JwsAlgorithm::Hs256, &b64(&v.jwk, "n"), &[1, 0, 1]).is_err());
    // A JWK that names one algorithm cannot be configured for another.
    let mut declared = v.jwk.clone();
    declared["alg"] = json!("PS256");
    assert!(VerificationKey::from_jwk(&jwk_of(&declared), JwsAlgorithm::Rs256).is_err());
    // EdDSA key configured; a token claiming ES256 finds no key.
    let ed_key = VerificationKey::from_jwk(&ed, JwsAlgorithm::EdDsa).unwrap();
    let es = vector("ES256").token;
    assert!(
        verifier_for(ed_key, RFC_NOW)
            .verify(&es)
            .unwrap_err()
            .is_key_not_found()
    );
}

#[test]
fn kid_selects_only_configured_keys() {
    let other = [0x24u8; 32];
    let v = JwtVerifier::new(Validation::new())
        .with_key(VerificationKey::hs256(&SECRET).unwrap().with_kid("k1"))
        .with_key(VerificationKey::hs256(&other).unwrap().with_kid("k2"))
        .with_clock(Arc::new(FixedClock::new(0)));
    let p = r#"{"exp":10}"#;
    assert_eq!(
        v.verify(&hs256_token(&SECRET, r#"{"alg":"HS256","kid":"k1"}"#, p))
            .unwrap()
            .kid(),
        Some("k1")
    );
    // Right key, wrong kid: the k2 key is the only candidate and fails.
    let err = v
        .verify(&hs256_token(&SECRET, r#"{"alg":"HS256","kid":"k2"}"#, p))
        .unwrap_err();
    assert!(err.is_verification_failure());
    // Unknown kid: no candidate at all.
    for kid in ["k3", "", "K1", "../k1"] {
        let header = format!(r#"{{"alg":"HS256","kid":"{kid}"}}"#);
        assert!(
            v.verify(&hs256_token(&SECRET, &header, p))
                .unwrap_err()
                .is_key_not_found()
        );
    }
    // Non-string kid.
    let err = v
        .verify(&hs256_token(&SECRET, r#"{"alg":"HS256","kid":1}"#, p))
        .unwrap_err();
    assert!(err.is_malformed());
    // No kid: every key of the algorithm is a candidate.
    assert_eq!(
        v.verify(&hs256_token(&other, r#"{"alg":"HS256"}"#, p))
            .unwrap()
            .kid(),
        Some("k2")
    );
    // Embedded keys are never used.
    let attacker = [0x99u8; 32];
    let header = format!(
        r#"{{"alg":"HS256","jwk":{{"kty":"oct","k":"{}"}},"jku":"https://evil.example/jwks"}}"#,
        base64url_encode(&attacker)
    );
    assert!(
        v.verify(&hs256_token(&attacker, &header, p))
            .unwrap_err()
            .is_verification_failure()
    );
}

#[test]
fn time_claims_with_leeway_and_injected_clock() {
    let token = hs256_token(
        &SECRET,
        r#"{"alg":"HS256"}"#,
        r#"{"exp":1000,"nbf":500,"iat":400}"#,
    );
    let at = |now: u64| {
        hs_verifier(
            &SECRET,
            now,
            Validation::new().leeway(Duration::from_secs(10)),
        )
    };
    at(500).verify(&token).unwrap();
    at(1009).verify(&token).unwrap();
    let expired = at(1010).verify(&token).unwrap_err();
    assert!(matches!(
        expired,
        CryptoError::ClaimRejected { claim: "exp", .. }
    ));
    at(490).verify(&token).unwrap();
    let early = at(489).verify(&token).unwrap_err();
    assert!(matches!(
        early,
        CryptoError::ClaimRejected { claim: "nbf", .. }
    ));

    let future_iat = hs256_token(&SECRET, r#"{"alg":"HS256"}"#, r#"{"exp":5000,"iat":3000}"#);
    let err = at(1000).verify(&future_iat).unwrap_err();
    assert!(matches!(
        err,
        CryptoError::ClaimRejected { claim: "iat", .. }
    ));

    let no_exp = hs256_token(&SECRET, r#"{"alg":"HS256"}"#, r#"{"sub":"a"}"#);
    assert!(at(0).verify(&no_exp).unwrap_err().is_claim_rejected());
    hs_verifier(&SECRET, 0, Validation::new().require_exp(false))
        .verify(&no_exp)
        .unwrap();
    for bad in [
        r#"{"exp":"1000"}"#,
        r#"{"exp":-1}"#,
        r#"{"exp":1.5}"#,
        r#"{"exp":null}"#,
    ] {
        let t = hs256_token(&SECRET, r#"{"alg":"HS256"}"#, bad);
        assert!(at(0).verify(&t).unwrap_err().is_claim_rejected(), "{bad}");
    }
    // The real clock is used by default.
    let v = JwtVerifier::new(Validation::new()).with_key(VerificationKey::hs256(&SECRET).unwrap());
    assert!(v.verify(&token).unwrap_err().is_claim_rejected());
}

#[test]
fn issuer_audience_and_required_claims() {
    let tok = |payload: &str| hs256_token(&SECRET, r#"{"alg":"HS256"}"#, payload);
    let strict = Validation::new()
        .issuer("https://idp.example")
        .audience("legalis")
        .require_claim("sub");
    let v = hs_verifier(&SECRET, 0, strict);
    v.verify(&tok(
        r#"{"exp":9,"iss":"https://idp.example","aud":"legalis","sub":"a"}"#,
    ))
    .unwrap();
    v.verify(&tok(
        r#"{"exp":9,"iss":"https://idp.example","aud":["x","legalis"],"sub":"a"}"#,
    ))
    .unwrap();
    let cases = [
        (
            r#"{"exp":9,"iss":"https://idp.example","aud":"other","sub":"a"}"#,
            "aud",
        ),
        (
            r#"{"exp":9,"iss":"https://idp.example","aud":["x","y"],"sub":"a"}"#,
            "aud",
        ),
        (
            r#"{"exp":9,"iss":"https://idp.example","aud":[],"sub":"a"}"#,
            "aud",
        ),
        (
            r#"{"exp":9,"iss":"https://idp.example","aud":[1],"sub":"a"}"#,
            "aud",
        ),
        (r#"{"exp":9,"iss":"https://idp.example","sub":"a"}"#, "aud"),
        (
            r#"{"exp":9,"iss":"https://evil.example","aud":"legalis","sub":"a"}"#,
            "iss",
        ),
        (r#"{"exp":9,"aud":"legalis","sub":"a"}"#, "iss"),
        (
            r#"{"exp":9,"iss":["https://idp.example"],"aud":"legalis","sub":"a"}"#,
            "iss",
        ),
        (
            r#"{"exp":9,"iss":"https://idp.example","aud":"legalis"}"#,
            "required",
        ),
    ];
    for (payload, claim) in cases {
        match v.verify(&tok(payload)).unwrap_err() {
            CryptoError::ClaimRejected { claim: c, .. } => assert_eq!(c, claim, "{payload}"),
            other => panic!("{payload}: {other}"),
        }
    }
    // A token addressed to an audience is rejected by a recipient that has
    // none configured.
    let plain = hs_verifier(&SECRET, 0, Validation::new());
    assert!(
        plain
            .verify(&tok(r#"{"exp":9,"aud":"legalis"}"#))
            .unwrap_err()
            .is_claim_rejected()
    );
    // typ check.
    let typed = hs_verifier(&SECRET, 0, Validation::new().typ("JWT"));
    typed
        .verify(&hs256_token(
            &SECRET,
            r#"{"alg":"HS256","typ":"jwt"}"#,
            r#"{"exp":9}"#,
        ))
        .unwrap();
    assert!(
        typed
            .verify(&hs256_token(
                &SECRET,
                r#"{"alg":"HS256","typ":"at+jwt"}"#,
                r#"{"exp":9}"#
            ))
            .is_err()
    );
}

#[test]
fn truncated_reencoded_and_malformed_tokens() {
    let v = vector("RS256");
    let verifier = verifier_for(
        VerificationKey::from_jwk(&jwk_of(&v.jwk), JwsAlgorithm::Rs256).unwrap(),
        RFC_NOW,
    );
    let sig = signature_of(&v.token);
    // Truncated or extended signature.
    for bad in [
        &sig[..255],
        &sig[1..],
        &[sig.as_slice(), &[0]].concat()[..],
        &[][..],
    ] {
        let t = replace_signature(&v.token, bad);
        assert!(verifier.verify(&t).unwrap_err().is_verification_failure());
    }
    // Leading-zero re-encoding of the RSA signature integer.
    let mut padded = vec![0u8];
    padded.extend_from_slice(&sig);
    assert!(
        verifier
            .verify(&replace_signature(&v.token, &padded))
            .is_err()
    );
    // Truncated token text.
    let t = &v.token[..v.token.len() - 1];
    assert!(verifier.verify(t).is_err());
    // Base64 re-encodings: padding, standard alphabet, non-zero trailing bits.
    let padded_text = format!("{}==", v.token);
    assert!(verifier.verify(&padded_text).unwrap_err().is_malformed());
    let std_alpha = v.token.replace('-', "+").replace('_', "/");
    assert_ne!(std_alpha, v.token);
    assert!(verifier.verify(&std_alpha).unwrap_err().is_malformed());
    // RS256 signature is 256 bytes: 342 chars + 2 trailing bits; flip one.
    let last = v.token.chars().last().unwrap();
    let alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let idx = alphabet.find(last).unwrap();
    let flipped = alphabet.as_bytes()[idx ^ 1] as char;
    let t = format!("{}{flipped}", &v.token[..v.token.len() - 1]);
    assert!(verifier.verify(&t).unwrap_err().is_malformed());
    // Segment structure.
    let parts: Vec<&str> = v.token.split('.').collect();
    for bad in [
        format!("{}.{}", parts[0], parts[1]),
        format!("{}.{}.{}.", parts[0], parts[1], parts[2]),
        format!("{}.{}.{}.x.y", parts[0], parts[1], parts[2]),
        format!(" {}", v.token),
        String::new(),
    ] {
        assert!(verifier.verify(&bad).unwrap_err().is_malformed(), "{bad}");
    }
    // Payload altered (signature no longer matches).
    let altered = hs256_token(&SECRET, r#"{"alg":"RS256"}"#, r#"{"exp":1300819380}"#);
    let t = format!("{}.{}", &altered[..altered.rfind('.').unwrap()], parts[2]);
    assert!(verifier.verify(&t).unwrap_err().is_verification_failure());
}

#[test]
fn oversized_tokens_and_duplicate_members() {
    let v = hs_verifier(&SECRET, 0, Validation::new().max_token_len(256));
    let big = hs256_token(
        &SECRET,
        r#"{"alg":"HS256"}"#,
        &format!(r#"{{"exp":9,"pad":"{}"}}"#, "a".repeat(300)),
    );
    assert!(matches!(
        v.verify(&big),
        Err(CryptoError::LimitExceeded { .. })
    ));
    // The limit is checked before any decoding.
    let junk = "!".repeat(257);
    assert!(matches!(
        v.verify(&junk),
        Err(CryptoError::LimitExceeded { .. })
    ));

    let dup_header = hs256_token(&SECRET, r#"{"alg":"HS256","alg":"none"}"#, r#"{"exp":9}"#);
    assert!(v.verify(&dup_header).unwrap_err().is_malformed());
    let dup_claim = hs256_token(
        &SECRET,
        r#"{"alg":"HS256"}"#,
        r#"{"exp":9,"sub":"a","sub":"b"}"#,
    );
    assert!(v.verify(&dup_claim).unwrap_err().is_malformed());
    let crit = hs256_token(
        &SECRET,
        r#"{"alg":"HS256","crit":["exp"],"exp":1}"#,
        r#"{"exp":9}"#,
    );
    assert!(v.verify(&crit).unwrap_err().is_malformed());
    let not_object = hs256_token(&SECRET, r#"{"alg":"HS256"}"#, r#"[1,2]"#);
    assert!(v.verify(&not_object).unwrap_err().is_malformed());
    let not_json = hs256_token(&SECRET, r#"{"alg":"HS256"}"#, "exp=9");
    assert!(v.verify(&not_json).unwrap_err().is_malformed());
    // No keys configured.
    let empty = JwtVerifier::new(Validation::new());
    assert!(empty.verify("a.b.c").unwrap_err().is_not_configured());
}

/// P-256 group order.
const P256_N: [u8; 32] = [
    0xff, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    0xbc, 0xe6, 0xfa, 0xad, 0xa7, 0x17, 0x9e, 0x84, 0xf3, 0xb9, 0xca, 0xc2, 0xfc, 0x63, 0x25, 0x51,
];

fn sub_be(a: &[u8; 32], b: &[u8]) -> [u8; 32] {
    let mut out = [0u8; 32];
    let mut borrow = 0i16;
    for i in (0..32).rev() {
        let mut d = i16::from(a[i]) - i16::from(b[i]) - borrow;
        borrow = 0;
        if d < 0 {
            d += 256;
            borrow = 1;
        }
        out[i] = d as u8;
    }
    out
}

fn der_ecdsa(r: &[u8], s: &[u8]) -> Vec<u8> {
    let mut body = Vec::new();
    der_uint(&mut body, r);
    der_uint(&mut body, s);
    let mut der = vec![0x30];
    der_len(&mut der, body.len());
    der.extend_from_slice(&body);
    der
}

#[test]
fn non_canonical_es256_signatures_are_rejected() {
    let v = vector("ES256");
    let verifier = verifier_for(
        VerificationKey::from_jwk(&jwk_of(&v.jwk), JwsAlgorithm::Es256).unwrap(),
        RFC_NOW,
    );
    let sig = signature_of(&v.token);
    let (r, s) = sig.split_at(32);
    let mut bad: Vec<Vec<u8>> = vec![
        der_ecdsa(r, s),
        sig[..63].to_vec(),
        [sig.as_slice(), &[0]].concat(),
        [&[0u8][..], &sig].concat(),
        vec![0u8; 64],
        [r, &[0u8; 32][..]].concat(),
        [&P256_N[..], s].concat(),
        [r, &P256_N[..]].concat(),
        [&[0xffu8; 32][..], s].concat(),
    ];
    // r + n and s + n do not fit 32 bytes; r ≥ n is covered above. Also a
    // 66-byte (P-521-sized) signature.
    bad.push(vec![1u8; 66]);
    for b in bad {
        let t = replace_signature(&v.token, &b);
        assert!(
            verifier.verify(&t).unwrap_err().is_verification_failure(),
            "{b:02x?}"
        );
    }
    // High-S (n − s) is a valid ECDSA signature: accepted, as documented.
    let high_s = [r, &sub_be(&P256_N, s)[..]].concat();
    verifier
        .verify(&replace_signature(&v.token, &high_s))
        .unwrap();
}

// ---------------------------------------------------------------- JWK / JWKS

#[test]
fn jwk_parsing_is_strict() {
    let ed = vector("EdDSA").jwk;
    let ok = jwk_of(&ed);
    assert_eq!(ok.kty(), "OKP");
    assert_eq!(Jwk::from_json(&ok.to_json_value().to_string()).unwrap(), ok);
    let rejects = [
        r#"{"kty":"OKP","crv":"Ed25519","x":"11qYAYKxCrfVS_7TyWQHOg7hcvPapiMlrwIaaPcHURo","x":"AA"}"#,
        r#"{"kty":"OKP","crv":"Ed25519","x":"11qYAYKxCrfVS_7TyWQHOg7hcvPapiMlrwIaaPcHUR"}"#,
        r#"{"kty":"OKP","crv":"Ed25519","x":"11qYAYKxCrfVS_7TyWQHOg7hcvPapiMlrwIaaPcHURo="}"#,
        r#"{"kty":"OKP","crv":"Ed25519"}"#,
        r#"{"kty":"EC","crv":"P-256","x":"AA","y":"AA"}"#,
        r#"{"kty":"RSA","n":"AQAB"}"#,
        r#"{"kty":"oct"}"#,
        r#"{"crv":"Ed25519"}"#,
        r#"{"kty":1}"#,
        r#"{"kty":"OKP","crv":"Ed25519","x":"11qYAYKxCrfVS_7TyWQHOg7hcvPapiMlrwIaaPcHURo","kid":5}"#,
        r#"[]"#,
    ];
    for r in rejects {
        assert!(Jwk::from_json(r).unwrap_err().is_malformed(), "{r}");
    }
    for r in [
        r#"{"kty":"OKP","crv":"X25519","x":"AA"}"#,
        r#"{"kty":"EC","crv":"secp256k1"}"#,
    ] {
        assert!(Jwk::from_json(r).unwrap_err().is_unsupported(), "{r}");
    }
    // Private members on asymmetric keys.
    for full in [
        vector("EdDSA").jwk,
        vector("RSA-PRIVATE").jwk,
        vector("EC-PRIVATE").jwk,
    ] {
        let mut full = full;
        if full["kty"] == "OKP" {
            full["d"] = json!("nWGxne_9WmC6hEr0kuwsxERJxWl7MmkZcDusAxyuf2A");
        }
        assert!(
            Jwk::from_json(&full.to_string())
                .unwrap_err()
                .is_malformed()
        );
    }
    // A key that is not on the curve / small order fails when configured.
    let off_curve = json!({"kty":"EC","crv":"P-256","x":base64url_encode(&[1u8;32]),"y":base64url_encode(&[2u8;32])});
    assert!(VerificationKey::from_jwk(&jwk_of(&off_curve), JwsAlgorithm::Es256).is_err());
    let small = json!({"kty":"OKP","crv":"Ed25519","x":base64url_encode(&[0u8;32])});
    assert!(VerificationKey::from_jwk(&jwk_of(&small), JwsAlgorithm::EdDsa).is_err());
    // use / key_ops.
    let mut enc = ed.clone();
    enc["use"] = json!("enc");
    assert!(VerificationKey::from_jwk(&jwk_of(&enc), JwsAlgorithm::EdDsa).is_err());
    let mut ops = ed.clone();
    ops["key_ops"] = json!(["sign"]);
    assert!(VerificationKey::from_jwk(&jwk_of(&ops), JwsAlgorithm::EdDsa).is_err());
    ops["key_ops"] = json!(["verify"]);
    VerificationKey::from_jwk(&jwk_of(&ops), JwsAlgorithm::EdDsa).unwrap();
    assert!(Jwk::from_json(&"x".repeat(MAX_JWKS_LEN + 1)).is_err());
}

#[test]
fn rsa_keys_below_2048_bits_are_rejected() {
    let rsa = vector("RS256").jwk;
    let n = b64(&rsa, "n");
    let short = json!({"kty":"RSA","n":base64url_encode(&n[..128]),"e":"AQAB"});
    assert!(
        VerificationKey::from_jwk(&jwk_of(&short), JwsAlgorithm::Rs256)
            .unwrap_err()
            .is_malformed()
    );
    let set = JwkSet::from_json(&json!({"keys":[short]}).to_string()).unwrap();
    assert!(
        JwtVerifier::new(Validation::new())
            .with_jwk_set(&set, &[JwsAlgorithm::Rs256])
            .is_err()
    );
    // n = 2047 bits: clear the top bit.
    let mut n2047 = n.clone();
    n2047[0] &= 0x7f;
    assert!(VerificationKey::rsa(JwsAlgorithm::Rs256, &n2047, &[1, 0, 1]).is_err());
}

#[test]
fn jwks_selection_by_type_alg_and_use() {
    let rsa = public_part(&vector("RS256").jwk);
    let mut rsa_k = rsa.clone();
    rsa_k["kid"] = json!("rsa");
    let mut ed = vector("EdDSA").jwk;
    ed["kid"] = json!("ed");
    let mut ec = vector("ES256").jwk;
    ec["kid"] = json!("ec");
    ec["alg"] = json!("ES256");
    let mut enc = ed.clone();
    enc["kid"] = json!("enc");
    enc["use"] = json!("enc");
    let oct = vector("HS256").jwk;
    let doc = json!({"keys":[rsa_k, ed, ec, enc, oct,
        {"kty":"OKP","crv":"X448","x":"AA"}]})
    .to_string();
    let set = JwkSet::from_json(&doc).unwrap();
    assert_eq!(set.keys().len(), 5);
    let v = JwtVerifier::new(Validation::new())
        .with_jwk_set(
            &set,
            &[
                JwsAlgorithm::Rs256,
                JwsAlgorithm::Ps256,
                JwsAlgorithm::EdDsa,
                JwsAlgorithm::Es256,
            ],
        )
        .unwrap();
    let mut pairs: Vec<(Option<&str>, JwsAlgorithm)> =
        v.keys().iter().map(|k| (k.kid(), k.algorithm())).collect();
    pairs.sort();
    assert_eq!(
        pairs,
        vec![
            (Some("ec"), JwsAlgorithm::Es256),
            (Some("ed"), JwsAlgorithm::EdDsa),
            (Some("rsa"), JwsAlgorithm::Rs256),
            (Some("rsa"), JwsAlgorithm::Ps256),
        ]
    );
    // The oct key was in the set but HS256 was not allowed.
    assert!(
        !v.keys()
            .iter()
            .any(|k| k.algorithm() == JwsAlgorithm::Hs256)
    );
    // Malformed JWKS documents.
    for bad in [
        r#"{}"#,
        r#"{"keys":{}}"#,
        r#"{"keys":[1]}"#,
        r#"{"keys":[],"keys":[]}"#,
    ] {
        assert!(JwkSet::from_json(bad).unwrap_err().is_malformed(), "{bad}");
    }
    let many = json!({"keys": vec![vector("EdDSA").jwk; MAX_JWKS_KEYS + 1]}).to_string();
    assert!(matches!(
        JwkSet::from_json(&many),
        Err(CryptoError::LimitExceeded { .. })
    ));
    let round = JwkSet::from_json(&set.to_json_value().to_string()).unwrap();
    assert_eq!(round.keys().len(), set.keys().len());
}

#[test]
fn algorithm_names_and_clocks() {
    // A slice, like SignatureAlgorithm::ALL: adding an algorithm to the
    // non-exhaustive enum must not change the constant's type.
    let all: &'static [JwsAlgorithm] = JwsAlgorithm::ALL;
    assert_eq!(all.len(), 10);
    for &a in all {
        assert_eq!(a.name().parse::<JwsAlgorithm>().unwrap(), a);
        assert_eq!(a.to_string(), a.name());
    }
    assert!(SystemClock.now() > 1_600_000_000);
    assert_eq!(FixedClock::new(5).now(), 5);
    let _ = ed25519_token;
}

#[test]
fn eddsa_tokens_from_signing_keys() {
    let key = SigningKey::generate(SignatureAlgorithm::Ed25519).unwrap();
    let signer = JwtSigner::ed25519(&key).unwrap().with_kid("e1");
    let token = signer.sign(&json!({"exp": 100})).unwrap();
    let v = verifier_for(signer.verification_key().unwrap(), 10);
    assert_eq!(v.verify(&token).unwrap().algorithm(), JwsAlgorithm::EdDsa);
    // Manually built token with the seed verifies too.
    let seed = *key.ed25519_seed().unwrap();
    let manual = ed25519_token(&seed, r#"{"alg":"EdDSA","kid":"e1"}"#, r#"{"exp":100}"#);
    v.verify(&manual).unwrap();
    // A different Ed25519 key's signature fails.
    let other = SigningKey::generate(SignatureAlgorithm::Ed25519).unwrap();
    let forged = JwtSigner::ed25519(&other)
        .unwrap()
        .with_kid("e1")
        .sign(&json!({"exp": 100}))
        .unwrap();
    assert!(v.verify(&forged).unwrap_err().is_verification_failure());
}

#[test]
fn classical_jws_algorithms_verify_through_the_classical_module() {
    use crate::classical::{ClassicalKeySpec, ClassicalPrivateKey};
    let ec384 = ClassicalPrivateKey::generate_with(
        ClassicalKeySpec::EcP384,
        &mut crate::rand::DeterministicRng::from_seed([38; 32]),
    )
    .unwrap();
    let rsa =
        ClassicalPrivateKey::from_pkcs8_pem(include_str!("../../tests/data/test_rsa_2048.pk8.pem"))
            .unwrap();
    let payload = r#"{"iss":"joe","exp":1300819380}"#;
    for alg in [
        JwsAlgorithm::Es384,
        JwsAlgorithm::Rs384,
        JwsAlgorithm::Rs512,
        JwsAlgorithm::Ps384,
        JwsAlgorithm::Ps512,
        JwsAlgorithm::Rs256,
        JwsAlgorithm::Ps256,
    ] {
        let key = if alg == JwsAlgorithm::Es384 {
            &ec384
        } else {
            &rsa
        };
        let classical = alg.classical().unwrap();
        let input = format!(
            "{}.{}",
            base64url_encode(format!(r#"{{"alg":"{}"}}"#, alg.name()).as_bytes()),
            base64url_encode(payload.as_bytes())
        );
        let sig = key.sign(classical, input.as_bytes()).unwrap();
        let token = format!("{input}.{}", base64url_encode(sig.as_bytes()));
        // Through a JWK with the matching alg.
        let jwk = Jwk::classical(key.public_key(), Some("k".into()), Some(classical)).unwrap();
        let jwk = Jwk::from_json(&jwk.to_json_value().to_string()).unwrap();
        let verifier = verifier_for(VerificationKey::from_jwk(&jwk, alg).unwrap(), RFC_NOW);
        verifier.verify(&token).unwrap();
        // A flipped bit fails.
        let mut bad = sig.as_bytes().to_vec();
        bad[3] ^= 1;
        let forged = format!("{input}.{}", base64url_encode(&bad));
        assert!(
            verifier
                .verify(&forged)
                .unwrap_err()
                .is_verification_failure()
        );
    }
    // A P-384 key cannot be configured for ES256, nor an RSA key for ES384.
    assert!(VerificationKey::classical(JwsAlgorithm::Es256, ec384.public_key().clone()).is_err());
    assert!(VerificationKey::classical(JwsAlgorithm::Es384, rsa.public_key().clone()).is_err());
    assert!(VerificationKey::classical(JwsAlgorithm::Hs256, rsa.public_key().clone()).is_err());
    assert_eq!(
        VerificationKey::classical(JwsAlgorithm::Ps512, rsa.public_key().clone())
            .unwrap()
            .rsa_bits(),
        Some(2048)
    );
    for name in ["ES384", "RS384", "RS512", "PS384", "PS512"] {
        assert_eq!(name.parse::<JwsAlgorithm>().unwrap().name(), name);
    }
}
