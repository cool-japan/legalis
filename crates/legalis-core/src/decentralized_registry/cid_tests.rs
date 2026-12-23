//! Expected values were computed independently with python3 (hashlib,
//! base64, json): see the comments at each constant.

use super::*;
use crate::{ComparisonOp, Condition, Effect, EffectType};
use proptest::prelude::*;

fn golden_statute() -> Statute {
    Statute::new(
        "cid-golden",
        "Golden",
        Effect::new(EffectType::Grant, "benefit"),
    )
}

/// The canonical block of [`golden_statute`]. Checked with python3:
/// `json.dumps(json.loads(b), sort_keys=True, separators=(',', ':'),
/// ensure_ascii=False) == b` (RFC 8785 equals this for float-free ASCII).
const GOLDEN_BLOCK: &str = r#"{"@context":{"@vocab":"http://schema.org/","condition":"legalis:Condition","effect":"legalis:Effect","exception":"legalis:Exception","legalis":"http://legalis.org/vocab#","statute":"legalis:Statute"},"@type":"statute","legalis:effect":{"@type":"effect","legalis:description":"benefit","legalis:effectType":"Grant","legalis:parameters":{}},"legalis:formatVersion":2,"legalis:id":"cid-golden","legalis:temporalValidity":{},"legalis:title":"Golden","legalis:version":1}"#;

/// python3: `'b' + b32encode(bytes([1, 0x55, 0x12, 0x20]) +
/// sha256(GOLDEN_BLOCK).digest()).lower().rstrip('=')`.
const GOLDEN_CID: &str = "bafkreigikatggd6irjl4duewz2vg6duxvhas4gkbjunrplcwcqpyvufza4";

/// The same construction over the bytes `b"hello"`.
const HELLO_CID: &str = "bafkreibm6jg3ux5qumhcn2b3flc3tyu6dmlb4xa7u5bf44yegnrjhc4yeq";

#[test]
fn golden_block_and_cid() {
    let statute = golden_statute();
    let block = ContentId::canonical_block(&statute).unwrap();
    assert_eq!(String::from_utf8(block).unwrap(), GOLDEN_BLOCK);
    let cid = ContentId::try_from_statute(&statute).unwrap();
    assert_eq!(cid.as_str(), GOLDEN_CID);
    assert_eq!(ContentId::from_block(b"hello").unwrap().as_str(), HELLO_CID);
}

#[test]
fn cid_covers_every_field() {
    // 0.1.6 hashed only id, title, effect description and preconditions.
    let base = golden_statute();
    let variants = vec![
        base.clone().with_version(2),
        base.clone().with_jurisdiction("JP"),
        Statute::new(
            "cid-golden",
            "Golden",
            Effect::new(EffectType::Obligation, "benefit"),
        ),
        base.clone()
            .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18)),
    ];
    let golden = ContentId::try_from_statute(&base).unwrap();
    for v in variants {
        assert_ne!(ContentId::try_from_statute(&v).unwrap(), golden);
    }
}

#[test]
fn parse_rejects_malformed_and_foreign_cids() {
    let rejected = [
        "",
        "bafkabc123",
        "bafk5d082fbe3ae4467db492025e8b061b4b6278db91",
        // python3: same digest under codec json (varint 0x80 0x04).
        "bagaaieraftze3os7wcrq4jxihmvmlopctynrmhs4d6tuexttaqzwfe4ltasa",
        // python3: codec raw written as the non-minimal varint 0xd5 0x00.
        "bahkqaeraftze3os7wcrq4jxihmvmlopctynrmhs4d6tuexttaqzwfe4ltasa",
        // python3: digest truncated to 31 bytes (length byte 0x1f).
        "bafkrehzm6jg3ux5qumhcn2b3flc3tyu6dmlb4xa7u5bf44yegnrjhc4y",
        // a CIDv0 (dag-pb).
        "QmYwAPJzv5CZsnA625s3Xf2nemtYgPpHdWEz79ojWnPbdG",
        // the golden CID with its last character changed.
        "bafkreigikatggd6irjl4duewz2vg6duxvhas4gkbjunrplcwcqpyvufza5",
    ];
    for text in rejected {
        assert!(ContentId::parse(text).is_err(), "{text} was accepted");
    }
}

#[test]
fn parse_normalises_the_multibase() {
    // python3: upper-case base32 ('B') of the same CID bytes.
    let upper = "BAFKREIBM6JG3UX5QUMHCN2B3FLC3TYU6DMLB4XA7U5BF44YEGNRJHC4YEQ";
    assert_eq!(ContentId::parse(upper).unwrap().as_str(), HELLO_CID);
}

