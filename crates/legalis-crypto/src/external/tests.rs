use super::*;
use crate::CryptoError;
use crate::classical::{ClassicalKeySpec, ClassicalPrivateKey};
use crate::rand::DeterministicRng;
use crate::sign::{PublicKey, Signature, SignatureAlgorithm, SigningKey};

const MESSAGE: &[u8] = b"tbsCertificate";

fn policy() -> ExternalKeyPolicy {
    ExternalKeyPolicy::default()
}

fn ec_key(spec: ClassicalKeySpec) -> ExternalPrivateKey {
    match ClassicalPrivateKey::generate(spec) {
        Ok(k) => ExternalPrivateKey::from_classical(k),
        Err(e) => panic!("generate: {e}"),
    }
}

#[test]
fn ecdsa_every_curve_with_every_sha2_in_both_encodings() -> crate::Result<()> {
    for spec in [
        ClassicalKeySpec::EcP256,
        ClassicalKeySpec::EcP384,
        ClassicalKeySpec::EcP521,
    ] {
        let key = ec_key(spec);
        let public = key.public_key()?;
        for digest in [
            ExternalDigest::Sha256,
            ExternalDigest::Sha384,
            ExternalDigest::Sha512,
        ] {
            for encoding in [EcdsaEncoding::Der, EcdsaEncoding::Fixed] {
                let scheme = ExternalScheme::ecdsa(digest, encoding);
                let sig = key.sign(&scheme, MESSAGE)?;
                public.verify(&policy(), &scheme, MESSAGE, &sig)?;
                assert!(public.verify(&policy(), &scheme, b"other", &sig).is_err());
                let via_digest = key.sign_digest(&scheme, &digest.digest(MESSAGE))?;
                public.verify(&policy(), &scheme, MESSAGE, &via_digest)?;
            }
        }
        // Rebuilt from the SEC1 point and from the SPKI, the key verifies too.
        let point = public
            .ec_point(true)
            .ok_or(CryptoError::Internal { context: "point" })?;
        let rebuilt = ExternalPublicKey::ec_from_sec1(public.key_type(), &point)?;
        assert_eq!(rebuilt, public);
        assert_eq!(
            ExternalPublicKey::from_spki_der(&public.to_spki_der()?)?,
            public
        );
    }
    Ok(())
}

#[test]
fn ecdsa_der_must_be_canonical() -> crate::Result<()> {
    let key = ec_key(ClassicalKeySpec::EcP256);
    let scheme = ExternalScheme::ecdsa(ExternalDigest::Sha256, EcdsaEncoding::Der);
    let sig = key.sign(&scheme, MESSAGE)?;
    // A long-form length for the outer SEQUENCE is BER, not DER.
    let mut ber = vec![0x30, 0x81];
    ber.extend_from_slice(sig.get(1..).unwrap_or_default());
    let err = key.public_key()?.verify(&policy(), &scheme, MESSAGE, &ber);
    assert!(matches!(err, Err(CryptoError::VerificationFailed { .. })));
    // Trailing bytes.
    let mut trailing = sig.clone();
    trailing.push(0);
    assert!(
        key.public_key()?
            .verify(&policy(), &scheme, MESSAGE, &trailing)
            .is_err()
    );
    Ok(())
}

#[test]
fn rsa_pkcs1v15_and_pss_follow_the_policy() -> crate::Result<()> {
    let key = ExternalPrivateKey::from_classical(ClassicalPrivateKey::generate(
        ClassicalKeySpec::Rsa2048,
    )?);
    let public = key.public_key()?;
    assert_eq!(public.rsa_bits(), Some(2048));
    for digest in [
        ExternalDigest::Sha256,
        ExternalDigest::Sha384,
        ExternalDigest::Sha512,
    ] {
        for scheme in [
            ExternalScheme::rsa_pkcs1v15(digest),
            ExternalScheme::rsa_pss(digest, digest.output_len())?,
        ] {
            let sig = key.sign(&scheme, MESSAGE)?;
            public.verify(&policy(), &scheme, MESSAGE, &sig)?;
            assert!(public.verify(&policy(), &scheme, b"x", &sig).is_err());
            // A policy that wants more bits refuses the key itself.
            let strict = policy().with_min_rsa_bits(3072)?;
            assert!(matches!(
                public.verify(&strict, &scheme, MESSAGE, &sig),
                Err(CryptoError::KeyUnusable { .. })
            ));
        }
    }
    // PSS signing only with the salt length equal to the digest length.
    let odd_salt = ExternalScheme::rsa_pss(ExternalDigest::Sha256, 20)?;
    assert!(matches!(
        key.sign(&odd_salt, MESSAGE),
        Err(CryptoError::Unsupported { .. })
    ));
    assert!(matches!(
        ExternalScheme::rsa_pss(ExternalDigest::Sha256, MAX_PSS_SALT_LEN + 1),
        Err(CryptoError::LimitExceeded { .. })
    ));
    // The PKCS #1 form round-trips.
    let pkcs1 = public
        .rsa_pkcs1_der()
        .ok_or(CryptoError::Internal { context: "pkcs1" })?;
    assert_eq!(ExternalPublicKey::rsa_from_pkcs1_der(&pkcs1)?, public);
    Ok(())
}

