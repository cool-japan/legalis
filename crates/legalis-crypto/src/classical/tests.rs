//! Known-answer, interoperability and strictness tests of the classical
//! module.

use proptest::prelude::*;

use super::*;
use crate::encoding::hex_decode;
use crate::rand::DeterministicRng;

const MSG: &[u8] = b"legalis interop message";

fn field(f: &str) -> Vec<u8> {
    if f == "-" {
        Vec::new()
    } else {
        hex_decode(f).unwrap()
    }
}

fn test_key(name: &str) -> ClassicalPrivateKey {
    let pem = match name {
        "ec_p256" => include_str!("../../tests/data/test_ec_p256.pk8.pem"),
        "ec_p384" => include_str!("../../tests/data/test_ec_p384.pk8.pem"),
        "rsa_2048" => include_str!("../../tests/data/test_rsa_2048.pk8.pem"),
        "rsa_3072" => include_str!("../../tests/data/test_rsa_3072.pk8.pem"),
        "rsa_4096" => include_str!("../../tests/data/test_rsa_4096.pk8.pem"),
        other => panic!("unknown key {other}"),
    };
    ClassicalPrivateKey::from_pkcs8_pem(pem).unwrap()
}

// ------------------------------------------------------------ RFC 6979

#[test]
fn rfc6979_deterministic_ecdsa() {
    let data = include_str!("../../tests/data/rfc6979_ecdsa.txt");
    let mut n = 0;
    for line in data.lines().filter(|l| !l.starts_with('#')) {
        let f: Vec<&str> = line.split(' ').collect();
        let (curve, alg) = match f[0] {
            "P-256" => (
                ClassicalKeyType::EcP256,
                ClassicalAlgorithm::EcdsaP256Sha256,
            ),
            "P-384" => (
                ClassicalKeyType::EcP384,
                ClassicalAlgorithm::EcdsaP384Sha384,
            ),
            _ => (
                ClassicalKeyType::EcP521,
                ClassicalAlgorithm::EcdsaP521Sha512,
            ),
        };
        if curve == ClassicalKeyType::EcP521 {
            rfc6979_p521_row(&f);
            n += 1;
            continue;
        }
        let key = ClassicalPrivateKey::from_ec_scalar(curve, &field(f[2])).unwrap();
        let mut point = vec![4u8];
        point.extend_from_slice(&field(f[3]));
        point.extend_from_slice(&field(f[4]));
        assert_eq!(key.public_key().ec_point(false).unwrap(), point);
        let sig = key.sign(alg, f[5].as_bytes()).unwrap();
        let mut rs = field(f[7]);
        rs.extend_from_slice(&field(f[8]));
        assert_eq!(sig.as_bytes(), rs.as_slice(), "{} {}", f[0], f[5]);
        key.public_key().verify(alg, f[5].as_bytes(), &sig).unwrap();
        n += 1;
    }
    assert_eq!(n, 12);
}

/// RFC 6979 A.2.7 (P-521) through [`crate::external`], which signs with any
/// SHA-2 digest and verifies SHA-1 under the legacy policy. SHA-256 and
/// SHA-1 exercise the short-digest path (shorter than half the 66-byte
/// field), SHA-384 / SHA-512 the ordinary one; a digest padded to the full
/// field width would give other `r`, `s` here (regression for the P-521
/// padding defect).
fn rfc6979_p521_row(f: &[&str]) {
    use crate::external::{
        EcdsaEncoding, ExternalDigest, ExternalKeyPolicy, ExternalPrivateKey, ExternalScheme,
    };
    let key = ClassicalPrivateKey::from_ec_scalar(ClassicalKeyType::EcP521, &field(f[2])).unwrap();
    let mut point = vec![4u8];
    point.extend_from_slice(&field(f[3]));
    point.extend_from_slice(&field(f[4]));
    assert_eq!(key.public_key().ec_point(false).unwrap(), point);
    let key = ExternalPrivateKey::from_classical(key);
    let mut rs = field(f[7]);
    rs.extend_from_slice(&field(f[8]));
    let digest = match f[1] {
        "SHA-1" => None,
        "SHA-256" => Some(ExternalDigest::Sha256),
        "SHA-384" => Some(ExternalDigest::Sha384),
        _ => Some(ExternalDigest::Sha512),
    };
    let message = f[5].as_bytes();
    let public = key.public_key().unwrap();
    match digest {
        Some(d) => {
            let scheme = ExternalScheme::ecdsa(d, EcdsaEncoding::Fixed);
            assert_eq!(
                key.sign(&scheme, message).unwrap(),
                rs,
                "P-521 {} {}",
                f[1],
                f[5]
            );
            public
                .verify(&ExternalKeyPolicy::default(), &scheme, message, &rs)
                .unwrap();
        }
        None => {
            let scheme = ExternalScheme::legacy_ecdsa_sha1(EcdsaEncoding::Fixed);
            public
                .verify(&ExternalKeyPolicy::legacy(), &scheme, message, &rs)
                .unwrap();
            assert!(key.sign(&scheme, message).is_err());
        }
    }
}

