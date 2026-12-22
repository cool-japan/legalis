//! Known answers from the texts of EIP-155 and EIP-712, plus the strictness
//! rules of the typed-data encoder.

use num_bigint::BigUint;

use super::*;
use crate::encoding::{hex_decode, hex_decode_array, hex_encode};
use crate::hash::keccak256;

fn decimal_to_32(text: &str) -> [u8; 32] {
    let n = BigUint::parse_bytes(text.as_bytes(), 10).unwrap();
    let bytes = n.to_bytes_be();
    let mut out = [0u8; 32];
    out[32 - bytes.len()..].copy_from_slice(&bytes);
    out
}

// ------------------------------------------------------------------ EIP-155

/// EIP-155, "Example": the signing data, signing hash, key and (v, r, s)
/// exactly as printed in the EIP.
#[test]
fn eip155_example_from_the_eip() {
    let signing_data = hex_decode(
        "ec098504a817c800825208943535353535353535353535353535353535353535880de0b6b3a764000080018080",
    )
    .unwrap();
    let signing_hash = keccak256(&signing_data).into_bytes();
    assert_eq!(
        hex_encode(&signing_hash),
        "daf5a779ae972f972197303d7b574746c7ef83eadac0f2791ad23db92e4c8e53"
    );
    let key = Secp256k1SigningKey::from_bytes(&[0x46; 32]).unwrap();
    let sig = key.sign_prehash(&signing_hash).unwrap();
    let r = decimal_to_32(
        "18515461264373351373200002665853028612451056578545711640558177340181847433846",
    );
    let s = decimal_to_32(
        "46948507304638947509940763649030358759909902576025900602547168820602576006531",
    );
    // RFC 6979 reproduces the published r and s exactly.
    assert_eq!(sig.r(), r);
    assert_eq!(sig.s(), s);
    assert_eq!(sig.eip155_v(1).unwrap(), 37);
    // The signed transaction printed in the EIP carries v = 0x25, r and s.
    let signed = hex_decode(
        "f86c098504a817c800825208943535353535353535353535353535353535353535880de0b6b3a76400008025a028ef61340bd939bc2195fe537567866003e1a15d3c71ff63e1590620aa636276a067cbe9d8997f761aecb703304b3800ccf555c9f3dc64214b297fb1966a3b6d83",
    )
    .unwrap();
    let tail = &signed[signed.len() - 67..];
    assert_eq!(tail[0], 0x25);
    assert_eq!(&tail[2..34], &r);
    assert_eq!(&tail[35..67], &s);

    let parsed = RecoverableSignature::from_eip155(&r, &s, 37, 1).unwrap();
    assert_eq!(parsed, sig);
    assert_eq!(
        parsed.recover_prehash(&signing_hash).unwrap(),
        key.public_key()
    );
}

#[test]
fn eip155_v_arithmetic_and_rejections() {
    let key = Secp256k1SigningKey::from_bytes(&[0x11; 32]).unwrap();
    let sig = key.sign_prehash(&[0x22; 32]).unwrap();
    let base = u64::from(sig.recovery_id());
    assert_eq!(sig.eip155_v(1).unwrap(), 37 + base);
    assert_eq!(sig.eip155_v(137).unwrap(), 35 + 274 + base);
    // Large chain ids work up to the overflow point and fail beyond it.
    let big = (u64::MAX - 36) / 2;
    assert_eq!(sig.eip155_v(big).unwrap(), 35 + 2 * big + base);
    assert!(sig.eip155_v(u64::MAX / 2).unwrap_err().is_limit_exceeded());
    assert!(sig.eip155_v(0).unwrap_err().is_malformed());
    assert_eq!(RecoverableSignature::eip155_chain_id(37), Some(1));
    assert_eq!(RecoverableSignature::eip155_chain_id(38), Some(1));
    assert_eq!(RecoverableSignature::eip155_chain_id(27), None);
    assert_eq!(RecoverableSignature::eip155_chain_id(36), None);

    let (r, s) = (sig.r(), sig.s());
    let v = sig.eip155_v(5).unwrap();
    assert_eq!(
        RecoverableSignature::from_eip155(&r, &s, v, 5).unwrap(),
        sig
    );
    // A v for another chain, a legacy v and garbage are all refused.
    assert!(
        RecoverableSignature::from_eip155(&r, &s, v, 1)
            .unwrap_err()
            .is_malformed()
    );
    assert!(
        RecoverableSignature::from_eip155(&r, &s, 27, 1)
            .unwrap_err()
            .is_malformed()
    );
    assert!(
        RecoverableSignature::from_eip155(&r, &s, 0, 1)
            .unwrap_err()
            .is_malformed()
    );
    assert!(
        RecoverableSignature::from_eip155(&r, &s, u64::MAX, 1)
            .unwrap_err()
            .is_malformed()
    );
    // High S stays refused.
    let mut high_s = [0u8; 32];
    high_s.copy_from_slice(
        &hex_decode_array::<32>("fffffffffffffffffffffffffffffffebaaedce6af48a03bbfd25e8cd0364140")
            .unwrap(),
    );
    assert!(
        RecoverableSignature::from_eip155(&r, &high_s, 37, 1)
            .unwrap_err()
            .is_malformed()
    );
}

