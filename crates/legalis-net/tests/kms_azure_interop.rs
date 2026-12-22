//! Interoperability with an independent Azure Key Vault implementation.
//!
//! Run against `nagyesta/lowkey-vault`, published on the same port inside
//! and outside the container (its vault URIs include the port):
//!
//! ```text
//! docker run --rm -d --name legalis-2c-kms-azure -p 127.0.0.1:$PORT:$PORT \
//!     -e LOWKEY_ARGS="--server.port=$PORT" nagyesta/lowkey-vault:7.4.38-ubi10-minimal
//! openssl s_client -connect 127.0.0.1:$PORT </dev/null | openssl x509 > lowkey.pem
//! LEGALIS_TEST_KMS_AZURE_ADDR=https://127.0.0.1:$PORT LEGALIS_TEST_KMS_AZURE_CA_PEM=lowkey.pem \
//!     cargo nextest run -p legalis-net --features kms-azure --test kms_azure_interop --run-ignored all
//! ```
//!
//! Skips cleanly when the variables are unset. The emulator accepts any
//! bearer token, so a static token is used; the Entra ID token source is
//! covered by the in-process mock only. `LEGALIS_TEST_KMS_AZURE_API_VERSION`
//! overrides the API version.
#![cfg(feature = "kms-azure")]

use std::sync::Arc;

use legalis_crypto::aead::AeadAlgorithm;
use legalis_crypto::classical::{ClassicalAlgorithm, ClassicalKeySpec, ClassicalSignature};
use legalis_crypto::keystore::{KeyBackend, KeySpec, KeyStatus, RawSignInput, RawSignatureScheme};
use legalis_net::HttpClientOptions;
use legalis_net::http::HttpClient;
use legalis_net::kms::azure::{
    KeyVaultClient, KeyVaultCreateKey, KeyVaultCurve, KeyVaultEncryptionAlgorithm,
    KeyVaultKeyStore, KeyVaultSignatureAlgorithm,
};
use legalis_net::kms::entra::{AccessToken, StaticAccessToken};

fn client() -> Option<Result<KeyVaultClient, Box<dyn std::error::Error>>> {
    let (Ok(addr), Ok(ca)) = (
        std::env::var("LEGALIS_TEST_KMS_AZURE_ADDR"),
        std::env::var("LEGALIS_TEST_KMS_AZURE_CA_PEM"),
    ) else {
        eprintln!(
            "LEGALIS_TEST_KMS_AZURE_ADDR / LEGALIS_TEST_KMS_AZURE_CA_PEM are not set; skipping"
        );
        return None;
    };
    Some((|| {
        let pem = std::fs::read(ca)?;
        let options = HttpClientOptions::new()
            .no_proxy()
            .without_public_roots()
            .add_root_certificates_pem(&pem)?;
        let mut builder = KeyVaultClient::builder(addr)
            .token_source(Arc::new(StaticAccessToken::new(AccessToken::new(
                "emulator-token",
                None,
            )?)))
            .http_client(HttpClient::new(&options)?);
        if let Ok(version) = std::env::var("LEGALIS_TEST_KMS_AZURE_API_VERSION") {
            builder = builder.api_version(version);
        }
        Ok(builder.build()?)
    })())
}

fn suffix() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    format!("{nanos:x}")
}

#[tokio::test]
#[ignore = "needs an Azure Key Vault emulator (LEGALIS_TEST_KMS_AZURE_ADDR)"]
async fn client_against_emulator() -> Result<(), Box<dyn std::error::Error>> {
    let Some(client) = client() else {
        return Ok(());
    };
    let client = client?;
    let run = suffix();
    for (request, algorithm) in [
        (
            KeyVaultCreateKey::ec(KeyVaultCurve::P256),
            KeyVaultSignatureAlgorithm::Es256,
        ),
        (
            KeyVaultCreateKey::ec(KeyVaultCurve::P384),
            KeyVaultSignatureAlgorithm::Es384,
        ),
        (
            KeyVaultCreateKey::rsa_signing(2048),
            KeyVaultSignatureAlgorithm::Ps256,
        ),
        (
            KeyVaultCreateKey::rsa_signing(3072),
            KeyVaultSignatureAlgorithm::Rs384,
        ),
    ] {
        let name = format!("legalis-{}-{run}", algorithm.as_str().to_ascii_lowercase());
        let key = client.create_key(&name, &request).await?;
        let digest = vec![0x42_u8; algorithm.digest_len()];
        // Verified locally by the client before it returns.
        let signature = client
            .sign(&name, Some(key.version()), algorithm, &digest)
            .await?;
        let alg = algorithm.classical();
        let public = key.public_key().ok_or("no public key")?;
        let parsed = if alg.ec_curve().is_some() {
            ClassicalSignature::from_ecdsa_fixed(alg, signature.as_bytes())?
        } else {
            ClassicalSignature::from_rsa(alg, signature.as_bytes())?
        };
        public.verify_digest(alg, &digest, &parsed)?;
        assert!(
            client
                .verify(
                    &name,
                    Some(key.version()),
                    algorithm,
                    &digest,
                    signature.as_bytes()
                )
                .await?
        );
        eprintln!(
            "{}: signature verified locally and by the emulator",
            algorithm.as_str()
        );
    }

    let name = format!("legalis-wrap-{run}");
    let key = client
        .create_key(&name, &KeyVaultCreateKey::rsa_wrapping(3072))
        .await?;
    let alg = KeyVaultEncryptionAlgorithm::RsaOaep256;
    let (_, wrapped) = client.wrap_key(&name, None, alg, &[9; 32]).await?;
    assert_eq!(
        client
            .unwrap_key(&name, key.version(), alg, &wrapped)
            .await?
            .expose(),
        &[9; 32]
    );
    // Wrapped locally with legalis-crypto, unwrapped by the emulator.
    let local = key
        .public_key()
        .ok_or("no key")?
        .rsa_oaep_encrypt(b"locally wrapped")?;
    assert_eq!(
        client
            .unwrap_key(&name, key.version(), alg, &local)
            .await?
            .expose(),
        b"locally wrapped"
    );
    let rotated = client.rotate_key(&name).await?;
    assert_ne!(rotated.version(), key.version());
    assert!(client.list_versions(&name, 100).await?.len() >= 2);
    assert!(
        client
            .list_keys(1000)
            .await?
            .iter()
            .any(|k| k.name() == name)
    );
    client.delete_key(&name).await?;
    Ok(())
}

#[test]
#[ignore = "needs an Azure Key Vault emulator (LEGALIS_TEST_KMS_AZURE_ADDR)"]
fn key_store_against_emulator() -> Result<(), Box<dyn std::error::Error>> {
    let Some(client) = client() else {
        return Ok(());
    };
    let store = KeyVaultKeyStore::new(client?)?;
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
    assert_eq!(next.predecessor(), Some(data.key_id()));
    assert_eq!(store.key_info(&data.key_id())?.status(), KeyStatus::Retired);
    // Retired in the service: wrapKey is gone, unwrapKey remains.
    assert!(store.seal(&data.key_id(), b"x", b"").is_err());
    assert_eq!(
        store.open(&data.key_id(), &sealed, b"ad")?.expose(),
        b"interop"
    );
    let sealed2 = store.seal(&next.key_id(), b"after rotation", b"")?;
    assert_eq!(
        store.open(&next.key_id(), &sealed2, b"")?.expose(),
        b"after rotation"
    );
    Ok(())
}