// ---------------------------------------------------------- Wycheproof

#[test]
fn wycheproof_ecdsa_der_and_p1363() {
    let data = include_str!("../../tests/data/wycheproof_ecdsa.txt");
    let mut key: Option<(ClassicalPublicKey, ClassicalAlgorithm, bool)> = None;
    let (mut valid, mut invalid) = (0, 0);
    for line in data.lines().filter(|l| !l.starts_with('#')) {
        let f: Vec<&str> = line.split(' ').collect();
        if f[0] == "G" {
            let alg = if f[1] == "P-256" {
                ClassicalAlgorithm::EcdsaP256Sha256
            } else {
                ClassicalAlgorithm::EcdsaP384Sha384
            };
            let pk = ClassicalPublicKey::from_spki_der(&field(f[3])).unwrap();
            key = Some((pk, alg, f[2] == "der"));
            continue;
        }
        let (pk, alg, der) = key.as_ref().unwrap();
        let (msg, sig) = (field(f[3]), field(f[4]));
        let parsed = if *der {
            ClassicalSignature::from_ecdsa_der(*alg, &sig)
        } else {
            ClassicalSignature::from_ecdsa_fixed(*alg, &sig)
        };
        let ok = parsed.and_then(|s| pk.verify(*alg, &msg, &s)).is_ok();
        match f[2] {
            "valid" => {
                assert!(ok, "tc {} must verify", f[1]);
                valid += 1;
            }
            "invalid" => {
                assert!(!ok, "tc {} must be rejected", f[1]);
                invalid += 1;
            }
            _ => {}
        }
    }
    assert!(valid > 700 && invalid > 700, "{valid} {invalid}");
}

#[test]
fn wycheproof_rsa_pkcs1_and_pss() {
    let data = include_str!("../../tests/data/wycheproof_rsa_sig.txt");
    let mut key: Option<(Option<ClassicalPublicKey>, ClassicalAlgorithm)> = None;
    let (mut valid, mut invalid, mut skipped_keys) = (0, 0, 0);
    for line in data.lines().filter(|l| !l.starts_with('#')) {
        let f: Vec<&str> = line.split(' ').collect();
        if f[0] == "G" {
            let alg = match (f[1], f[2]) {
                ("pkcs1", "SHA-256") => ClassicalAlgorithm::RsaPkcs1v15Sha256,
                ("pkcs1", "SHA-384") => ClassicalAlgorithm::RsaPkcs1v15Sha384,
                ("pkcs1", _) => ClassicalAlgorithm::RsaPkcs1v15Sha512,
                (_, "SHA-256") => ClassicalAlgorithm::RsaPssSha256,
                (_, "SHA-384") => ClassicalAlgorithm::RsaPssSha384,
                _ => ClassicalAlgorithm::RsaPssSha512,
            };
            // Groups whose key is outside the RSA policy (e.g. a 1024-bit
            // or even-exponent key) must be refused at parse time.
            let pk = ClassicalPublicKey::from_spki_der(&field(f[4])).ok();
            if pk.is_none() {
                skipped_keys += 1;
            }
            key = Some((pk, alg));
            continue;
        }
        let (pk, alg) = key.as_ref().unwrap();
        let Some(pk) = pk else { continue };
        let (msg, sig) = (field(f[3]), field(f[4]));
        let ok = ClassicalSignature::from_rsa(*alg, &sig)
            .and_then(|s| pk.verify(*alg, &msg, &s))
            .is_ok();
        match f[2] {
            "valid" => {
                assert!(ok, "tc {} ({alg}) must verify", f[1]);
                valid += 1;
            }
            "invalid" => {
                assert!(!ok, "tc {} ({alg}) must be rejected", f[1]);
                invalid += 1;
            }
            _ => {}
        }
    }
    assert!(
        valid > 300 && invalid > 800,
        "{valid} {invalid} {skipped_keys}"
    );
}