// ------------------------------------------------------------------ EIP-712

/// The `eth_signTypedData` request of EIP-712 ("Example"), verbatim.
const MAIL: &str = r#"{"types":{"EIP712Domain":[{"name":"name","type":"string"},{"name":"version","type":"string"},{"name":"chainId","type":"uint256"},{"name":"verifyingContract","type":"address"}],"Person":[{"name":"name","type":"string"},{"name":"wallet","type":"address"}],"Mail":[{"name":"from","type":"Person"},{"name":"to","type":"Person"},{"name":"contents","type":"string"}]},"primaryType":"Mail","domain":{"name":"Ether Mail","version":"1","chainId":1,"verifyingContract":"0xCcCCccccCCCCcCCCCCCcCcCccCcCCCcCcccccccC"},"message":{"from":{"name":"Cow","wallet":"0xCD2a3d9F938E13CD947Ec05AbC7FE734Df8DD826"},"to":{"name":"Bob","wallet":"0xbBbBBBBbbBBBbbbBbbBbbbbBBbBbbbbBbBbbBBbB"},"contents":"Hello, Bob!"}}"#;

/// Every value asserted by the EIP's `assets/eip-712/Example.js`, and the
/// signature returned by the `eth_signTypedData` example.
#[test]
fn eip712_mail_example() {
    let data = TypedData::from_json(MAIL).unwrap();
    assert_eq!(
        data.encode_type("Mail").unwrap(),
        "Mail(Person from,Person to,string contents)Person(string name,address wallet)"
    );
    assert_eq!(
        hex_encode(&data.type_hash("Mail").unwrap()),
        "a0cedeb2dc280ba39b857546d74f5549c3a1d7bdc2dd96bf881f76108e23dac2"
    );
    assert_eq!(
        hex_encode(&data.encode_message_data().unwrap()),
        "a0cedeb2dc280ba39b857546d74f5549c3a1d7bdc2dd96bf881f76108e23dac2fc71e5fa27ff56c350aa531bc129ebdf613b772b6604664f5d8dbe21b85eb0c8cd54f074a4af31b4411ff6a60c9719dbd559c221c8ac3492d9d872b041d703d1b5aadf3154a261abdd9086fc627b61efca26ae5702701d05cd2305f7c52a2fc8"
    );
    assert_eq!(
        hex_encode(&data.message_hash().unwrap()),
        "c52c0ee5d84264471806290a3f2c4cecfc5490626bf912d01f240d7a274b371e"
    );
    assert_eq!(
        hex_encode(&data.domain_separator().unwrap()),
        "f2cee375fa42b42143804025fc449deafd50cc031ca257e0b194a650a912090f"
    );
    let digest = data.signing_digest().unwrap();
    assert_eq!(
        hex_encode(&digest),
        "be609aee343fb3c4b28e1df9e632fca64fcfaede20f02e86244efddf30957bd2"
    );

    let key = Secp256k1SigningKey::from_bytes(&keccak256(b"cow").into_bytes()).unwrap();
    assert_eq!(
        key.ethereum_address().to_string(),
        "0xCD2a3d9F938E13CD947Ec05AbC7FE734Df8DD826"
    );
    let sig = key.sign_typed_data(&data).unwrap();
    assert_eq!(
        hex_encode(&sig.to_ethereum_bytes()),
        "4355c47d63924e8a72e509b65029052eb6c299d53a04e167c5775fd466751c9d07299936d304c153f6443dfa05f40ff007d72911b6f72307f996231605b915621c"
    );
    assert_eq!(
        sig.recover_typed_data_signer(&data).unwrap(),
        key.ethereum_address()
    );
}