#[test]
fn sha1_needs_the_legacy_policy_and_never_signs() -> crate::Result<()> {
    let key = ExternalPrivateKey::from_classical(ClassicalPrivateKey::generate(
        ClassicalKeySpec::Rsa2048,
    )?);
    let scheme = ExternalScheme::legacy_rsa_pkcs1v15_sha1();
    assert!(scheme.is_legacy());
    assert!(matches!(
        key.sign(&scheme, MESSAGE),
        Err(CryptoError::Unsupported { .. })
    ));
    assert!(matches!(
        key.public_key()?
            .verify(&policy(), &scheme, MESSAGE, &[0; 256]),
        Err(CryptoError::Unsupported { .. })
    ));
    // Under the legacy policy, a bad signature fails verification (it is
    // not refused as unsupported).
    assert!(matches!(
        key.public_key()?
            .verify(&ExternalKeyPolicy::legacy(), &scheme, MESSAGE, &[0; 256]),
        Err(CryptoError::VerificationFailed { .. })
    ));
    Ok(())
}

#[test]
fn ed25519_raw_paths_refuse_the_framed_prefix() -> crate::Result<()> {
    let signer = RawEd25519Signer::from_seed(&[9; 32]);
    let framed = SigningKey::from_ed25519_seed(&[9; 32])?;
    // The first 30 bytes of every framed transcript: F("legalis-crypto/sign/v1").
    let mut prefix = 22u64.to_be_bytes().to_vec();
    prefix.extend_from_slice(b"legalis-crypto/sign/v1");
    let mut message = prefix.clone();
    message.extend_from_slice(b"anything");
    assert!(matches!(
        signer.sign(&message),
        Err(CryptoError::KeyUnusable { .. })
    ));
    let key = ExternalPrivateKey::ed25519_from_seed(&[9; 32]);
    assert!(matches!(
        key.sign(&ExternalScheme::ed25519(), &message),
        Err(CryptoError::KeyUnusable { .. })
    ));
    // Everything else signs, and verifies with the same public key as the
    // framed key of the same seed.
    let sig = signer.sign(b"nonce")?;
    let public = ExternalPublicKey::ed25519(&signer.public_key())?;
    assert_eq!(Some(framed.public_key().material()), public.raw_bytes());
    public.verify(&policy(), &ExternalScheme::ed25519(), b"nonce", &sig)?;
    assert_eq!(
        key.sign(&ExternalScheme::ed25519(), b"nonce")?,
        sig.to_vec()
    );
    assert!(!format!("{signer:?}").contains("0909"));
    Ok(())
}

#[test]
fn ed25519_small_order_and_non_canonical_keys_are_refused() {
    // The identity point (small order) and y = p (non-canonical).
    let mut identity = [0u8; 32];
    identity[0] = 1;
    assert!(ExternalPublicKey::ed25519(&identity).is_err());
    let mut p = [0xffu8; 32];
    p[0] = 0xed;
    p[31] = 0x7f;
    assert!(ExternalPublicKey::ed25519(&p).is_err());
    assert!(ExternalPublicKey::ed25519(&[1; 31]).is_err());
}

#[test]
fn ed448_verifies_and_never_signs() -> crate::Result<()> {
    let signer = oxicrypto_sig::Ed448SigningKey::from_bytes(&[3; 57])
        .map_err(|_| CryptoError::Internal { context: "ed448" })?;
    let sig = signer
        .sign(MESSAGE)
        .map_err(|_| CryptoError::Internal { context: "ed448" })?;
    let public = ExternalPublicKey::ed448(&signer.verifying_key_bytes())?;
    public.verify(&policy(), &ExternalScheme::ed448(), MESSAGE, &sig)?;
    assert!(
        public
            .verify(&policy(), &ExternalScheme::ed448(), b"x", &sig)
            .is_err()
    );
    assert!(
        public
            .verify(
                &policy(),
                &ExternalScheme::ed448(),
                MESSAGE,
                sig.get(1..).unwrap_or_default()
            )
            .is_err()
    );
    assert_eq!(
        ExternalPublicKey::from_spki_der(&public.to_spki_der()?)?,
        public
    );
    Ok(())
}

