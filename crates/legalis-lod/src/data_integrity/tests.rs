//! The vectors are those of *Data Integrity EdDSA Cryptosuites v1.0*,
//! appendix B, copied into `tests/data`.

use super::proof::{hash_data, split};
use super::rdf::canonical_n_quads;
use super::*;
use crate::credential_proof::{CredentialTrust, PresentationRequest, ProofError};
use crate::did::{Did, DidKey};
use crate::verifiable::{CredentialSubject, VerifiableCredential};
use chrono::{DateTime, TimeZone, Utc};
use legalis_crypto::encoding::hex_encode;
use legalis_crypto::external::RawEd25519Signer;
use legalis_crypto::hash::sha256;
use legalis_crypto::multiformats::multibase_decode;
use legalis_crypto::sign::{PublicKey, Validity};
use proptest::prelude::*;
use serde_json::{Value, json};

const EXAMPLES: &str = "https://www.w3.org/ns/credentials/examples/v2";

fn vectors() -> Value {
    serde_json::from_str(include_str!("../../tests/data/w3c-eddsa-rdfc-2022.json")).unwrap()
}

fn contexts() -> ContextSet {
    let text = include_str!("../../tests/data/w3c-credentials-examples-v2.jsonld");
    ContextSet::standard().with_context(EXAMPLES, text).unwrap()
}

fn did_key(multikey: &str) -> PublicKey {
    DidKey::public_key(&Did::new("key", multikey)).unwrap()
}

fn signer(seed: u8) -> RawEd25519Signer {
    RawEd25519Signer::from_seed(&[seed; 32])
}

fn at(day: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 3, day, 0, 0, 0).unwrap()
}

/// A trust in the did:key of a signer, and the name of its method.
fn trusted(trust: &mut CredentialTrust, signer: &RawEd25519Signer) -> (String, String) {
    let did = DidKey::from_ed25519(&signer.public_key()).unwrap();
    let method = trust.authorize_did_key(&did).unwrap();
    (did.to_uri(), method)
}

fn credential(issuer: &str) -> Value {
    json!({
        "@context": [CREDENTIALS_V2, LEGALIS_CREDENTIALS_V1],
        "id": "urn:credential:1",
        "type": ["VerifiableCredential"],
        "issuer": issuer,
        "validFrom": "2026-03-01T00:00:00Z",
        "validUntil": "2026-03-20T00:00:00Z",
        "credentialSubject": { "id": "https://justice.example/statute/1", "title": "Data Act" },
    })
}

#[test]
fn the_contexts_are_those_the_w3c_published() {
    for (url, digest) in [
        (
            CREDENTIALS_V1,
            "ab4ddd9a531758807a79a5b450510d61ae8d147eab966cc9a200c07095b0cdcc",
        ),
        (
            CREDENTIALS_V2,
            "59955ced6697d61e03f2b2556febe5308ab16842846f5b586d7f1f7adec92734",
        ),
        (
            DATA_INTEGRITY_V2,
            "67f21e6e33a6c14e5ccfd2fc7865f7474fb71a04af7e94136cb399dfac8ae8f4",
        ),
    ] {
        let text = ContextSet::standard().document(url).unwrap().to_string();
        assert_eq!(sha256(text.as_bytes()).to_hex(), digest, "{url}");
    }
}