#[test]
fn eip712_arrays_integers_bytes_and_nested_types() {
    let json = r#"{
      "types": {
        "EIP712Domain": [{"name":"name","type":"string"},{"name":"salt","type":"bytes32"}],
        "Vote": [
          {"name":"voters","type":"address[]"},
          {"name":"weights","type":"int16[2]"},
          {"name":"tag","type":"bytes4"},
          {"name":"blob","type":"bytes"},
          {"name":"ok","type":"bool"},
          {"name":"amount","type":"uint256"},
          {"name":"grid","type":"uint8[][]"},
          {"name":"sub","type":"Ballot[]"}
        ],
        "Ballot": [{"name":"choice","type":"uint8"}]
      },
      "primaryType": "Vote",
      "domain": {"name": "Legalis", "salt": "0x0101010101010101010101010101010101010101010101010101010101010101"},
      "message": {
        "voters": ["0xCD2a3d9F938E13CD947Ec05AbC7FE734Df8DD826"],
        "weights": [-1, 32767],
        "tag": "0xdeadbeef",
        "blob": "0x",
        "ok": true,
        "amount": "115792089237316195423570985008687907853269984665640564039457584007913129639935",
        "grid": [[1, 2], []],
        "sub": [{"choice": 3}]
      }
    }"#;
    let data = TypedData::from_json(json).unwrap();
    assert_eq!(
        data.encode_type("Vote").unwrap(),
        "Vote(address[] voters,int16[2] weights,bytes4 tag,bytes blob,bool ok,uint256 amount,uint8[][] grid,Ballot[] sub)Ballot(uint8 choice)"
    );
    // The encoded data is typeHash followed by eight 32-byte words.
    let enc = data.encode_message_data().unwrap();
    assert_eq!(enc.len(), 32 * 9);
    // int16 -1 sign-extends to 32 bytes of 0xff inside the array hash.
    let mut words = Vec::new();
    words.extend_from_slice(&[0xff; 32]);
    let mut max = [0u8; 32];
    max[30] = 0x7f;
    max[31] = 0xff;
    words.extend_from_slice(&max);
    assert_eq!(&enc[64..96], keccak256(&words).as_bytes());
    // bytes4 is right-padded; bytes is hashed; bool is a word; uint256 max.
    let mut tag = [0u8; 32];
    tag[..4].copy_from_slice(&[0xde, 0xad, 0xbe, 0xef]);
    assert_eq!(&enc[96..128], &tag);
    assert_eq!(&enc[128..160], keccak256(b"").as_bytes());
    assert_eq!(enc[191], 1);
    assert_eq!(&enc[192..224], &[0xff; 32]);
    data.signing_digest().unwrap();
}