#[test]
fn ml_dsa_all_sets_with_a_context_and_over_mu() -> crate::Result<()> {
    let mut rng = DeterministicRng::from_seed([5; 32]);
    for set in [
        MlDsaParameterSet::MlDsa44,
        MlDsaParameterSet::MlDsa65,
        MlDsaParameterSet::MlDsa87,
    ] {
        let key = ExternalPrivateKey::generate_ml_dsa_with(set, &mut rng)?;
        let public = key.public_key()?;
        for context in [&b""[..], b"CMS", &[0xab; 255]] {
            let scheme = ExternalScheme::ml_dsa(set, context)?;
            let sig = key.sign_with(&mut rng, &scheme, MESSAGE)?;
            assert_eq!(sig.len(), set.signature_len());
            public.verify(&policy(), &scheme, MESSAGE, &sig)?;
            let other = ExternalScheme::ml_dsa(set, b"other")?;
            assert!(public.verify(&policy(), &other, MESSAGE, &sig).is_err());
            // mu of (context, message) verifies the same signature.
            let mu = public.ml_dsa_external_mu(context, MESSAGE)?;
            public.verify_ml_dsa_mu(&mu, &sig)?;
            // A signature over mu verifies as an ordinary one.
            let over_mu = key.sign_ml_dsa_external_mu_for_mock(&mut rng, &mu)?;
            public.verify(&policy(), &scheme, MESSAGE, &over_mu)?;
        }
        // PKCS #8 (seed form) and SPKI round-trip.
        let der = key.to_pkcs8_der()?;
        let back = ExternalPrivateKey::from_pkcs8_der(der.expose(), &policy())?;
        assert_eq!(back.public_key()?, public);
        assert_eq!(
            ExternalPublicKey::from_spki_der(&public.to_spki_der()?)?,
            public
        );
    }
    Ok(())
}

#[test]
fn ml_dsa_raw_contexts_may_not_claim_the_crate_prefix() -> crate::Result<()> {
    let set = MlDsaParameterSet::MlDsa65;
    for context in [
        &b"legalis-crypto/sign/v1"[..],
        b"legalis-crypto/",
        b"legalis-crypto/anything else",
    ] {
        assert!(matches!(
            ExternalScheme::ml_dsa(set, context),
            Err(CryptoError::Malformed { .. })
        ));
    }
    assert!(matches!(
        ExternalScheme::ml_dsa(set, &[0; 256]),
        Err(CryptoError::Malformed { .. })
    ));
    let key = ExternalPrivateKey::ml_dsa_from_seed(set, &[1; 32])?;
    let public = key.public_key()?;
    assert!(matches!(
        public.ml_dsa_external_mu(b"legalis-crypto/sign/v1", MESSAGE),
        Err(CryptoError::Malformed { .. })
    ));
    // A prefix that merely resembles the crate's is an ordinary context.
    ExternalScheme::ml_dsa(set, b"legalis-crypto")?;
    Ok(())
}

#[test]
fn a_framed_ml_dsa_signature_can_be_made_over_mu() -> crate::Result<()> {
    // The AWS KMS flow: the key lives in the service; this crate computes
    // the framed mu, the service signs it, the result is a framed signature.
    let mut rng = DeterministicRng::from_seed([8; 32]);
    for (set, algorithm) in [
        (MlDsaParameterSet::MlDsa65, SignatureAlgorithm::MlDsa65),
        (MlDsaParameterSet::MlDsa87, SignatureAlgorithm::MlDsa87),
    ] {
        let service_key = ExternalPrivateKey::generate_ml_dsa_with(set, &mut rng)?;
        let raw = service_key.public_key()?;
        let public = PublicKey::from_material_bytes(
            algorithm,
            raw.raw_bytes()
                .ok_or(CryptoError::Internal { context: "raw" })?,
        )?;
        let mu = public.framed_ml_dsa_mu("legalis/kms/v1", MESSAGE)?;
        let material = service_key.sign_ml_dsa_external_mu_for_mock(&mut rng, &mu)?;
        let signature = Signature::from_parts(algorithm, public.key_id(), &material)?;
        public.verify("legalis/kms/v1", MESSAGE, &signature)?;
        assert!(
            public
                .verify("legalis/other/v1", MESSAGE, &signature)
                .is_err()
        );
        // The raw scheme can never produce that signature: its context is
        // reserved, and a raw signature over the same bytes does not verify.
        let raw_sig = service_key.sign(&ExternalScheme::ml_dsa(set, b"")?, MESSAGE)?;
        let forged = Signature::from_parts(algorithm, public.key_id(), &raw_sig)?;
        assert!(public.verify("legalis/kms/v1", MESSAGE, &forged).is_err());
    }
    let ed = SigningKey::generate(SignatureAlgorithm::Ed25519)?;
    assert!(matches!(
        ed.public_key().framed_ml_dsa_mu("legalis/kms/v1", MESSAGE),
        Err(CryptoError::Unsupported { .. })
    ));
    Ok(())
}