#[test]
fn the_vector_of_the_w3c_is_reproduced_step_by_step() {
    let vector = &vectors()["b1"];
    let contexts = contexts();
    let (document, proofs) = split(&vector["signed"]).unwrap();
    assert_eq!(
        canonical_n_quads(&document, &contexts).unwrap(),
        vector["canonical"].as_str().unwrap()
    );
    let mut options = proofs[0].clone();
    options.remove("proofValue");
    options.insert("@context".into(), document["@context"].clone());
    assert_eq!(
        canonical_n_quads(&Value::Object(options), &contexts).unwrap(),
        vector["canonicalProof"].as_str().unwrap()
    );
    let hashes = hash_data(&document, &proofs[0], &proofs, &contexts).unwrap();
    assert_eq!(hex_encode(&hashes[..32]), vector["proofHash"]);
    assert_eq!(hex_encode(&hashes[32..]), vector["hash"]);

    // The same key makes the same proof.
    let (_, secret) = multibase_decode(vector["secretKeyMultibase"].as_str().unwrap()).unwrap();
    let signer = RawEd25519Signer::from_seed(secret[2..].try_into().unwrap());
    let created = DateTime::parse_from_rfc3339(proofs[0]["created"].as_str().unwrap()).unwrap();
    let method = proofs[0]["verificationMethod"].as_str().unwrap();
    let options = ProofOptions::assertion(method).created(created.with_timezone(&Utc));
    let signed = add_proof(&document, &options, &contexts, &signer).unwrap();
    assert_eq!(
        signed["proof"]["proofValue"],
        vector["signed"]["proof"]["proofValue"]
    );
}

#[test]
fn the_vector_holds_for_its_key_and_not_for_its_issuer() {
    let vector = &vectors()["b1"];
    let contexts = contexts();
    let multikey = vector["publicKeyMultibase"].as_str().unwrap();
    verify_proof(&vector["signed"], &did_key(multikey), &contexts).unwrap();
    let other = PublicKey::from_ed25519(signer(1).public_key()).unwrap();
    assert!(matches!(
        verify_proof(&vector["signed"], &other, &contexts),
        Err(ProofError::Refused(_))
    ));
    // The issuer is https://vc.example, the key a did:key: nothing in the
    // document says that the key is the issuer's.
    let mut trust = CredentialTrust::new();
    trust.authorize_did_key(&Did::new("key", multikey)).unwrap();
    assert!(matches!(
        DocumentVerifier::new(&trust, &contexts).verify_credential(&vector["signed"], at(1)),
        Err(ProofError::UntrustedMethod { .. })
    ));
}

#[test]
fn the_proof_set_and_chain_of_the_w3c_hold() {
    for name in ["proofSet", "proofChain"] {
        let signed = &vectors()[name];
        let (document, proofs) = split(signed).unwrap();
        assert!(proofs.len() > 1);
        for proof in &proofs {
            let method = proof["verificationMethod"].as_str().unwrap();
            let key = did_key(method.rsplit('#').next().unwrap());
            proof::check_proof(&document, proof, &proofs, &contexts(), &key).unwrap();
        }
    }
}

#[test]
fn a_changed_credential_is_refused() {
    let mut trust = CredentialTrust::new();
    let signer = signer(1);
    let (issuer, method) = trusted(&mut trust, &signer);
    let contexts = ContextSet::standard();
    let options = ProofOptions::assertion(&method).created(at(2));
    let signed = add_proof(&credential(&issuer), &options, &contexts, &signer).unwrap();
    let verifier = DocumentVerifier::new(&trust, &contexts);
    let verified = verifier.verify_credential(&signed, at(3)).unwrap();
    assert_eq!(verified.issuer, issuer);
    assert_eq!(verified.subjects, ["https://justice.example/statute/1"]);

    type Change = fn(&mut Value);
    let changes: [(&str, Change); 13] = [
        ("a claim", |d| d["credentialSubject"]["title"] = json!("X")),
        ("another claim", |d| {
            d["credentialSubject"]["more"] = json!("X")
        }),
        ("the subject", |d| {
            d["credentialSubject"]["id"] = json!("urn:x")
        }),
        ("the end", |d| {
            d["validUntil"] = json!("2026-04-20T00:00:00Z")
        }),
        ("the time of the proof", |d| {
            d["proof"]["created"] = json!("2026-03-01T00:00:00Z")
        }),
        ("an end of the proof", |d| {
            d["proof"]["expires"] = json!("2027-01-01T00:00:00Z")
        }),
        ("a term nobody defines", |d| d["proof"]["note"] = json!("X")),
        ("a null", |d| d["credentialSubject"]["note"] = Value::Null),
        ("an empty list", |d| {
            d["credentialSubject"]["note"] = json!([])
        }),
        ("a keyword", |d| {
            d["credentialSubject"]["@index"] = json!("X")
        }),
        ("a relative type", |d| {
            d["type"] = json!(["VerifiableCredential", "@x y"])
        }),
        ("an identifier that is none", |d| {
            d["id"] = json!("not an iri")
        }),
        ("the value", |d| {
            let value = d["proof"]["proofValue"].as_str().unwrap();
            d["proof"]["proofValue"] = json!(format!("z1{}", &value[1..]));
        }),
    ];
    for (what, change) in changes {
        let mut changed = signed.clone();
        change(&mut changed);
        assert!(
            verifier.verify_credential(&changed, at(3)).is_err(),
            "{what}"
        );
    }
    assert!(matches!(
        verifier.verify_credential(&signed, at(1)),
        Err(ProofError::NotYetValid(_))
    ));
    assert!(matches!(
        verifier.verify_credential(&signed, at(20)),
        Err(ProofError::Expired(_))
    ));
    let mut unsigned = signed.clone();
    unsigned.as_object_mut().unwrap().remove("proof");
    assert_eq!(
        verifier.verify_credential(&unsigned, at(3)),
        Err(ProofError::Missing)
    );
}

