//! Interoperability with an independent AWS KMS implementation.
//!
//! Run against an emulator such as `nsmithuk/local-kms`:
//!
//! ```text
//! docker run --rm -d --name legalis-2c-kms-aws -p 127.0.0.1::8080 -e KMS_REGION=eu-west-1 nsmithuk/local-kms
//! LEGALIS_TEST_KMS_AWS_ADDR=http://127.0.0.1:<port> cargo nextest run -p legalis-net \
//!     --features kms-aws --test kms_aws_interop --run-ignored all
//! ```
//!
//! Skips cleanly when `LEGALIS_TEST_KMS_AWS_ADDR` is unset. ML-DSA is
//! exercised only if the emulator offers it.
#![cfg(feature = "kms-aws")]

use std::collections::BTreeMap;

use legalis_crypto::aead::AeadAlgorithm;
use legalis_crypto::classical::{ClassicalAlgorithm, ClassicalKeySpec, ClassicalSignature};
use legalis_crypto::keystore::{KeyBackend, KeySpec, KeyStatus, RawSignInput, RawSignatureScheme};
use legalis_crypto::sign::SignatureAlgorithm;
use legalis_net::HttpClientOptions;
use legalis_net::http::HttpClient;
use legalis_net::kms::aws::{
    AwsCreateKey, AwsEncryptionAlgorithm, AwsKeySpec, AwsKeyUsage, AwsKmsClient, AwsKmsKeyStore,
    AwsMessage, AwsSigningAlgorithm,
};
use legalis_net::sigv4::Credentials;

const REGION: &str = "eu-west-1";

fn client() -> Option<Result<AwsKmsClient, Box<dyn std::error::Error>>> {
    let Ok(addr) = std::env::var("LEGALIS_TEST_KMS_AWS_ADDR") else {
        eprintln!("LEGALIS_TEST_KMS_AWS_ADDR is not set; skipping");
        return None;
    };
    Some((|| {
        let http = HttpClient::new(&HttpClientOptions::new().no_proxy())?;
        Ok(AwsKmsClient::builder(REGION)
            .credentials(Credentials::new("AKIDLOCALKMS", "local-kms-secret"))
            .endpoint(addr)
            .allow_plain_http(true)
            .http_client(http)
            .build()?)
    })())
}

