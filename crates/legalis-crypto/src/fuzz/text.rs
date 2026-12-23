//! Text encodings, multiformats, canonical JSON, JWK / JWKS, EIP-712 and
//! `did:key`.

use proptest::prelude::*;

use super::{bytes, config, mutate, mutations, text_of};
use crate::encoding::{
    Base32Style, Bech32Variant, base32_decode, base32_encode, base58btc_decode, base58btc_encode,
    base58check_decode, base58check_encode, base64_decode, base64_decode_unpadded, base64_encode,
    base64_encode_unpadded, base64url_decode, base64url_encode, bech32_decode, bech32_encode,
    hex_decode, hex_encode, pem_decode, pem_decode_labelled, pem_encode, segwit_address_decode,
};
use crate::multiformats::{
    Cid, DidKey, Multibase, Multicodec, Multihash, decode_varint, multibase_decode, varint,
};

const STYLES: [Base32Style; 4] = [
    Base32Style::LowerUnpadded,
    Base32Style::UpperUnpadded,
    Base32Style::LowerPadded,
    Base32Style::UpperPadded,
];

proptest! {
    #![proptest_config(config())]

    #[test]
    fn hex_and_base64_round_trip_and_never_panic(data in bytes(), muts in mutations()) {
        prop_assert_eq!(hex_decode(&hex_encode(&data)).ok(), Some(data.clone()));
        prop_assert_eq!(base64_decode(&base64_encode(&data)).ok(), Some(data.clone()));
        prop_assert_eq!(base64url_decode(&base64url_encode(&data)).ok(), Some(data.clone()));
        prop_assert_eq!(
            base64_decode_unpadded(&base64_encode_unpadded(&data)).ok(),
            Some(data.clone())
        );
        for encoded in [hex_encode(&data), base64_encode(&data), base64url_encode(&data)] {
            let text = text_of(&mutate(encoded.as_bytes(), &muts));
            let _ = hex_decode(&text);
            let _ = base64_decode(&text);
            let _ = base64url_decode(&text);
            let _ = base64_decode_unpadded(&text);
        }
    }

    #[test]
    fn base32_round_trips_and_never_panics(data in bytes(), muts in mutations()) {
        for style in STYLES {
            let encoded = base32_encode(&data, style);
            prop_assert_eq!(base32_decode(&encoded, style).ok(), Some(data.clone()));
            let text = text_of(&mutate(encoded.as_bytes(), &muts));
            for other in STYLES {
                let _ = base32_decode(&text, other);
            }
        }
    }

    #[test]
    fn base58_round_trips_and_never_panics(
        data in proptest::collection::vec(any::<u8>(), 0..256),
        muts in mutations(),
    ) {
        let encoded = base58btc_encode(&data);
        prop_assert_eq!(base58btc_decode(&encoded).ok(), Some(data.clone()));
        let checked = base58check_encode(&data);
        prop_assert_eq!(base58check_decode(&checked).ok(), Some(data.clone()));
        for e in [encoded, checked] {
            let text = text_of(&mutate(e.as_bytes(), &muts));
            let _ = base58btc_decode(&text);
            let _ = base58check_decode(&text);
        }
    }

    #[test]
    fn bech32_round_trips_and_never_panics(
        hrp in "[a-z]{1,10}",
        data in proptest::collection::vec(0u8..32, 0..40),
        muts in mutations(),
    ) {
        for variant in [Bech32Variant::Bech32, Bech32Variant::Bech32m] {
            let encoded = bech32_encode(&hrp, &data, variant);
            prop_assume!(encoded.is_ok());
            let encoded = encoded.unwrap_or_default();
            let decoded = bech32_decode(&encoded);
            prop_assert!(decoded.is_ok());
            if let Ok(d) = decoded {
                prop_assert_eq!(d.hrp(), hrp.as_str());
                prop_assert_eq!(d.data(), data.as_slice());
                prop_assert_eq!(d.variant(), variant);
            }
            let text = text_of(&mutate(encoded.as_bytes(), &muts));
            let _ = bech32_decode(&text);
            let _ = bech32_decode(&text.to_uppercase());
            let _ = segwit_address_decode(&hrp, &text);
        }
    }

    #[test]
    fn pem_round_trips_and_never_panics(data in bytes(), muts in mutations()) {
        let encoded = pem_encode("TEST BLOCK", &data);
        prop_assume!(encoded.is_ok());
        let encoded = encoded.unwrap_or_default();
        prop_assert_eq!(pem_decode(&encoded, "TEST BLOCK").ok(), Some(data.clone()));
        let text = text_of(&mutate(encoded.as_bytes(), &muts));
        let _ = pem_decode(&text, "TEST BLOCK");
        let _ = pem_decode_labelled(&text);
    }

    #[test]
    fn arbitrary_text_never_panics_any_text_decoder(raw in bytes()) {
        let text = text_of(&raw);
        let _ = hex_decode(&text);
        let _ = base64_decode(&text);
        let _ = base64url_decode(&text);
        let _ = base64_decode_unpadded(&text);
        for style in STYLES {
            let _ = base32_decode(&text, style);
        }
        let _ = base58btc_decode(&text);
        let _ = base58check_decode(&text);
        let _ = bech32_decode(&text);
        let _ = pem_decode_labelled(&text);
        let _ = multibase_decode(&text);
        let _ = Cid::parse(&text);
        let _ = Cid::parse_allowing_identity(&text);
        let _ = DidKey::parse(&text);
        let _ = DidKey::from_multikey(&text);
        let _ = Multicodec::from_name(&text);
        let _ = crate::canonical::canonicalize_str(&text);
        let _ = crate::canonical::parse_strict(&text);
        let _ = crate::jwt::Jwk::from_json(&text);
        let _ = crate::jwt::JwkSet::from_json(&text);
        let _ = crate::classical::ClassicalPublicKey::from_jwk(&text);
        let _ = crate::classical::ClassicalPrivateKey::from_jwk(&text);
        let _ = crate::secp256k1::TypedData::from_json(&text);
        let _ = crate::hash::Digest::<32>::from_hex(&text);
        let _ = crate::hash::HashAlgorithm::from_multihash_name(&text);
        let _ = text.parse::<crate::sign::PublicKey>();
        let _ = text.parse::<crate::sign::Signature>();
    }

    #[test]
    fn varint_round_trips_and_never_panics(value in any::<u64>(), raw in bytes(), muts in mutations()) {
        if let Ok(encoded) = varint(value) {
            prop_assert_eq!(decode_varint(&encoded).ok(), Some((value, encoded.len())));
            let _ = decode_varint(&mutate(&encoded, &muts));
        }
        let _ = decode_varint(&raw);
    }

    #[test]
    fn multihash_cid_multibase_round_trip_and_never_panic(
        block in bytes(),
        base_index in 0usize..32,
        muts in mutations(),
    ) {
        let mh = Multihash::compute(crate::hash::HashAlgorithm::Sha256, &block);
        prop_assert!(mh.is_ok());
        let Ok(mh) = mh else { return Ok(()) };
        let encoded = mh.to_bytes();
        prop_assert_eq!(Multihash::from_bytes(&encoded).ok().map(|m| m.to_bytes()), Some(encoded.clone()));
        let _ = Multihash::from_bytes(&mutate(&encoded, &muts));
        let _ = Multihash::from_bytes_allowing_identity(&mutate(&encoded, &muts));
        let cid = Cid::v1(Multicodec::Raw, mh);
        let cid_bytes = cid.to_bytes();
        prop_assert_eq!(Cid::from_bytes(&cid_bytes).ok().map(|c| c.to_bytes()), Some(cid_bytes.clone()));
        let _ = Cid::from_bytes(&mutate(&cid_bytes, &muts));
        let base = Multibase::ALL[base_index % Multibase::ALL.len()];
        let text = base.encode(&cid_bytes);
        prop_assert_eq!(multibase_decode(&text).ok(), Some((base, cid_bytes.clone())));
        if let Ok(s) = cid.to_string_of_base(base) {
            prop_assert_eq!(Cid::parse(&s).ok().map(|c| c.to_bytes()), Some(cid_bytes.clone()));
            let mutated = text_of(&mutate(s.as_bytes(), &muts));
            let _ = Cid::parse(&mutated);
            let _ = multibase_decode(&mutated);
        }
    }

    #[test]
    fn did_key_round_trips_and_never_panics(seed in any::<[u8; 32]>(), muts in mutations()) {
        let signer = crate::external::RawEd25519Signer::from_seed(&seed);
        let did = DidKey::new(crate::multiformats::DidKeyType::Ed25519, &signer.public_key());
        prop_assume!(did.is_ok());
        let Ok(did) = did else { return Ok(()) };
        let text = did.to_string();
        prop_assert_eq!(DidKey::parse(&text).ok().map(|d| d.to_string()), Some(text.clone()));
        let mutated = text_of(&mutate(text.as_bytes(), &muts));
        let _ = DidKey::parse(&mutated);
        let _ = DidKey::from_multikey(&text_of(&mutate(did.multikey().as_bytes(), &muts)));
    }

    #[test]
    fn canonical_json_and_jwk_mutations_never_panic(muts in mutations()) {
        let samples: [&str; 4] = [
            r#"{"b":[1,2.5e10,-0.0,"\u00e9\ud83d\ude00"],"a":{"x":null,"y":true}}"#,
            r#"{"kty":"OKP","crv":"Ed25519","x":"11qYAYKxCrfVS_7TyWQHOg7hcvPapiMlrwIaaPcHURo"}"#,
            r#"{"keys":[{"kty":"EC","crv":"P-256","x":"f83OJ3D2xF1Bg8vub9tLe1gHMzV76e8Tus9uPHvRVEU","y":"x_FEzRu9m36HLN_tue659LNpXW6pCyStikYjKIWI5a0"}]}"#,
            r#"{"kty":"RSA","n":"0vx7agoebGcQSuuPiLJXZptN9nndrQmbXEps2aiAFbWhM78LhWx4cbbfAAtVT86zwu1RK7aPFFxuhDR1L6tSoc_BJECPebWKRXjBZCiFV4n3oknjhMstn64tZ_2W-5JsGY4Hc5n9yBXArwl93lqt7_RN5w6Cf0h4QyQ5v-65YGjQR0_FDW2QvzqY368QQMicAtaSqzs8KJZgnYb9c7d0zgdAZHzu6qMQvRL5hajrn1n91CbOpbISD08qNLyrdkt-bFTWhAI4vMQFh6WeZu0fM4lFd2NcRwr3XPksINHaQ-G_xBniIqbw0Ls1jF44-csFCur-kEgU8awapJzKnqDKgw","e":"AQAB"}"#,
        ];
        for s in samples {
            let text = text_of(&mutate(s.as_bytes(), &muts));
            let _ = crate::canonical::canonicalize_str(&text);
            let _ = crate::jwt::Jwk::from_json(&text);
            let _ = crate::jwt::JwkSet::from_json(&text);
            let _ = crate::classical::ClassicalPublicKey::from_jwk(&text);
        }
    }

    #[test]
    fn eip712_mutations_never_panic(muts in mutations()) {
        let sample = r#"{"types":{"EIP712Domain":[{"name":"name","type":"string"},{"name":"chainId","type":"uint256"}],"Mail":[{"name":"to","type":"address"},{"name":"contents","type":"string"},{"name":"list","type":"uint8[2][]"},{"name":"b","type":"bytes32"}]},"primaryType":"Mail","domain":{"name":"Ether Mail","chainId":1},"message":{"to":"0xCD2a3d9F938E13CD947Ec05AbC7FE734Df8DD826","contents":"Hello","list":[[1,2]],"b":"0x0000000000000000000000000000000000000000000000000000000000000001"}}"#;
        let text = text_of(&mutate(sample.as_bytes(), &muts));
        if let Ok(data) = crate::secp256k1::TypedData::from_json(&text) {
            let _ = data.signing_digest();
            let _ = data.encode_type(data.primary_type());
        }
    }
}