#[test]
fn what_would_not_be_signed_cannot_be_signed() {
    let signer = signer(1);
    let mut trust = CredentialTrust::new();
    let (issuer, method) = trusted(&mut trust, &signer);
    let contexts = ContextSet::standard();
    let options = ProofOptions::assertion(&method);
    // Without the legalis vocabulary, "title" means nothing.
    let mut document = credential(&issuer);
    document["@context"] = json!([CREDENTIALS_V2]);
    let error = add_proof(&document, &options, &contexts, &signer).unwrap_err();
    assert!(error.to_string().contains("title"), "{error}");
    for context in [
        json!([CREDENTIALS_V2, "https://unknown.example/v1"]),
        json!([CREDENTIALS_V2, { "title": "https://x.example/" }]),
        json!([]),
    ] {
        document["@context"] = context;
        assert!(add_proof(&document, &options, &contexts, &signer).is_err());
    }
}

#[test]
fn a_key_that_was_revoked_or_ran_out_does_not_count() {
    let signer = signer(1);
    let did = DidKey::from_ed25519(&signer.public_key()).unwrap();
    let key = DidKey::public_key(&did).unwrap();
    let method = DidKey::verification_method(&did).unwrap();
    let contexts = ContextSet::standard();
    let options = ProofOptions::assertion(&method);
    let signed = add_proof(&credential(&did.to_uri()), &options, &contexts, &signer).unwrap();
    let verify = |trust: &CredentialTrust| {
        DocumentVerifier::new(trust, &contexts)
            .verify_credential(&signed, at(10))
            .is_ok()
    };
    let with = |validity: Validity| {
        let mut trust = CredentialTrust::new();
        trust
            .authorize(&did.to_uri(), &method, &key, validity)
            .unwrap();
        trust
    };
    let mut trust = with(Validity::unbounded());
    assert!(verify(&trust));
    trust.revoke(&method, at(11)).unwrap();
    assert!(verify(&trust));
    let mut trust = with(Validity::unbounded());
    trust.revoke(&method, at(10)).unwrap();
    assert!(!verify(&trust));
    assert!(!verify(&with(Validity::unbounded().until(at(9).into()))));
}

#[test]
fn a_status_is_not_passed_over() {
    let signer = signer(1);
    let mut trust = CredentialTrust::new();
    let (issuer, method) = trusted(&mut trust, &signer);
    let contexts = ContextSet::standard();
    let mut document = credential(&issuer);
    document["credentialStatus"] =
        json!({ "id": "https://justice.example/status/1", "type": "BitstringStatusListEntry" });
    let options = ProofOptions::assertion(&method);
    let signed = add_proof(&document, &options, &contexts, &signer).unwrap();
    let verifier = DocumentVerifier::new(&trust, &contexts);
    assert_eq!(
        verifier.verify_credential(&signed, at(3)),
        Err(ProofError::StatusNotChecked)
    );
    let verified = verifier
        .accept_unchecked_status()
        .verify_credential(&signed, at(3))
        .unwrap();
    assert_eq!(verified.not_checked, ["credentialStatus"]);
}