#[tokio::test]
#[ignore = "needs an AWS KMS emulator (LEGALIS_TEST_KMS_AWS_ADDR)"]
async fn client_against_emulator() -> Result<(), Box<dyn std::error::Error>> {
    let Some(client) = client() else {
        return Ok(());
    };
    let client = client?;

    // Signatures made by the emulator verify with legalis-crypto (the
    // client also verifies each one before returning it).
    for (spec, algorithm) in [
        (AwsKeySpec::EccNistP256, AwsSigningAlgorithm::EcdsaSha256),
        (AwsKeySpec::EccNistP384, AwsSigningAlgorithm::EcdsaSha384),
        (
            AwsKeySpec::Rsa3072,
            AwsSigningAlgorithm::RsassaPkcs1V15Sha384,
        ),
    ] {
        let key = client
            .create_key(
                &AwsCreateKey::new(spec.clone(), AwsKeyUsage::SignVerify)
                    .tag("legalis-interop", "1"),
            )
            .await?;
        let signature = client
            .sign(key.arn(), algorithm, AwsMessage::Raw(b"interop message"))
            .await?;
        let public = client.get_public_key(key.arn()).await?;
        let classical = public.classical().ok_or("no classical key")?;
        let alg = algorithm.classical().ok_or("not classical")?;
        let parsed = if alg.ec_curve().is_some() {
            ClassicalSignature::from_ecdsa_der(alg, signature.as_bytes())?
        } else {
            ClassicalSignature::from_rsa(alg, signature.as_bytes())?
        };
        classical.verify(alg, b"interop message", &parsed)?;
        assert!(
            client
                .verify(
                    key.arn(),
                    algorithm,
                    AwsMessage::Raw(b"interop message"),
                    signature.as_bytes()
                )
                .await?
        );
        assert!(
            !client
                .verify(
                    key.arn(),
                    algorithm,
                    AwsMessage::Raw(b"other message"),
                    signature.as_bytes()
                )
                .await?
        );
        eprintln!("{spec}: {} signature verified", algorithm.as_str());
    }

    // RSASSA-PSS: AWS documents a salt as long as the digest. Emulators
    // that use another salt length (local-kms signs with the maximum) are
    // refused, never passed through.
    let pss = client
        .create_key(&AwsCreateKey::new(
            AwsKeySpec::Rsa2048,
            AwsKeyUsage::SignVerify,
        ))
        .await?;
    match client
        .sign(
            pss.arn(),
            AwsSigningAlgorithm::RsassaPssSha256,
            AwsMessage::Raw(b"interop message"),
        )
        .await
    {
        Ok(_) => eprintln!("RSASSA_PSS_SHA_256 signature (digest-length salt) verified"),
        Err(error)
            if matches!(
                error.as_kms(),
                Some(legalis_net::kms::KmsError::SignatureMismatch { .. })
            ) =>
        {
            eprintln!(
                "the emulator's RSASSA-PSS salt length differs from AWS's: refused ({error})"
            );
        }
        Err(error) => return Err(error.into()),
    }

    // Symmetric encryption and data keys.
    let key = client.create_key(&AwsCreateKey::symmetric()).await?;
    let mut context = BTreeMap::new();
    context.insert("purpose".to_string(), "interop".to_string());
    let blob = client
        .encrypt(
            key.arn(),
            AwsEncryptionAlgorithm::SymmetricDefault,
            b"secret",
            &context,
        )
        .await?;
    let plain = client
        .decrypt(
            key.arn(),
            AwsEncryptionAlgorithm::SymmetricDefault,
            &blob,
            &context,
        )
        .await?;
    assert_eq!(plain.expose(), b"secret");
    assert!(
        client
            .decrypt(
                key.arn(),
                AwsEncryptionAlgorithm::SymmetricDefault,
                &blob,
                &BTreeMap::new()
            )
            .await
            .is_err()
    );
    let data_key = client
        .generate_data_key(key.arn(), AeadAlgorithm::Aes256Gcm, &context)
        .await?;
    let unwrapped = client
        .decrypt(
            key.arn(),
            AwsEncryptionAlgorithm::SymmetricDefault,
            data_key.ciphertext_blob(),
            &context,
        )
        .await?;
    assert_eq!(unwrapped.expose(), data_key.plaintext().expose_secret());

    // RSA-OAEP: encrypted locally with the public key, decrypted by the
    // emulator.
    let rsa = client
        .create_key(&AwsCreateKey::new(
            AwsKeySpec::Rsa2048,
            AwsKeyUsage::EncryptDecrypt,
        ))
        .await?;
    let public = client.get_public_key(rsa.arn()).await?;
    let ct = public
        .classical()
        .ok_or("no key")?
        .rsa_oaep_encrypt(b"wrapped key")?;
    let pt = client
        .decrypt(
            rsa.arn(),
            AwsEncryptionAlgorithm::RsaesOaepSha256,
            &ct,
            &BTreeMap::new(),
        )
        .await?;
    assert_eq!(pt.expose(), b"wrapped key");

    // Listing, tags, aliases.
    let tags = client.list_tags(key.arn()).await?;
    eprintln!("symmetric key tags: {tags:?}");
    client
        .create_alias("alias/legalis-interop", key.arn())
        .await?;
    assert_eq!(
        client.describe_key("alias/legalis-interop").await?.arn(),
        key.arn()
    );
    let page = client.list_keys(100, None).await?;
    assert!(page.keys().iter().any(|k| k.key_arn() == key.arn()));

    // ML-DSA, if the emulator has it.
    match client.create_key(&AwsCreateKey::ml_dsa_65()).await {
        Ok(ml) => {
            let signature = client
                .sign(
                    ml.arn(),
                    AwsSigningAlgorithm::MlDsaShake256,
                    AwsMessage::Raw(b"pq"),
                )
                .await?;
            eprintln!(
                "ML-DSA-65 signature of {} bytes verified",
                signature.as_bytes().len()
            );
        }
        Err(error) => eprintln!("the emulator has no ML-DSA keys: {error}"),
    }
    Ok(())
}