#[test]
fn pkcs8_ed25519_and_the_rfc_9881_forms() -> crate::Result<()> {
    let ed = ExternalPrivateKey::ed25519_from_seed(&[4; 32]);
    let der = ed.to_pkcs8_der()?;
    let back = ExternalPrivateKey::from_pkcs8_der(der.expose(), &policy())?;
    assert_eq!(back.public_key()?, ed.public_key()?);

    let seed = [6u8; 32];
    let set = MlDsaParameterSet::MlDsa44;
    let expected = ExternalPrivateKey::ml_dsa_from_seed(set, &seed)?.public_key()?;
    let wrap = |private_key: &[u8]| -> crate::Result<Vec<u8>> {
        let mut body = Vec::new();
        oids::tlv(&mut body, 0x02, &[0])?;
        let mut alg = Vec::new();
        oids::tlv(&mut alg, 0x06, oids::ML_DSA_44)?;
        oids::tlv(&mut body, 0x30, &alg)?;
        oids::tlv(&mut body, 0x04, private_key)?;
        let mut out = Vec::new();
        oids::tlv(&mut out, 0x30, &body)?;
        Ok(out)
    };
    // both: SEQUENCE { OCTET STRING seed, OCTET STRING expandedKey }.
    let mut both_inner = Vec::new();
    oids::tlv(&mut both_inner, 0x04, &seed)?;
    oids::tlv(&mut both_inner, 0x04, &[0; 2560])?;
    let mut both = Vec::new();
    oids::tlv(&mut both, 0x30, &both_inner)?;
    let key = ExternalPrivateKey::from_pkcs8_der(&wrap(&both)?, &policy())?;
    assert_eq!(key.public_key()?, expected);
    // expandedKey only.
    let mut expanded = Vec::new();
    oids::tlv(&mut expanded, 0x04, &[0; 2560])?;
    assert!(matches!(
        ExternalPrivateKey::from_pkcs8_der(&wrap(&expanded)?, &policy()),
        Err(CryptoError::Unsupported { .. })
    ));
    // A seed of the wrong length.
    let mut short = Vec::new();
    oids::tlv(&mut short, 0x80, &[1; 31])?;
    assert!(matches!(
        ExternalPrivateKey::from_pkcs8_der(&wrap(&short)?, &policy()),
        Err(CryptoError::Malformed { .. })
    ));
    Ok(())
}

#[test]
fn schemes_and_keys_must_match() -> crate::Result<()> {
    let ec = ec_key(ClassicalKeySpec::EcP256);
    let rsa_scheme = ExternalScheme::rsa_pkcs1v15(ExternalDigest::Sha256);
    assert!(ec.sign(&rsa_scheme, MESSAGE).is_err());
    let sig = ec.sign(
        &ExternalScheme::ecdsa(ExternalDigest::Sha256, EcdsaEncoding::Der),
        MESSAGE,
    )?;
    assert!(matches!(
        ec.public_key()?
            .verify(&policy(), &rsa_scheme, MESSAGE, &sig),
        Err(CryptoError::VerificationFailed { .. })
    ));
    assert!(matches!(
        ec.public_key()?
            .verify(&policy(), &ExternalScheme::ed25519(), MESSAGE, &sig),
        Err(CryptoError::VerificationFailed { .. })
    ));
    let ed = ExternalPrivateKey::ed25519_from_seed(&[1; 32]);
    assert!(ed.sign(&ExternalScheme::ed448(), MESSAGE).is_err());
    assert!(matches!(
        ed.public_key()?
            .verify_digest(&policy(), &ExternalScheme::ed25519(), &[0; 32], &[0; 64]),
        Err(CryptoError::Unsupported { .. })
    ));
    Ok(())
}