#[test]
fn wycheproof_rsa_oaep_sha256() {
    let data = include_str!("../../tests/data/wycheproof_rsa_oaep.txt");
    let mut key = None;
    let (mut valid, mut invalid, mut labelled) = (0, 0, 0);
    for line in data.lines().filter(|l| !l.starts_with('#')) {
        let f: Vec<&str> = line.split(' ').collect();
        if f[0] == "G" {
            key = Some(ClassicalPrivateKey::from_pkcs8_der(&field(f[1])).unwrap());
            continue;
        }
        let k = key.as_ref().unwrap();
        let result = match f.get(5) {
            // The label is part of the padding check: without it, or with
            // another one, the same ciphertext is refused.
            Some(label) => {
                labelled += 1;
                let (ct, label) = (field(f[4]), field(label));
                for wrong in [&b""[..], &label[1..]] {
                    let err = k.rsa_oaep_decrypt_with_label(&ct, wrong).unwrap_err();
                    assert!(err.is_verification_failure(), "tc {}", f[1]);
                }
                k.rsa_oaep_decrypt_with_label(&ct, &label)
            }
            None => {
                k.rsa_oaep_decrypt_with(&mut DeterministicRng::from_seed([7; 32]), &field(f[4]))
            }
        };
        match f[2] {
            "valid" => {
                assert_eq!(
                    result.unwrap().expose(),
                    field(f[3]).as_slice(),
                    "tc {}",
                    f[1]
                );
                valid += 1;
            }
            "invalid" => {
                let err = result
                    .err()
                    .unwrap_or_else(|| panic!("tc {} must be rejected", f[1]));
                assert!(err.is_verification_failure(), "tc {}", f[1]);
                invalid += 1;
            }
            _ => {}
        }
    }
    assert!(valid >= 16 && invalid >= 15, "{valid} {invalid}");
    assert_eq!(labelled, 8);
}

// ------------------------------------------------- openssl 4.1 fixtures

#[test]
fn openssl_signatures_and_ciphertexts_verify() {
    let data = include_str!("../../tests/data/openssl_interop.txt");
    let mut n = 0;
    for line in data.lines().filter(|l| !l.starts_with('#')) {
        let f: Vec<&str> = line.split(' ').collect();
        let key = test_key(f[0]);
        let bytes = field(f[2]);
        match f[1] {
            "spki" => {
                assert_eq!(key.public_key().to_spki_der(), bytes.as_slice());
                assert_eq!(
                    ClassicalPublicKey::from_spki_der(&bytes).unwrap(),
                    *key.public_key()
                );
            }
            "rsa-oaep-sha256" => {
                assert_eq!(
                    key.rsa_oaep_decrypt(&bytes).unwrap().expose(),
                    b"legalis oaep secret"
                );
            }
            name => {
                let (alg, sig) = match name.strip_suffix("-der") {
                    Some(a) => {
                        let alg: ClassicalAlgorithm = a.parse().unwrap();
                        (
                            alg,
                            ClassicalSignature::from_ecdsa_der(alg, &bytes).unwrap(),
                        )
                    }
                    None => {
                        let alg: ClassicalAlgorithm = name.parse().unwrap();
                        (alg, ClassicalSignature::from_rsa(alg, &bytes).unwrap())
                    }
                };
                key.public_key().verify(alg, MSG, &sig).unwrap();
                assert!(key.public_key().verify(alg, b"other", &sig).is_err());
            }
        }
        n += 1;
    }
    assert_eq!(n, 26);
}