#[test]
#[ignore = "needs an AWS KMS emulator (LEGALIS_TEST_KMS_AWS_ADDR)"]
fn key_store_against_emulator() -> Result<(), Box<dyn std::error::Error>> {
    let Some(first) = client() else { return Ok(()) };
    let store = AwsKmsKeyStore::new(first?)?;
    let ec = store.generate(KeySpec::Classical(ClassicalKeySpec::EcP256))?;
    let alg = ClassicalAlgorithm::EcdsaP256Sha256;
    let sig = store.sign_raw(
        &ec.key_id(),
        RawSignatureScheme::Classical(alg),
        RawSignInput::Message(b"m"),
    )?;
    let public = ec
        .public_key()
        .as_classical()
        .cloned()
        .ok_or("not classical")?;
    public.verify(alg, b"m", &ClassicalSignature::from_ecdsa_fixed(alg, &sig)?)?;

    let data = store.generate(KeySpec::DataKey(AeadAlgorithm::XChaCha20Poly1305))?;
    let sealed = store.seal(&data.key_id(), b"interop", b"ad")?;
    assert_eq!(
        store.open(&data.key_id(), &sealed, b"ad")?.expose(),
        b"interop"
    );
    assert!(store.open(&data.key_id(), &sealed, b"other").is_err());
    let next = store.rotate(&data.key_id())?;
    assert_eq!(store.key_info(&data.key_id())?.status(), KeyStatus::Retired);
    assert_eq!(
        store.open(&data.key_id(), &sealed, b"ad")?.expose(),
        b"interop"
    );
    assert_eq!(next.predecessor(), Some(data.key_id()));

    match store.generate(KeySpec::Signing(SignatureAlgorithm::MlDsa65)) {
        Ok(info) => {
            let public = info
                .public_key()
                .as_signing()
                .cloned()
                .ok_or("not signing")?;
            let signature = store.sign(&info.key_id(), "legalis/interop/v1", b"m")?;
            public.verify("legalis/interop/v1", b"m", &signature)?;
            eprintln!("framed ML-DSA-65 signature through the emulator verified");
        }
        Err(error) => eprintln!("the emulator has no ML-DSA keys: {error}"),
    }
    // A fresh store finds the managed keys by their tags.
    let client2 = client().ok_or("unset")??;
    let fresh = AwsKmsKeyStore::new(client2)?;
    let listed = fresh.list()?;
    assert!(
        listed
            .iter()
            .any(|k| k.key_id() == data.key_id() && k.status() == KeyStatus::Retired)
    );
    Ok(())
}

/// Signs with ML-DSA through the key store (μ computed by this crate, sent
/// as `EXTERNAL_MU` to the in-process mock) and verifies the result as a
/// pure FIPS 204 signature with the `openssl` command line tool, an
/// independent implementation. Skips cleanly without `openssl` or without
/// ML-DSA support in it.
#[cfg(feature = "test-util")]
#[test]
#[ignore = "uses the openssl command line tool"]
fn external_mu_signatures_verify_with_openssl() -> Result<(), Box<dyn std::error::Error>> {
    use legalis_net::test_util::kms::MockAwsKms;
    use std::process::Command;

    let probe = Command::new("openssl")
        .args(["list", "-signature-algorithms"])
        .output();
    let Ok(probe) = probe else {
        eprintln!("openssl is not installed; skipping");
        return Ok(());
    };
    if !String::from_utf8_lossy(&probe.stdout)
        .to_ascii_uppercase()
        .contains("ML-DSA")
    {
        eprintln!("this openssl has no ML-DSA; skipping");
        return Ok(());
    }
    let mock = MockAwsKms::start(REGION, "AKID", "secret")?;
    let client = AwsKmsClient::builder(REGION)
        .credentials(Credentials::new("AKID", "secret"))
        .endpoint(mock.endpoint())
        .allow_plain_http(true)
        .http_client(mock.http_client()?)
        .build()?;
    let store = AwsKmsKeyStore::new(client.clone())?;
    let dir = TempDir::new()?;
    for algorithm in [SignatureAlgorithm::MlDsa65, SignatureAlgorithm::MlDsa87] {
        let info = store.generate(KeySpec::Signing(algorithm))?;
        let message = b"Statute 42: every signature is checked before release.";
        let signature = store.sign_raw(
            &info.key_id(),
            RawSignatureScheme::MlDsa,
            RawSignInput::Message(message),
        )?;
        let arn = store.arn(&info.key_id())?;
        let spki = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(client.get_public_key(&arn))?;
        let (key, msg, sig) = (
            dir.path().join("pub.der"),
            dir.path().join("msg"),
            dir.path().join("sig"),
        );
        std::fs::write(&key, spki.spki_der())?;
        std::fs::write(&msg, message)?;
        std::fs::write(&sig, &signature)?;
        let verify = |message: &std::path::Path| -> Result<bool, std::io::Error> {
            let out = Command::new("openssl")
                .args([
                    "pkeyutl", "-verify", "-pubin", "-keyform", "DER", "-rawin", "-inkey",
                ])
                .arg(&key)
                .arg("-in")
                .arg(message)
                .arg("-sigfile")
                .arg(&sig)
                .output()?;
            Ok(out.status.success())
        };
        assert!(verify(&msg)?, "openssl rejected the {algorithm} signature");
        let other = dir.path().join("other");
        std::fs::write(&other, b"Statute 43")?;
        assert!(
            !verify(&other)?,
            "openssl accepted a signature of another message"
        );
        eprintln!("{algorithm}: openssl verified the EXTERNAL_MU signature");
    }
    Ok(())
}

/// A scratch directory under `std::env::temp_dir()`, removed on drop.
#[cfg(feature = "test-util")]
struct TempDir(std::path::PathBuf);

#[cfg(feature = "test-util")]
impl TempDir {
    fn new() -> std::io::Result<Self> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default();
        let path = std::env::temp_dir().join(format!(
            "legalis-kms-openssl-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path)?;
        Ok(Self(path))
    }

    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

#[cfg(feature = "test-util")]
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