#[test]
fn debug_output_is_redacted() -> crate::Result<()> {
    let key = ExternalPrivateKey::ml_dsa_from_seed(MlDsaParameterSet::MlDsa44, &[0x5a; 32])?;
    let text = format!("{key:?}");
    assert!(text.contains("redacted") && !text.contains("5a5a"));
    Ok(())
}

/// Regression (found by the x509 differential test): P-521 signatures made
/// by OpenSSL over SHA-1 / SHA-2 digests must verify. Left-padding a digest
/// to the 66-byte field width shifted it by 7 bits (521 is not a multiple
/// of 8), so OpenSSL's P-521 signatures were refused. Every curve with every
/// hash is checked. The signing direction is pinned by the RFC 6979 A.2.7
/// rows in `classical::tests::rfc6979_deterministic_ecdsa`.
#[test]
fn regression_openssl_ecdsa_signatures_over_every_digest() -> crate::Result<()> {
    let data = include_str!("../../tests/data/openssl_ecdsa_digests.txt");
    let mut n = 0;
    for line in data.lines().filter(|l| !l.starts_with('#')) {
        let f: Vec<&str> = line.split(' ').collect();
        let [_, hash, spki, msg, sig] = f.as_slice() else {
            panic!("fixture line");
        };
        let key = ExternalPublicKey::from_spki_der(&crate::encoding::hex_decode(spki)?)?;
        let msg = crate::encoding::hex_decode(msg)?;
        let sig = crate::encoding::hex_decode(sig)?;
        let (scheme, policy) = match *hash {
            "sha1" => (
                ExternalScheme::legacy_ecdsa_sha1(EcdsaEncoding::Der),
                ExternalKeyPolicy::legacy(),
            ),
            "sha256" => (
                ExternalScheme::ecdsa(ExternalDigest::Sha256, EcdsaEncoding::Der),
                policy(),
            ),
            "sha384" => (
                ExternalScheme::ecdsa(ExternalDigest::Sha384, EcdsaEncoding::Der),
                policy(),
            ),
            _ => (
                ExternalScheme::ecdsa(ExternalDigest::Sha512, EcdsaEncoding::Der),
                policy(),
            ),
        };
        key.verify(&policy, &scheme, &msg, &sig)
            .unwrap_or_else(|e| panic!("{line:.20}: {e}"));
        n += 1;
    }
    assert_eq!(n, 12);
    Ok(())
}