#[test]
fn a_presentation_answers_one_request_of_one_verifier() {
    let (issuer_key, holder_key) = (signer(1), signer(2));
    let mut trust = CredentialTrust::new();
    let (issuer, issuer_method) = trusted(&mut trust, &issuer_key);
    let (holder, holder_method) = trusted(&mut trust, &holder_key);
    let contexts = ContextSet::standard();
    let options = ProofOptions::assertion(&issuer_method);
    let signed = add_proof(&credential(&issuer), &options, &contexts, &issuer_key).unwrap();
    let presentation = |credential: &Value| {
        json!({
            "@context": [CREDENTIALS_V2],
            "type": "VerifiablePresentation",
            "holder": holder,
            "verifiableCredential": [credential],
        })
    };
    let verifier = DocumentVerifier::new(&trust, &contexts);
    let request = PresentationRequest::with_challenge("c1", "court.example").unwrap();
    let show = |credential: &Value, options: ProofOptions, key: &RawEd25519Signer| {
        let shown = add_proof(&presentation(credential), &options, &contexts, key).unwrap();
        verifier.verify_presentation(&shown, &request, at(3))
    };
    let answer = || ProofOptions::authentication(&holder_method, "c1", "court.example");

    let verified = show(&signed, answer(), &holder_key).unwrap();
    assert_eq!(verified.holder.controller, holder);
    assert_eq!(verified.credentials[0].issuer, issuer);

    let refused = [
        (
            "challenge",
            ProofOptions::authentication(&holder_method, "c2", "court.example"),
            &holder_key,
        ),
        (
            "domain",
            ProofOptions::authentication(&holder_method, "c1", "other.example"),
            &holder_key,
        ),
        (
            "no challenge",
            ProofOptions::assertion(&holder_method),
            &holder_key,
        ),
        ("another key", answer(), &issuer_key),
        (
            "another holder",
            ProofOptions::authentication(&issuer_method, "c1", "court.example"),
            &issuer_key,
        ),
    ];
    for (what, options, key) in refused {
        assert!(show(&signed, options, key).is_err(), "{what}");
    }
    // The holder cannot change a credential either.
    let mut changed = signed.clone();
    changed["credentialSubject"]["title"] = json!("X");
    assert!(show(&changed, answer(), &holder_key).is_err());
    // An assertion is no answer, even with the right challenge added.
    let mut shown = add_proof(
        &presentation(&signed),
        &ProofOptions::assertion(&holder_method),
        &contexts,
        &holder_key,
    )
    .unwrap();
    shown["proof"]["challenge"] = json!("c1");
    shown["proof"]["domain"] = json!("court.example");
    assert!(
        verifier
            .verify_presentation(&shown, &request, at(3))
            .is_err()
    );
    // What the context of the presentation hides in a credential is found.
    let mut plain = credential(&issuer);
    plain["@context"] = json!([CREDENTIALS_V2]);
    plain["credentialSubject"] = json!({ "id": "urn:x" });
    let options = ProofOptions::assertion(&issuer_method);
    let signed = add_proof(&plain, &options, &contexts, &issuer_key).unwrap();
    assert!(show(&signed, answer(), &holder_key).is_ok());
    let mut hidden = presentation(&signed);
    hidden["verifiableCredential"][0]["proof"]["note"] = json!("X");
    assert!(add_proof(&hidden, &answer(), &contexts, &holder_key).is_err());
}

#[test]
fn the_typed_credential_is_signed_for_other_systems() {
    let signer = signer(1);
    let mut trust = CredentialTrust::new();
    let (issuer, method) = trusted(&mut trust, &signer);
    let contexts = ContextSet::standard();
    let mut subject = CredentialSubject::new("https://justice.example/statute/1");
    subject.add_claim("title", "Data Act");
    let mut credential = VerifiableCredential::new(issuer, subject);
    credential.issuance_date = at(1);
    let signed = credential
        .sign_data_integrity(&signer, &method, at(2), &contexts)
        .unwrap();
    assert_eq!(signed["@context"][1], DATA_INTEGRITY_V2);
    let verifier = DocumentVerifier::new(&trust, &contexts);
    verifier.verify_credential(&signed, at(3)).unwrap();
    let mut changed = signed;
    changed["credentialSubject"]["title"] = json!("Other Act");
    assert!(matches!(
        verifier.verify_credential(&changed, at(3)),
        Err(ProofError::Refused(_))
    ));
}