#[test]
fn legacy_identifiers_read_separately() {
    let statute = golden_statute();
    // python3: 'bafk' + sha256(b'cid-goldenGoldenbenefit').hexdigest()[:40]
    let legacy = "bafk5d082fbe3ae4467db492025e8b061b4b6278db91";
    assert_eq!(ContentId::legacy_v016_string(&statute), legacy);
    let id = ContentId::parse_legacy_v016(legacy).unwrap();
    assert!(id.is_legacy_v016());
    assert!(id.matches_legacy_v016(&statute));
    let mut retitled = statute.clone();
    retitled.title.push('x');
    assert!(!id.matches_legacy_v016(&retitled));
    assert!(id.to_cid().is_none());
    assert!(matches!(
        id.verify_statute(&statute),
        Err(RegistryError::InvalidCid(_))
    ));
    assert!(ContentId::parse_legacy_v016("bafkabc123").is_err());
    let cid = ContentId::try_from_statute(&statute).unwrap();
    assert!(!cid.is_legacy_v016());
    assert_ne!(cid, id);
}

#[test]
#[allow(deprecated)]
fn deprecated_from_statute_returns_the_cid_or_an_unparseable_empty_id() {
    let statute = golden_statute();
    assert_eq!(ContentId::from_statute(&statute).as_str(), GOLDEN_CID);
    let nan = golden_statute().with_precondition(Condition::Calculation {
        formula: "x".to_string(),
        operator: ComparisonOp::Equal,
        value: f64::NAN,
    });
    assert!(matches!(
        ContentId::try_from_statute(&nan),
        Err(e) if e.is_encoding()
    ));
    let empty = ContentId::from_statute(&nan);
    assert_eq!(empty.as_str(), "");
    assert!(ContentId::parse(empty.as_str()).is_err());
}

#[test]
fn decode_block_verifies_hash_and_canonical_form() {
    let statute = golden_statute();
    let cid = ContentId::try_from_statute(&statute).unwrap();
    let block = ContentId::canonical_block(&statute).unwrap();
    let decoded = cid.decode_block(&block).unwrap();
    assert_eq!(
        crate::digest::statute_digest(&decoded).unwrap(),
        crate::digest::statute_digest(&statute).unwrap()
    );

    let mut flipped = block.clone();
    flipped[10] ^= 1;
    assert!(matches!(
        cid.decode_block(&flipped),
        Err(e) if e.is_cid_mismatch()
    ));

    // Same statute, non-canonical spelling (pretty-printed): its own CID
    // matches its bytes, but it is not the canonical block.
    let pretty = crate::formats::JsonLdConverter::to_json_ld(&statute).unwrap();
    let pretty_cid = ContentId::from_block(pretty.as_bytes()).unwrap();
    assert!(matches!(
        pretty_cid.decode_block(pretty.as_bytes()),
        Err(e) if e.is_encoding()
    ));
}

#[cfg(feature = "serde")]
#[test]
fn serde_reads_cids_and_legacy_ids_only() {
    let cid: ContentId = serde_json::from_str(&format!("\"{GOLDEN_CID}\"")).unwrap();
    assert_eq!(cid.as_str(), GOLDEN_CID);
    assert_eq!(
        serde_json::to_string(&cid).unwrap(),
        format!("\"{GOLDEN_CID}\"")
    );
    let legacy: ContentId =
        serde_json::from_str("\"bafk5d082fbe3ae4467db492025e8b061b4b6278db91\"").unwrap();
    assert!(legacy.is_legacy_v016());
    assert!(serde_json::from_str::<ContentId>("\"bafkabc123\"").is_err());
}

proptest! {
    #[test]
    fn parse_never_panics_on_mutated_cids(
        index in 0usize..59,
        replacement in proptest::char::any(),
        cut in 0usize..60,
    ) {
        let mut chars: Vec<char> = GOLDEN_CID.chars().collect();
        if index < chars.len() {
            chars[index] = replacement;
        }
        let mutated: String = chars.iter().collect();
        let _ = ContentId::parse(&mutated);
        let truncated: String = GOLDEN_CID.chars().take(cut).collect();
        let parsed = ContentId::parse(&truncated);
        prop_assert!(cut >= 59 || parsed.is_err());
    }

    #[test]
    fn decode_block_never_panics_on_mutated_blocks(
        index in 0usize..GOLDEN_BLOCK.len(),
        byte in any::<u8>(),
    ) {
        let mut block = GOLDEN_BLOCK.as_bytes().to_vec();
        block[index] = byte;
        let cid = ContentId::from_block(&block).unwrap();
        // Either it is still a canonical statute block or it is rejected.
        if let Ok(statute) = cid.decode_block(&block) {
            prop_assert_eq!(ContentId::canonical_block(&statute).unwrap(), block);
        }
    }
}