#[test]
fn eip712_strictness() {
    let with = |message: &str| {
        format!(
            r#"{{"types":{{"EIP712Domain":[{{"name":"name","type":"string"}}],"M":[{{"name":"a","type":"uint8"}},{{"name":"b","type":"int8"}},{{"name":"c","type":"bytes2"}},{{"name":"d","type":"address"}}]}},"primaryType":"M","domain":{{"name":"x"}},"message":{message}}}"#
        )
    };
    let good =
        r#"{"a":255,"b":-128,"c":"0x0102","d":"0xcd2a3d9f938e13cd947ec05abc7fe734df8dd826"}"#;
    TypedData::from_json(&with(good))
        .unwrap()
        .signing_digest()
        .unwrap();
    for bad in [
        r#"{"a":256,"b":0,"c":"0x0102","d":"0xcd2a3d9f938e13cd947ec05abc7fe734df8dd826"}"#,
        r#"{"a":0,"b":-129,"c":"0x0102","d":"0xcd2a3d9f938e13cd947ec05abc7fe734df8dd826"}"#,
        r#"{"a":0,"b":128,"c":"0x0102","d":"0xcd2a3d9f938e13cd947ec05abc7fe734df8dd826"}"#,
        r#"{"a":0,"b":0,"c":"0x010203","d":"0xcd2a3d9f938e13cd947ec05abc7fe734df8dd826"}"#,
        r#"{"a":0,"b":0,"c":"0x0102","d":"0xCD2a3d9F938E13CD947Ec05AbC7FE734Df8DD827"}"#,
        r#"{"a":1.5,"b":0,"c":"0x0102","d":"0xcd2a3d9f938e13cd947ec05abc7fe734df8dd826"}"#,
        r#"{"a":"-1","b":0,"c":"0x0102","d":"0xcd2a3d9f938e13cd947ec05abc7fe734df8dd826"}"#,
        r#"{"b":0,"c":"0x0102","d":"0xcd2a3d9f938e13cd947ec05abc7fe734df8dd826"}"#,
        r#"{"a":0,"b":0,"c":"0x0102","d":"0xcd2a3d9f938e13cd947ec05abc7fe734df8dd826","e":1}"#,
        r#"{"a":true,"b":0,"c":"0x0102","d":"0xcd2a3d9f938e13cd947ec05abc7fe734df8dd826"}"#,
    ] {
        let err = TypedData::from_json(&with(bad))
            .and_then(|d| d.signing_digest())
            .unwrap_err();
        assert!(
            err.is_malformed() || err.is_limit_exceeded(),
            "{bad}: {err}"
        );
    }
    // Hex integers and decimal strings are accepted.
    let alt =
        r#"{"a":"0xff","b":"-128","c":"0x0102","d":"0xcd2a3d9f938e13cd947ec05abc7fe734df8dd826"}"#;
    assert_eq!(
        TypedData::from_json(&with(alt))
            .unwrap()
            .signing_digest()
            .unwrap(),
        TypedData::from_json(&with(good))
            .unwrap()
            .signing_digest()
            .unwrap()
    );

    // Type-level errors: unknown type, bad identifier, missing domain type,
    // duplicate member, uint aliases, out-of-range widths.
    for types in [
        r#"{"EIP712Domain":[],"M":[{"name":"a","type":"Unknown"}]}"#,
        r#"{"EIP712Domain":[],"M":[{"name":"a b","type":"uint8"}]}"#,
        r#"{"M":[{"name":"a","type":"uint8"}]}"#,
        r#"{"EIP712Domain":[],"M":[{"name":"a","type":"uint8"},{"name":"a","type":"uint8"}]}"#,
        r#"{"EIP712Domain":[],"M":[{"name":"a","type":"uint"}]}"#,
        r#"{"EIP712Domain":[],"M":[{"name":"a","type":"uint7"}]}"#,
        r#"{"EIP712Domain":[],"M":[{"name":"a","type":"bytes33"}]}"#,
        r#"{"EIP712Domain":[],"M":[{"name":"a","type":"uint8[0x2]"}]}"#,
        r#"{"EIP712Domain":[],"M":[{"name":"a","type":"uint8"}],"uint8":[]}"#,
    ] {
        let json =
            format!(r#"{{"types":{types},"primaryType":"M","domain":{{}},"message":{{"a":1}}}}"#);
        let err = TypedData::from_json(&json).unwrap_err();
        assert!(err.is_malformed(), "{types}: {err}");
    }
    // Fixed-size arrays must have exactly that many elements.
    let json = r#"{"types":{"EIP712Domain":[],"M":[{"name":"a","type":"uint8[2]"}]},"primaryType":"M","domain":{},"message":{"a":[1]}}"#;
    assert!(
        TypedData::from_json(json)
            .unwrap()
            .signing_digest()
            .unwrap_err()
            .is_malformed()
    );
    // Duplicate JSON members are refused by the strict parser.
    let json = r#"{"types":{"EIP712Domain":[],"M":[]},"primaryType":"M","primaryType":"M","domain":{},"message":{}}"#;
    assert!(TypedData::from_json(json).unwrap_err().is_malformed());
    // The domain struct as primary type has no defined digest.
    let json =
        r#"{"types":{"EIP712Domain":[]},"primaryType":"EIP712Domain","domain":{},"message":{}}"#;
    assert!(
        TypedData::from_json(json)
            .unwrap()
            .signing_digest()
            .unwrap_err()
            .is_unsupported()
    );
}

#[test]
fn eip712_recursion_is_bounded() {
    // A recursive type is allowed; the data nesting is bounded.
    let mut message = String::from(r#"{"next":[]}"#);
    for _ in 0..40 {
        message = format!(r#"{{"next":[{message}]}}"#);
    }
    let json = format!(
        r#"{{"types":{{"EIP712Domain":[],"Node":[{{"name":"next","type":"Node[]"}}]}},"primaryType":"Node","domain":{{}},"message":{message}}}"#
    );
    let data = TypedData::from_json(&json).unwrap();
    assert_eq!(data.encode_type("Node").unwrap(), "Node(Node[] next)");
    assert!(data.signing_digest().unwrap_err().is_limit_exceeded());
}

#[test]
fn eip712_parser_never_panics_on_arbitrary_text() {
    use proptest::prelude::*;
    proptest!(|(text in ".{0,200}")| {
        let _ = TypedData::from_json(&text).and_then(|d| d.signing_digest());
    });
    proptest!(|(msg in "[\\[\\]{}0-9a-z\":,. -]{0,120}")| {
        let json = format!(r#"{{"types":{{"EIP712Domain":[],"M":[{{"name":"a","type":"uint8[]"}}]}},"primaryType":"M","domain":{{}},"message":{msg}}}"#);
        let _ = TypedData::from_json(&json).and_then(|d| d.signing_digest());
    });
}