/// Nesting beyond the limit is refused with a typed error, not recursion
/// until the stack overflows.
#[test]
fn deeply_nested_json_is_refused_without_overflow() {
    for depth in [crate::canonical::MAX_DEPTH + 1, 10_000, 100_000] {
        let text = format!("{}{}", "[".repeat(depth), "]".repeat(depth));
        assert!(
            crate::canonical::canonicalize_str(&text).is_err(),
            "array depth {depth}"
        );
        assert!(
            crate::canonical::parse_strict(&text).is_err(),
            "array depth {depth}"
        );
        assert!(crate::jwt::Jwk::from_json(&text).is_err());
        assert!(crate::secp256k1::TypedData::from_json(&text).is_err());
        let obj = format!("{}1{}", "{\"a\":".repeat(depth), "}".repeat(depth));
        assert!(
            crate::canonical::canonicalize_str(&obj).is_err(),
            "object depth {depth}"
        );
        assert!(
            crate::canonical::parse_strict(&obj).is_err(),
            "object depth {depth}"
        );
    }
    let ok = format!(
        "{}{}",
        "[".repeat(crate::canonical::MAX_DEPTH),
        "]".repeat(crate::canonical::MAX_DEPTH)
    );
    assert!(crate::canonical::canonicalize_str(&ok).is_ok());
}