/// This module's signatures checked by the `openssl` binary on PATH: every
/// ECDSA curve with every SHA-2 digest (DER), RSA PKCS #1 v1.5 and PSS,
/// Ed25519 and ML-DSA (OpenSSL 3.5 and later; skipped per algorithm when
/// the binary does not know it). Keys go to OpenSSL as PKCS #8 written by
/// this crate, so the PKCS #8 encoders are checked as well.
#[test]
#[ignore = "needs the openssl binary on PATH"]
fn openssl_verifies_external_signatures() -> crate::Result<()> {
    use std::process::Command;
    if Command::new("openssl").arg("version").output().is_err() {
        eprintln!("openssl not on PATH: skipped");
        return Ok(());
    }
    let dir = tempfile::tempdir().map_err(|_| CryptoError::Internal { context: "tempdir" })?;
    let write = |name: &str, bytes: &[u8]| {
        let p = dir.path().join(name);
        std::fs::write(&p, bytes).map(|()| p)
    };
    let io = |_| CryptoError::Internal { context: "io" };
    let msg_path = write("m", MESSAGE).map_err(io)?;
    let mut cases: Vec<(ExternalPrivateKey, ExternalScheme, Option<&str>)> = Vec::new();
    for spec in [
        ClassicalKeySpec::EcP256,
        ClassicalKeySpec::EcP384,
        ClassicalKeySpec::EcP521,
    ] {
        for (digest, name) in [
            (ExternalDigest::Sha256, "sha256"),
            (ExternalDigest::Sha384, "sha384"),
            (ExternalDigest::Sha512, "sha512"),
        ] {
            cases.push((
                ec_key(spec),
                ExternalScheme::ecdsa(digest, EcdsaEncoding::Der),
                Some(name),
            ));
        }
    }
    let rsa = || {
        ClassicalPrivateKey::generate(ClassicalKeySpec::Rsa2048)
            .map(ExternalPrivateKey::from_classical)
    };
    cases.push((
        rsa()?,
        ExternalScheme::rsa_pkcs1v15(ExternalDigest::Sha384),
        Some("sha384"),
    ));
    cases.push((
        rsa()?,
        ExternalScheme::rsa_pss(ExternalDigest::Sha512, 64)?,
        Some("sha512"),
    ));
    cases.push((
        ExternalPrivateKey::ed25519_from_seed(&[3; 32]),
        ExternalScheme::ed25519(),
        None,
    ));
    for set in [
        MlDsaParameterSet::MlDsa44,
        MlDsaParameterSet::MlDsa65,
        MlDsaParameterSet::MlDsa87,
    ] {
        cases.push((
            ExternalPrivateKey::generate_ml_dsa(set)?,
            ExternalScheme::ml_dsa(set, b"")?,
            None,
        ));
    }
    let mut verified = 0;
    for (key, scheme, digest) in cases {
        let sig = key.sign(&scheme, MESSAGE)?;
        let key_path = write("k.der", key.to_pkcs8_der()?.expose()).map_err(io)?;
        let pub_path = write("p.der", &key.public_key()?.to_spki_der()?).map_err(io)?;
        // OpenSSL must parse the crate's PKCS #8 and derive the same public key.
        let derived = Command::new("openssl")
            .args([
                "pkey", "-inform", "DER", "-pubout", "-outform", "DER", "-in",
            ])
            .arg(&key_path)
            .output()
            .map_err(io)?;
        if !derived.status.success() && scheme.is_post_quantum() {
            eprintln!("{scheme}: this openssl has no such key type, skipped");
            continue;
        }
        assert!(
            derived.status.success(),
            "{scheme}: {}",
            String::from_utf8_lossy(&derived.stderr)
        );
        assert_eq!(
            derived.stdout,
            std::fs::read(&pub_path).map_err(io)?,
            "{scheme}"
        );
        let sig_path = write("s", &sig).map_err(io)?;
        let mut cmd = Command::new("openssl");
        cmd.args(["pkeyutl", "-verify", "-pubin", "-keyform", "DER", "-inkey"])
            .arg(&pub_path)
            .arg("-sigfile")
            .arg(&sig_path)
            .arg("-in")
            .arg(&msg_path)
            .arg("-rawin");
        if let Some(d) = digest {
            cmd.args(["-digest", d]);
        }
        if scheme.name().contains("PSS") {
            cmd.args([
                "-pkeyopt",
                "rsa_padding_mode:pss",
                "-pkeyopt",
                "rsa_pss_saltlen:64",
            ]);
        }
        let out = cmd.output().map_err(io)?;
        assert!(
            out.status.success(),
            "{scheme}: {}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        verified += 1;
    }
    assert!(verified >= 12, "{verified}");
    Ok(())
}

/// A PKCS #8 v2 `publicKey` that does not belong to the private key is
/// refused; a matching one is accepted (RFC 5958 section 2).
#[test]
fn pkcs8_v2_public_key_must_match() -> crate::Result<()> {
    let build = |seed: &[u8; 32], public: &[u8]| -> crate::Result<Vec<u8>> {
        let mut curve_key = Vec::new();
        oids::tlv(&mut curve_key, 0x04, seed)?;
        let mut body = Vec::new();
        oids::tlv(&mut body, 0x02, &[1])?;
        let mut alg = Vec::new();
        oids::tlv(&mut alg, 0x06, oids::ED25519)?;
        oids::tlv(&mut body, 0x30, &alg)?;
        oids::tlv(&mut body, 0x04, &curve_key)?;
        let mut bits = vec![0u8];
        bits.extend_from_slice(public);
        oids::tlv(&mut body, 0x81, &bits)?;
        let mut out = Vec::new();
        oids::tlv(&mut out, 0x30, &body)?;
        Ok(out)
    };
    let good = RawEd25519Signer::from_seed(&[5; 32]).public_key();
    let other = RawEd25519Signer::from_seed(&[6; 32]).public_key();
    let key = ExternalPrivateKey::from_pkcs8_der(&build(&[5; 32], &good)?, &policy())?;
    assert_eq!(key.public_key()?.raw_bytes(), Some(&good[..]));
    assert!(matches!(
        ExternalPrivateKey::from_pkcs8_der(&build(&[5; 32], &other)?, &policy()),
        Err(CryptoError::Malformed { .. })
    ));
    Ok(())
}