/// Our signatures and ciphertexts, checked by the `openssl` binary on PATH.
#[test]
#[ignore = "needs the openssl binary on PATH"]
fn openssl_verifies_our_signatures() {
    use std::process::Command;
    if Command::new("openssl").arg("version").output().is_err() {
        eprintln!("openssl not on PATH: skipped");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let write = |name: &str, bytes: &[u8]| {
        let p = dir.path().join(name);
        std::fs::write(&p, bytes).unwrap();
        p
    };
    let msg = write("m", MSG);
    for (name, algs) in [
        ("ec_p256", &[ClassicalAlgorithm::EcdsaP256Sha256][..]),
        ("ec_p384", &[ClassicalAlgorithm::EcdsaP384Sha384][..]),
        (
            "rsa_2048",
            &[
                ClassicalAlgorithm::RsaPkcs1v15Sha256,
                ClassicalAlgorithm::RsaPkcs1v15Sha512,
                ClassicalAlgorithm::RsaPssSha256,
                ClassicalAlgorithm::RsaPssSha384,
            ][..],
        ),
    ] {
        let key = test_key(name);
        let pub_pem = write(
            "pub.pem",
            key.public_key().to_spki_pem().unwrap().as_bytes(),
        );
        for &alg in algs {
            let sig = key.sign(alg, MSG).unwrap();
            let bytes = if alg.is_rsa() {
                sig.as_bytes().to_vec()
            } else {
                sig.to_der().unwrap()
            };
            let sig_path = write("sig", &bytes);
            let md = format!(
                "-{}",
                match alg.digest_len() {
                    32 => "sha256",
                    48 => "sha384",
                    _ => "sha512",
                }
            );
            let mut cmd = Command::new("openssl");
            cmd.args(["dgst", &md, "-verify"])
                .arg(&pub_pem)
                .arg("-signature")
                .arg(&sig_path);
            if alg.is_rsa() && alg.name().contains("pss") {
                cmd.args([
                    "-sigopt",
                    "rsa_padding_mode:pss",
                    "-sigopt",
                    "rsa_pss_saltlen:digest",
                ]);
            }
            let out = cmd.arg(&msg).output().unwrap();
            assert!(
                out.status.success(),
                "{alg}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }
    // OAEP: we encrypt, openssl decrypts.
    let key = test_key("rsa_2048");
    let ct = write(
        "ct",
        &key.public_key().rsa_oaep_encrypt(b"hello oaep").unwrap(),
    );
    let sk = write("sk.pem", key.to_pkcs8_pem().unwrap().expose());
    let out = Command::new("openssl")
        .args(["pkeyutl", "-decrypt", "-inkey"])
        .arg(&sk)
        .args([
            "-pkeyopt",
            "rsa_padding_mode:oaep",
            "-pkeyopt",
            "rsa_oaep_md:sha256",
            "-pkeyopt",
            "rsa_mgf1_md:sha256",
            "-in",
        ])
        .arg(&ct)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(out.stdout, b"hello oaep");
}

// -------------------------------------------------------- round trips

#[test]
fn every_algorithm_round_trips_and_rejects_tampering() {
    let ec256 = test_key("ec_p256");
    let ec384 = test_key("ec_p384");
    let ec521 = ClassicalPrivateKey::generate(ClassicalKeySpec::EcP521).unwrap();
    let rsa = test_key("rsa_2048");
    for &alg in ClassicalAlgorithm::ALL {
        let key = match alg.ec_curve() {
            Some(ClassicalKeyType::EcP256) => &ec256,
            Some(ClassicalKeyType::EcP521) => &ec521,
            Some(_) => &ec384,
            None => &rsa,
        };
        assert!(!alg.is_post_quantum());
        let sig = key.sign(alg, b"message").unwrap();
        key.public_key().verify(alg, b"message", &sig).unwrap();
        assert!(
            key.public_key()
                .verify(alg, b"messagf", &sig)
                .unwrap_err()
                .is_verification_failure()
        );
        let mut bytes = sig.as_bytes().to_vec();
        bytes[5] ^= 1;
        let flipped = ClassicalSignature::from_bytes(alg, &bytes);
        assert!(
            flipped
                .and_then(|s| key.public_key().verify(alg, b"message", &s))
                .is_err()
        );
        // Digest interface agrees with the message interface.
        let digest = alg.digest().digest(b"message");
        key.public_key().verify_digest(alg, &digest, &sig).unwrap();
        assert!(
            key.public_key()
                .verify_digest(alg, &digest[1..], &sig)
                .unwrap_err()
                .is_malformed()
        );
        let sig2 = key.sign_digest(alg, &digest).unwrap();
        key.public_key().verify(alg, b"message", &sig2).unwrap();
        // A signature claiming another scheme never verifies.
        for &other in ClassicalAlgorithm::ALL.iter().filter(|&&o| o != alg) {
            if let Ok(s) = ClassicalSignature::from_bytes(other, sig.as_bytes()) {
                assert!(key.public_key().verify(other, b"message", &s).is_err());
            }
        }
    }
    // A key cannot sign for another key type.
    assert!(
        ec256
            .sign(ClassicalAlgorithm::RsaPssSha256, b"m")
            .unwrap_err()
            .is_unsupported()
    );
    assert!(
        rsa.sign(ClassicalAlgorithm::EcdsaP256Sha256, b"m")
            .unwrap_err()
            .is_unsupported()
    );
}

/// `n - s` for big-endian numbers of equal length (`s < n`).
fn sub_be(n: &[u8], s: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8; n.len()];
    let mut borrow = 0i16;
    for i in (0..n.len()).rev() {
        let mut d = i16::from(n[i]) - i16::from(s[i]) - borrow;
        borrow = 0;
        if d < 0 {
            d += 256;
            borrow = 1;
        }
        out[i] = u8::try_from(d).unwrap();
    }
    out
}

/// The documented malleability of ECDSA (module "Security model"): the
/// twin `(r, n - s)` of a valid signature verifies too, so signature
/// bytes are not unique. This test pins the behaviour the documentation
/// describes; it is not a property callers may rely on for identity.
#[test]
fn ecdsa_signatures_are_malleable_as_documented() {
    let p256_n =
        hex_decode("ffffffff00000000ffffffffffffffffbce6faada7179e84f3b9cac2fc632551").unwrap();
    let p384_n = hex_decode(
        "ffffffffffffffffffffffffffffffffffffffffffffffffc7634d81f4372ddf581a0db248b0a77aecec196accc52973",
    )
    .unwrap();
    for (name, alg, n) in [
        ("ec_p256", ClassicalAlgorithm::EcdsaP256Sha256, p256_n),
        ("ec_p384", ClassicalAlgorithm::EcdsaP384Sha384, p384_n),
    ] {
        let key = test_key(name);
        let sig = key.sign(alg, b"record").unwrap();
        let bytes = sig.as_bytes();
        let half = bytes.len() / 2;
        let mut twin = bytes[..half].to_vec();
        twin.extend(sub_be(&n, &bytes[half..]));
        assert_ne!(twin.as_slice(), bytes);
        let twin = ClassicalSignature::from_ecdsa_fixed(alg, &twin).unwrap();
        key.public_key().verify(alg, b"record", &twin).unwrap();
    }
}

#[test]
fn rsa_signature_length_must_match_modulus() {
    let rsa = test_key("rsa_2048");
    let alg = ClassicalAlgorithm::RsaPkcs1v15Sha256;
    let sig = rsa.sign(alg, b"m").unwrap();
    let mut padded = vec![0u8];
    padded.extend_from_slice(sig.as_bytes());
    let padded = ClassicalSignature::from_rsa(alg, &padded).unwrap();
    assert!(rsa.public_key().verify(alg, b"m", &padded).is_err());
}

#[test]
fn key_formats_round_trip() {
    for name in ["ec_p256", "ec_p384", "rsa_2048"] {
        let key = test_key(name);
        let public = key.public_key();
        let pem = public.to_spki_pem().unwrap();
        assert_eq!(&ClassicalPublicKey::from_spki_pem(&pem).unwrap(), public);
        let jwk = public.to_jwk().unwrap();
        assert_eq!(&ClassicalPublicKey::from_jwk(&jwk).unwrap(), public);
        assert_eq!(public.jwk_thumbprint().unwrap().len(), 32);
        let der = key.to_pkcs8_der().unwrap();
        let again = ClassicalPrivateKey::from_pkcs8_der(der.expose()).unwrap();
        assert_eq!(again.public_key(), public);
        let pem = key.to_pkcs8_pem().unwrap();
        let again = ClassicalPrivateKey::from_pkcs8_pem(std::str::from_utf8(pem.expose()).unwrap())
            .unwrap();
        assert_eq!(again.key_id(), key.key_id());
        match key.key_type() {
            ClassicalKeyType::Rsa => {
                let jwk = key.to_jwk().unwrap();
                let text = std::str::from_utf8(jwk.expose()).unwrap();
                assert_eq!(
                    ClassicalPrivateKey::from_jwk(text).unwrap().key_id(),
                    key.key_id()
                );
                assert!(ClassicalPublicKey::from_jwk(text).is_err());
            }
            _ => {
                let jwk = key.to_jwk().unwrap();
                let text = std::str::from_utf8(jwk.expose()).unwrap();
                assert_eq!(
                    ClassicalPrivateKey::from_jwk(text).unwrap().key_id(),
                    key.key_id()
                );
                // A public JWK refuses private members, and a private JWK
                // whose x/y belong to another key is refused.
                assert!(ClassicalPublicKey::from_jwk(text).is_err());
                let other = ClassicalPrivateKey::generate_with(
                    if key.key_type() == ClassicalKeyType::EcP256 {
                        ClassicalKeySpec::EcP256
                    } else {
                        ClassicalKeySpec::EcP384
                    },
                    &mut DeterministicRng::from_seed([3; 32]),
                )
                .unwrap();
                let other_pub: serde_json::Value =
                    serde_json::from_str(&other.public_key().to_jwk().unwrap()).unwrap();
                let mut mixed: serde_json::Value = serde_json::from_str(text).unwrap();
                mixed["x"] = other_pub["x"].clone();
                mixed["y"] = other_pub["y"].clone();
                assert!(
                    ClassicalPrivateKey::from_jwk(&mixed.to_string())
                        .unwrap_err()
                        .is_malformed()
                );
            }
        }
        assert!(!format!("{key:?}").contains(&crate::encoding::hex_encode(&der.expose()[..20])));
    }
}

#[test]
fn rfc7638_thumbprint_example() {
    // RFC 7638 §3.1.
    let jwk = r#"{"kty":"RSA","n":"0vx7agoebGcQSuuPiLJXZptN9nndrQmbXEps2aiAFbWhM78LhWx4cbbfAAtVT86zwu1RK7aPFFxuhDR1L6tSoc_BJECPebWKRXjBZCiFV4n3oknjhMstn64tZ_2W-5JsGY4Hc5n9yBXArwl93lqt7_RN5w6Cf0h4QyQ5v-65YGjQR0_FDW2QvzqY368QQMicAtaSqzs8KJZgnYb9c7d0zgdAZHzu6qMQvRL5hajrn1n91CbOpbISD08qNLyrdkt-bFTWhAI4vMQFh6WeZu0fM4lFd2NcRwr3XPksINHaQ-G_xBniIqbw0Ls1jF44-csFCur-kEgU8awapJzKnqDKgw","e":"AQAB","alg":"RS256","kid":"2011-04-29"}"#;
    let key = ClassicalPublicKey::from_jwk(jwk).unwrap();
    assert_eq!(
        crate::encoding::base64url_encode(&key.jwk_thumbprint().unwrap()),
        "NzbLsXh8uDCcd-6MNwXF4W_7noWXFZAfHkxZsRGC9Xs"
    );
}

#[test]
fn generation_is_injected_and_reproducible() {
    for spec in [ClassicalKeySpec::EcP256, ClassicalKeySpec::EcP384] {
        let a = ClassicalPrivateKey::generate_with(spec, &mut DeterministicRng::from_seed([1; 32]))
            .unwrap();
        let b = ClassicalPrivateKey::generate_with(spec, &mut DeterministicRng::from_seed([1; 32]))
            .unwrap();
        assert_eq!(a.public_key(), b.public_key());
        assert_eq!(a.key_type(), spec.key_type());
    }
    // One seeded 2048-bit RSA generation (slow in debug builds).
    let rsa = ClassicalPrivateKey::generate_with(
        ClassicalKeySpec::Rsa2048,
        &mut DeterministicRng::from_seed([2; 32]),
    )
    .unwrap();
    assert_eq!(rsa.public_key().rsa_bits(), Some(2048));
    assert_eq!(rsa.public_key().rsa_components().unwrap().1, vec![1, 0, 1]);
    let ct = rsa.public_key().rsa_oaep_encrypt(b"k").unwrap();
    assert_eq!(rsa.rsa_oaep_decrypt(&ct).unwrap().expose(), b"k");
    // An empty label is no label; a label must be repeated exactly.
    assert_eq!(
        rsa.rsa_oaep_decrypt_with_label(&ct, b"").unwrap().expose(),
        b"k"
    );
    let labelled = rsa
        .public_key()
        .rsa_oaep_encrypt_with_label(b"k", b"case 7")
        .unwrap();
    assert_eq!(
        rsa.rsa_oaep_decrypt_with_label(&labelled, b"case 7")
            .unwrap()
            .expose(),
        b"k"
    );
    for wrong in [&b""[..], b"case 8", b"case 7 "] {
        assert!(
            rsa.rsa_oaep_decrypt_with_label(&labelled, wrong)
                .unwrap_err()
                .is_verification_failure()
        );
    }
    let too_long = vec![0u8; 256 - 65];
    assert!(
        rsa.public_key()
            .rsa_oaep_encrypt(&too_long)
            .unwrap_err()
            .is_malformed()
    );
    assert!(
        test_key("ec_p256")
            .rsa_oaep_decrypt(&ct)
            .unwrap_err()
            .is_unsupported()
    );
}

#[test]
fn strict_parsing() {
    let key = test_key("ec_p256");
    let alg = ClassicalAlgorithm::EcdsaP256Sha256;
    let sig = key.sign(alg, b"m").unwrap();
    let der = sig.to_der().unwrap();
    // A BER long-form length is refused.
    let mut ber = vec![0x30, 0x81, der[1]];
    ber.extend_from_slice(&der[2..]);
    assert!(
        ClassicalSignature::from_ecdsa_der(alg, &ber)
            .unwrap_err()
            .is_malformed()
    );
    let mut trailing = der.clone();
    trailing.push(0);
    assert!(ClassicalSignature::from_ecdsa_der(alg, &trailing).is_err());
    assert!(ClassicalSignature::from_ecdsa_fixed(alg, &[0u8; 64]).is_err());
    assert!(ClassicalSignature::from_ecdsa_fixed(alg, &sig.as_bytes()[..63]).is_err());
    assert!(
        ClassicalSignature::from_ecdsa_der(ClassicalAlgorithm::RsaPssSha256, &der)
            .unwrap_err()
            .is_unsupported()
    );
    assert!(
        ClassicalSignature::from_rsa(alg, &[1])
            .unwrap_err()
            .is_unsupported()
    );
    // A compressed-point SPKI is not the canonical form this crate writes.
    let compressed = key.public_key().ec_point(true).unwrap();
    assert_eq!(
        ClassicalPublicKey::from_sec1(ClassicalKeyType::EcP256, &compressed).unwrap(),
        *key.public_key()
    );
    // Unsupported algorithms: an Ed25519 SPKI and a secp256k1 SPKI.
    let ed = hex_decode(
        "302a300506032b6570032100d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a",
    )
    .unwrap();
    assert!(
        ClassicalPublicKey::from_spki_der(&ed)
            .unwrap_err()
            .is_unsupported()
    );
    let k1 = hex_decode("3056301006072a8648ce3d020106052b8104000a034200040ab3eab8d06bbd9cd7e9e17fbe40d14d0c55a1d9f2e4b3dfa2bbeeef9d6a9f6b3bdb3cb1d2c3fa6e64f3b8a1e9e2c1f2d6b3e2a2a7a2e9b5d1f1c8a3c9e1f3b5d7a9").unwrap();
    assert!(ClassicalPublicKey::from_spki_der(&k1).is_err());
    // RSA keys under 2048 bits are refused (Wycheproof's 1024-bit key).
    let small = rsa::PrivateKey::new(
        &mut crate::rng_bridge::operation_rng(&mut DeterministicRng::from_seed([4; 32])).unwrap(),
        1024,
    )
    .unwrap();
    use rsa::pkcs8::EncodePublicKey;
    let der = small.to_public_key().to_public_key_der().unwrap();
    assert!(
        ClassicalPublicKey::from_spki_der(der.as_bytes())
            .unwrap_err()
            .is_malformed()
    );
    assert!(
        ClassicalPublicKey::from_spki_der(&vec![0x30; MAX_CLASSICAL_DER_LEN + 1])
            .unwrap_err()
            .is_limit_exceeded()
    );
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn parsers_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..600)) {
        let _ = ClassicalPublicKey::from_spki_der(&bytes);
        let _ = ClassicalPrivateKey::from_pkcs8_der(&bytes);
        for &alg in ClassicalAlgorithm::ALL {
            let _ = ClassicalSignature::from_bytes(alg, &bytes);
            if !alg.is_rsa() {
                let _ = ClassicalSignature::from_ecdsa_der(alg, &bytes);
            }
        }
        let text = String::from_utf8_lossy(&bytes);
        let _ = ClassicalPublicKey::from_jwk(&text);
        let _ = ClassicalPrivateKey::from_jwk(&text);
        let _ = ClassicalPublicKey::from_spki_pem(&text);
        let _ = ClassicalPublicKey::from_sec1(ClassicalKeyType::EcP256, &bytes);
        let _ = ClassicalPublicKey::from_sec1(ClassicalKeyType::EcP384, &bytes);
        let _ = ClassicalPublicKey::from_rsa_components(&bytes, &[1, 0, 1]);
    }
}

/// RSA private JWK members computed by an independent implementation
/// (python `cryptography` 48 from the OpenSSL-generated test key, by
/// `tests/data/rsa_private_jwk.py`).
#[test]
fn rsa_private_jwk_matches_independent_implementation() {
    let expected = include_str!("../../tests/data/rsa_2048_private_jwk.json").trim();
    let key =
        ClassicalPrivateKey::from_pkcs8_pem(include_str!("../../tests/data/test_rsa_2048.pk8.pem"))
            .unwrap();
    let jwk = key.to_jwk().unwrap();
    assert_eq!(std::str::from_utf8(jwk.expose()).unwrap(), expected);
    let parsed = ClassicalPrivateKey::from_jwk(expected).unwrap();
    assert_eq!(parsed.key_id(), key.key_id());
    assert_eq!(
        parsed.to_pkcs8_der().unwrap().expose(),
        key.to_pkcs8_der().unwrap().expose()
    );
    let mut m: serde_json::Map<String, serde_json::Value> = serde_json::from_str(expected).unwrap();
    // Every CRT member must be present and consistent.
    for member in ["d", "p", "q", "dp", "dq", "qi"] {
        let mut missing = m.clone();
        missing.remove(member);
        assert!(
            ClassicalPrivateKey::from_jwk(&serde_json::Value::Object(missing).to_string()).is_err(),
            "{member}"
        );
    }
    for member in ["dp", "dq", "qi", "d"] {
        let mut wrong = m.clone();
        let mut bytes = crate::encoding::base64url_decode(wrong[member].as_str().unwrap()).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 2;
        wrong.insert(
            member.into(),
            crate::encoding::base64url_encode(&bytes).into(),
        );
        assert!(
            ClassicalPrivateKey::from_jwk(&serde_json::Value::Object(wrong).to_string())
                .unwrap_err()
                .is_malformed(),
            "{member}"
        );
    }
    m.insert("oth".into(), serde_json::json!([]));
    assert!(
        ClassicalPrivateKey::from_jwk(&serde_json::Value::Object(m).to_string())
            .unwrap_err()
            .is_unsupported()
    );
}