#[test]
fn contexts_that_hide_members_are_not_accepted() {
    let with = |text: &str| ContextSet::standard().with_context("https://x.example/v1", text);
    assert!(with(r#"{"@context": {"a": "https://x.example/a"}}"#).is_ok());
    for text in [
        r#"{"@context": {"a": null}}"#,
        r#"{"@context": {"a": {"@id": "https://x.example/a", "@context": null}}}"#,
        r#"{"@context": {"a": "@index"}}"#,
        r#"{"@context": {"@direction": "rtl"}}"#,
        r#"{"a": 1}"#,
        "[",
    ] {
        assert!(with(text).is_err(), "{text}");
    }
    assert!(
        ContextSet::standard()
            .with_context(CREDENTIALS_V2, r#"{"@context": {}}"#)
            .is_err()
    );
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    /// Whatever is changed in a signed text: it is refused, or it says the
    /// same.
    #[test]
    fn no_change_goes_unnoticed(at_ in any::<prop::sample::Index>(), new in "[ -~]") {
        let vector = &vectors()["b1"];
        let key = did_key(vector["publicKeyMultibase"].as_str().unwrap());
        let mut text = vector["signed"].to_string();
        let at = at_.index(text.len());
        prop_assume!(text.is_char_boundary(at) && text.is_char_boundary(at + 1));
        text.replace_range(at..=at, &new);
        if let Ok(changed) = serde_json::from_str::<Value>(&text)
            && verify_proof(&changed, &key, &contexts()).is_ok()
        {
            prop_assert_eq!(&changed, &vector["signed"]);
        }
    }
}

const VC: &str = "https://www.w3.org/2018/credentials#";
const DATE_TIME: &str = "http://www.w3.org/2001/XMLSchema#dateTime";

/// Writes a member of a JSON object in another way.
fn rewrite(object: &mut Value, name: &str, other: &str, value: impl Fn(Value) -> Value) {
    let members = object.as_object_mut().unwrap();
    let old = members.remove(name).unwrap();
    members.insert(other.to_string(), value(old));
}

#[test]
fn what_is_checked_cannot_be_written_in_another_way() {
    let signer = signer(1);
    let mut trust = CredentialTrust::new();
    let (issuer, method) = trusted(&mut trust, &signer);
    let contexts = ContextSet::standard();
    let verifier = DocumentVerifier::new(&trust, &contexts);
    let date = |value: Value| json!({ "@type": DATE_TIME, "@value": value });
    let key = DidKey::public_key(&Did::parse(&issuer).unwrap()).unwrap();

    // The end of the validity, in both versions of the data model.
    let mut first = credential(&issuer);
    first["@context"] = json!([CREDENTIALS_V1, DATA_INTEGRITY_V2, LEGALIS_CREDENTIALS_V1]);
    rewrite(&mut first, "validFrom", "issuanceDate", |v| v);
    rewrite(&mut first, "validUntil", "expirationDate", |v| v);
    let options = ProofOptions::assertion(&method).created(at(2));
    for (document, name) in [
        (credential(&issuer), "validUntil"),
        (first, "expirationDate"),
    ] {
        let signed = add_proof(&document, &options, &contexts, &signer).unwrap();
        verifier.verify_credential(&signed, at(3)).unwrap();
        let mut hidden = signed.clone();
        rewrite(&mut hidden, name, &format!("{VC}{name}"), date);
        // The signature does not notice.
        verify_proof(&hidden, &key, &contexts).unwrap();
        assert!(
            verifier.verify_credential(&hidden, at(25)).is_err(),
            "{name}"
        );
        assert!(
            verifier.verify_credential(&hidden, at(3)).is_err(),
            "{name}"
        );
    }

    // The status.
    let mut document = credential(&issuer);
    document["credentialStatus"] =
        json!({ "id": "https://justice.example/status/1", "type": "BitstringStatusListEntry" });
    let signed = add_proof(&document, &options, &contexts, &signer).unwrap();
    let mut hidden = signed.clone();
    let status = format!("{VC}credentialStatus");
    rewrite(&mut hidden, "credentialStatus", &status, |v| v);
    verify_proof(&hidden, &key, &contexts).unwrap();
    assert!(verifier.verify_credential(&hidden, at(3)).is_err());
    assert!(
        verifier
            .accept_unchecked_status()
            .verify_credential(&hidden, at(3))
            .is_err()
    );
    // Moved to another place that speaks of the credential.
    let mut document = credential(&issuer);
    document["credentialSubject"]["partOf"] = json!({ "id": "urn:credential:1" });
    let signed = add_proof(&document, &options, &contexts, &signer).unwrap();
    let mut hidden = signed.clone();
    let end = hidden
        .as_object_mut()
        .unwrap()
        .remove("validUntil")
        .unwrap();
    hidden["credentialSubject"]["partOf"][format!("{VC}validUntil")] = date(end);
    verify_proof(&hidden, &key, &contexts).unwrap();
    assert!(verifier.verify_credential(&hidden, at(25)).is_err());

    // The end of the proof.
    let options = options.expires(at(5));
    let signed = add_proof(&credential(&issuer), &options, &contexts, &signer).unwrap();
    assert!(verifier.verify_credential(&signed, at(3)).is_ok());
    assert!(verifier.verify_credential(&signed, at(6)).is_err());
    let mut hidden = signed;
    let expires = "https://w3id.org/security#expiration";
    rewrite(&mut hidden["proof"], "expires", expires, date);
    assert!(verifier.verify_credential(&hidden, at(6)).is_err());

    // The subject keeps its name.
    let signed = add_proof(
        &credential(&issuer),
        &ProofOptions::assertion(&method),
        &contexts,
        &signer,
    )
    .unwrap();
    let mut other = signed;
    rewrite(&mut other["credentialSubject"], "id", "@id", |v| v);
    let verified = verifier.verify_credential(&other, at(3)).unwrap();
    assert_eq!(verified.subjects, ["https://justice.example/statute/1"]);
}

#[test]
fn lists_are_sets_and_numbers_are_exact() {
    let signer = signer(1);
    let mut trust = CredentialTrust::new();
    let (issuer, method) = trusted(&mut trust, &signer);
    let contexts = ContextSet::standard();
    let options = ProofOptions::assertion(&method);
    let sign = |claim: Value| {
        let mut document = credential(&issuer);
        document["credentialSubject"]["claim"] = claim;
        add_proof(&document, &options, &contexts, &signer)
    };
    let verifier = DocumentVerifier::new(&trust, &contexts);
    let with = |signed: &Value, claim: Value| {
        let mut changed = signed.clone();
        changed["credentialSubject"]["claim"] = claim;
        verifier.verify_credential(&changed, at(3)).is_ok()
    };
    // As the module says: order and repetition of a list are not signed.
    let signed = sign(json!(["a", "b"])).unwrap();
    assert!(with(&signed, json!(["b", "a", "a"])));
    assert!(!with(&signed, json!(["a"])));
    let signed = sign(json!({ "@list": ["a", "b"] })).unwrap();
    assert!(!with(&signed, json!({ "@list": ["b", "a"] })));
    // The suite writes 16 digits of a number.
    let signed = sign(json!(0.3)).unwrap();
    assert!(!with(&signed, json!(0.30000000000000004)));
    for number in [
        json!(0.30000000000000004),
        json!(9_007_199_254_740_993_i64),
        json!(u64::MAX),
    ] {
        assert!(sign(number.clone()).is_err(), "{number}");
    }
    assert!(sign(json!([1, -5, 2.5, 1e30, 9_007_199_254_740_991_i64])).is_ok());
}
