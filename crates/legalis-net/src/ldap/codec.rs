//! LDAPv3 protocol data units (RFC 4511 section 4) and their BER encoding.
//!
//! The client encodes requests and decodes responses; the mock server in
//! `test_util::ldap` does the reverse, so both directions are implemented
//! for every operation either side uses.

use crate::asn1::{Asn1Error, Class, Reader, Rules, Tag, Writer};

use super::filter::Filter;

/// OID of the StartTLS extended operation (RFC 4511 section 4.14.1).
pub(crate) const START_TLS_OID: &str = "1.3.6.1.4.1.1466.20037";
/// OID of the Notice of Disconnection (RFC 4511 section 4.4.1).
pub(crate) const NOTICE_OF_DISCONNECTION_OID: &str = "1.3.6.1.4.1.1466.20036";

/// `LDAPResult`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct LdapResult {
    pub(crate) code: u32,
    pub(crate) matched_dn: String,
    pub(crate) message: String,
    pub(crate) referral: Vec<String>,
}

impl LdapResult {
    #[cfg(any(test, feature = "test-util"))]
    pub(crate) fn success() -> Self {
        Self::default()
    }

    #[cfg(any(test, feature = "test-util"))]
    pub(crate) fn error(code: u32, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            ..Self::default()
        }
    }
}

/// The `authentication` choice of a bind request.
#[derive(Clone, PartialEq, Eq)]
pub(crate) enum BindAuth {
    Simple(Vec<u8>),
    Sasl {
        mechanism: String,
        credentials: Option<Vec<u8>>,
    },
}

impl std::fmt::Debug for BindAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Simple(password) => f
                .debug_struct("Simple")
                .field("password_len", &password.len())
                .finish(),
            Self::Sasl { mechanism, .. } => f
                .debug_struct("Sasl")
                .field("mechanism", mechanism)
                .finish_non_exhaustive(),
        }
    }
}

/// `SearchRequest`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SearchPdu {
    pub(crate) base: String,
    pub(crate) scope: u32,
    pub(crate) deref: u32,
    pub(crate) size_limit: u32,
    pub(crate) time_limit: u32,
    pub(crate) types_only: bool,
    pub(crate) filter: Filter,
    pub(crate) attributes: Vec<String>,
}

/// One attribute of a search result entry: type and values.
pub(crate) type PartialAttribute = (String, Vec<Vec<u8>>);

/// `protocolOp`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ProtocolOp {
    BindRequest {
        version: u32,
        name: String,
        auth: BindAuth,
    },
    BindResponse(LdapResult),
    UnbindRequest,
    SearchRequest(Box<SearchPdu>),
    SearchResultEntry {
        dn: String,
        attributes: Vec<PartialAttribute>,
    },
    SearchResultDone(LdapResult),
    SearchResultReference(Vec<String>),
    AbandonRequest(i32),
    ExtendedRequest {
        name: String,
        value: Option<Vec<u8>>,
    },
    ExtendedResponse {
        result: LdapResult,
        name: Option<String>,
        value: Option<Vec<u8>>,
    },
    /// An operation this codec does not model (modify, add, delete,
    /// compare, ...), identified by its APPLICATION tag number.
    Other(u32),
}

/// `LDAPMessage`; controls are not used and are skipped when decoding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LdapMessage {
    pub(crate) id: i32,
    pub(crate) op: ProtocolOp,
}

impl LdapMessage {
    pub(crate) fn new(id: i32, op: ProtocolOp) -> Self {
        Self { id, op }
    }

    pub(crate) fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.sequence(|w| {
            w.integer_i64(Tag::INTEGER, i64::from(self.id));
            encode_op(w, &self.op);
        });
        w.into_bytes()
    }

    /// Decode exactly one message occupying all of `bytes`.
    pub(crate) fn decode(bytes: &[u8]) -> Result<Self, Asn1Error> {
        let mut outer = Reader::new(bytes, Rules::Ber);
        let mut r = outer.sequence("LDAPMessage")?;
        outer.finish("LDAPMessage")?;
        let id = r.i64(Tag::INTEGER, "messageID")?;
        let id = i32::try_from(id)
            .ok()
            .filter(|id| *id >= 0)
            .ok_or_else(|| r.error("messageID out of range"))?;
        let op = decode_op(&mut r)?;
        // Optional controls [0]: skipped.
        if r.peek_tag() == Some(Tag::context(0, true)) {
            r.read_tlv()?;
        }
        r.finish("LDAPMessage")?;
        Ok(Self { id, op })
    }
}

fn encode_result(w: &mut Writer, result: &LdapResult) {
    w.integer_i64(Tag::ENUMERATED, i64::from(result.code));
    w.octets(Tag::OCTET_STRING, result.matched_dn.as_bytes());
    w.octets(Tag::OCTET_STRING, result.message.as_bytes());
    if !result.referral.is_empty() {
        w.constructed(Tag::context(3, true), |w| {
            for uri in &result.referral {
                w.octets(Tag::OCTET_STRING, uri.as_bytes());
            }
        });
    }
}

fn encode_op(w: &mut Writer, op: &ProtocolOp) {
    match op {
        ProtocolOp::BindRequest {
            version,
            name,
            auth,
        } => w.constructed(Tag::application(0, true), |w| {
            w.integer_i64(Tag::INTEGER, i64::from(*version));
            w.octets(Tag::OCTET_STRING, name.as_bytes());
            match auth {
                BindAuth::Simple(password) => w.octets(Tag::context(0, false), password),
                BindAuth::Sasl {
                    mechanism,
                    credentials,
                } => w.constructed(Tag::context(3, true), |w| {
                    w.octets(Tag::OCTET_STRING, mechanism.as_bytes());
                    if let Some(c) = credentials {
                        w.octets(Tag::OCTET_STRING, c);
                    }
                }),
            }
        }),
        ProtocolOp::BindResponse(result) => {
            w.constructed(Tag::application(1, true), |w| encode_result(w, result));
        }
        ProtocolOp::UnbindRequest => w.tlv(Tag::application(2, false), &[]),
        ProtocolOp::SearchRequest(search) => w.constructed(Tag::application(3, true), |w| {
            w.octets(Tag::OCTET_STRING, search.base.as_bytes());
            w.integer_i64(Tag::ENUMERATED, i64::from(search.scope));
            w.integer_i64(Tag::ENUMERATED, i64::from(search.deref));
            w.integer_i64(Tag::INTEGER, i64::from(search.size_limit));
            w.integer_i64(Tag::INTEGER, i64::from(search.time_limit));
            w.boolean(Tag::BOOLEAN, search.types_only);
            search.filter.encode(w);
            w.sequence(|w| {
                for attribute in &search.attributes {
                    w.octets(Tag::OCTET_STRING, attribute.as_bytes());
                }
            });
        }),
        ProtocolOp::SearchResultEntry { dn, attributes } => {
            w.constructed(Tag::application(4, true), |w| {
                w.octets(Tag::OCTET_STRING, dn.as_bytes());
                w.sequence(|w| {
                    for (kind, values) in attributes {
                        w.sequence(|w| {
                            w.octets(Tag::OCTET_STRING, kind.as_bytes());
                            w.constructed(Tag::SET, |w| {
                                for value in values {
                                    w.octets(Tag::OCTET_STRING, value);
                                }
                            });
                        });
                    }
                });
            });
        }
        ProtocolOp::SearchResultDone(result) => {
            w.constructed(Tag::application(5, true), |w| encode_result(w, result));
        }
        ProtocolOp::SearchResultReference(uris) => {
            w.constructed(Tag::application(19, true), |w| {
                for uri in uris {
                    w.octets(Tag::OCTET_STRING, uri.as_bytes());
                }
            });
        }
        ProtocolOp::AbandonRequest(id) => {
            w.integer_i64(Tag::application(16, false), i64::from(*id));
        }
        ProtocolOp::ExtendedRequest { name, value } => {
            w.constructed(Tag::application(23, true), |w| {
                w.octets(Tag::context(0, false), name.as_bytes());
                if let Some(v) = value {
                    w.octets(Tag::context(1, false), v);
                }
            });
        }
        ProtocolOp::ExtendedResponse {
            result,
            name,
            value,
        } => w.constructed(Tag::application(24, true), |w| {
            encode_result(w, result);
            if let Some(n) = name {
                w.octets(Tag::context(10, false), n.as_bytes());
            }
            if let Some(v) = value {
                w.octets(Tag::context(11, false), v);
            }
        }),
        ProtocolOp::Other(number) => w.tlv(Tag::application(*number, true), &[]),
    }
}

fn text(r: &Reader<'_>, bytes: &[u8], what: &str) -> Result<String, Asn1Error> {
    String::from_utf8(bytes.to_vec()).map_err(|_| r.error(format!("{what} is not UTF-8")))
}

fn decode_result(r: &mut Reader<'_>) -> Result<LdapResult, Asn1Error> {
    let code = r.u32(Tag::ENUMERATED, "resultCode")?;
    let matched_dn = r.octets(Tag::OCTET_STRING, "matchedDN")?;
    let matched_dn = text(r, matched_dn, "matchedDN")?;
    // Diagnostic messages are informational: decode lossily.
    let message =
        String::from_utf8_lossy(r.octets(Tag::OCTET_STRING, "diagnosticMessage")?).into_owned();
    let mut referral = Vec::new();
    if let Some(tlv) = r.optional(Tag::context(3, true))? {
        let mut uris = r.enter(&tlv)?;
        while !uris.is_empty() {
            let uri = uris.octets(Tag::OCTET_STRING, "referral URI")?;
            referral.push(text(&uris, uri, "referral URI")?);
        }
        if referral.is_empty() {
            return Err(r.error("empty referral"));
        }
    }
    Ok(LdapResult {
        code,
        matched_dn,
        message,
        referral,
    })
}

fn decode_op(r: &mut Reader<'_>) -> Result<ProtocolOp, Asn1Error> {
    let tlv = r.read_tlv()?;
    if tlv.tag.class != Class::Application {
        return Err(r.error("expected a protocolOp"));
    }
    if tlv.tag.number == 2 {
        if tlv.tag.constructed || !tlv.content.is_empty() {
            return Err(r.error("malformed UnbindRequest"));
        }
        return Ok(ProtocolOp::UnbindRequest);
    }
    if tlv.tag.number == 16 {
        let mut whole = Reader::new(tlv.raw, r.rules());
        let id = whole.i64(Tag::application(16, false), "AbandonRequest")?;
        let id = i32::try_from(id).map_err(|_| r.error("abandoned messageID out of range"))?;
        return Ok(ProtocolOp::AbandonRequest(id));
    }
    let mut c = r.enter(&tlv)?;
    let op = match tlv.tag.number {
        0 => {
            let version = c.u32(Tag::INTEGER, "version")?;
            let name = c.octets(Tag::OCTET_STRING, "name")?;
            let name = text(&c, name, "bind DN")?;
            let auth_tlv = c.read_tlv()?;
            let auth = match (
                auth_tlv.tag.class,
                auth_tlv.tag.number,
                auth_tlv.tag.constructed,
            ) {
                (Class::Context, 0, false) => BindAuth::Simple(auth_tlv.content.to_vec()),
                (Class::Context, 3, true) => {
                    let mut sasl = c.enter(&auth_tlv)?;
                    let mechanism = sasl.octets(Tag::OCTET_STRING, "SASL mechanism")?;
                    let mechanism = text(&sasl, mechanism, "SASL mechanism")?;
                    let credentials = sasl
                        .optional(Tag::OCTET_STRING)?
                        .map(|t| t.content.to_vec());
                    sasl.finish("SASL credentials")?;
                    BindAuth::Sasl {
                        mechanism,
                        credentials,
                    }
                }
                _ => return Err(c.error("unsupported authentication choice")),
            };
            ProtocolOp::BindRequest {
                version,
                name,
                auth,
            }
        }
        1 => {
            let result = decode_result(&mut c)?;
            // serverSaslCreds [7]: ignored.
            c.optional(Tag::context(7, false))?;
            ProtocolOp::BindResponse(result)
        }
        3 => {
            let base = c.octets(Tag::OCTET_STRING, "baseObject")?;
            let base = text(&c, base, "baseObject")?;
            let scope = c.u32(Tag::ENUMERATED, "scope")?;
            let deref = c.u32(Tag::ENUMERATED, "derefAliases")?;
            let size_limit = c.u32(Tag::INTEGER, "sizeLimit")?;
            let time_limit = c.u32(Tag::INTEGER, "timeLimit")?;
            let types_only = c.boolean(Tag::BOOLEAN, "typesOnly")?;
            let filter = Filter::decode(&mut c)?;
            let mut list = c.sequence("attributes")?;
            let mut attributes = Vec::new();
            while !list.is_empty() {
                let a = list.octets(Tag::OCTET_STRING, "attribute selector")?;
                attributes.push(text(&list, a, "attribute selector")?);
            }
            ProtocolOp::SearchRequest(Box::new(SearchPdu {
                base,
                scope,
                deref,
                size_limit,
                time_limit,
                types_only,
                filter,
                attributes,
            }))
        }
        4 => {
            let dn = c.octets(Tag::OCTET_STRING, "objectName")?;
            let dn = text(&c, dn, "objectName")?;
            let mut list = c.sequence("attributes")?;
            let mut attributes = Vec::new();
            while !list.is_empty() {
                let mut attribute = list.sequence("PartialAttribute")?;
                let kind = attribute.octets(Tag::OCTET_STRING, "attribute type")?;
                let kind = text(&attribute, kind, "attribute type")?;
                let set_tlv = attribute.expect(Tag::SET, "attribute values")?;
                let mut set = attribute.enter(&set_tlv)?;
                attribute.finish("PartialAttribute")?;
                let mut values = Vec::new();
                while !set.is_empty() {
                    values.push(set.octets(Tag::OCTET_STRING, "attribute value")?.to_vec());
                }
                attributes.push((kind, values));
            }
            ProtocolOp::SearchResultEntry { dn, attributes }
        }
        5 => ProtocolOp::SearchResultDone(decode_result(&mut c)?),
        19 => {
            let mut uris = Vec::new();
            while !c.is_empty() {
                let uri = c.octets(Tag::OCTET_STRING, "reference URI")?;
                uris.push(text(&c, uri, "reference URI")?);
            }
            if uris.is_empty() {
                return Err(c.error("empty search result reference"));
            }
            ProtocolOp::SearchResultReference(uris)
        }
        23 => {
            let name = c.octets(Tag::context(0, false), "requestName")?;
            let name = text(&c, name, "requestName")?;
            let value = c
                .optional(Tag::context(1, false))?
                .map(|t| t.content.to_vec());
            ProtocolOp::ExtendedRequest { name, value }
        }
        24 => {
            let result = decode_result(&mut c)?;
            let name = match c.optional(Tag::context(10, false))? {
                Some(t) => Some(text(&c, t.content, "responseName")?),
                None => None,
            };
            let value = c
                .optional(Tag::context(11, false))?
                .map(|t| t.content.to_vec());
            ProtocolOp::ExtendedResponse {
                result,
                name,
                value,
            }
        }
        other => return Ok(ProtocolOp::Other(other)),
    };
    c.finish("protocolOp")?;
    Ok(op)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// RFC 4511 anonymous bind, as commonly captured on the wire:
    /// `30 0c 02 01 01 60 07 02 01 03 04 00 80 00`.
    #[test]
    fn anonymous_bind_known_answer() {
        let message = LdapMessage::new(
            1,
            ProtocolOp::BindRequest {
                version: 3,
                name: String::new(),
                auth: BindAuth::Simple(Vec::new()),
            },
        );
        let bytes = [
            0x30, 0x0c, 0x02, 0x01, 0x01, 0x60, 0x07, 0x02, 0x01, 0x03, 0x04, 0x00, 0x80, 0x00,
        ];
        assert_eq!(message.encode(), bytes);
        assert_eq!(LdapMessage::decode(&bytes), Ok(message));
    }

    /// A search request for `(uid=jdoe)` under `dc=ex`, subtree, size 2,
    /// time 0, attributes `cn`.
    #[test]
    fn search_request_known_answer() {
        let message = LdapMessage::new(
            2,
            ProtocolOp::SearchRequest(Box::new(SearchPdu {
                base: "dc=ex".into(),
                scope: 2,
                deref: 0,
                size_limit: 2,
                time_limit: 0,
                types_only: false,
                filter: Filter::equality("uid", "jdoe"),
                attributes: vec!["cn".into()],
            })),
        );
        let expected: Vec<u8> = [
            &[0x30, 0x2e, 0x02, 0x01, 0x02, 0x63, 0x29, 0x04, 0x05][..],
            b"dc=ex",
            &[0x0a, 0x01, 0x02, 0x0a, 0x01, 0x00],
            &[0x02, 0x01, 0x02, 0x02, 0x01, 0x00, 0x01, 0x01, 0x00],
            &[0xa3, 0x0b, 0x04, 0x03],
            b"uid",
            &[0x04, 0x04],
            b"jdoe",
            &[0x30, 0x04, 0x04, 0x02],
            b"cn",
        ]
        .concat();
        assert_eq!(message.encode(), expected);
        assert_eq!(LdapMessage::decode(&expected), Ok(message));
    }

    #[test]
    fn responses_round_trip() {
        let messages = [
            LdapMessage::new(
                3,
                ProtocolOp::SearchResultEntry {
                    dn: "uid=a,dc=ex".into(),
                    attributes: vec![
                        ("cn".into(), vec![b"A".to_vec()]),
                        ("memberOf".into(), vec![b"x".to_vec(), b"y".to_vec()]),
                    ],
                },
            ),
            LdapMessage::new(
                3,
                ProtocolOp::SearchResultDone(LdapResult {
                    code: 10,
                    matched_dn: String::new(),
                    message: "go elsewhere".into(),
                    referral: vec!["ldap://other/".into()],
                }),
            ),
            LdapMessage::new(
                4,
                ProtocolOp::SearchResultReference(vec!["ldap://r/".into()]),
            ),
            LdapMessage::new(
                0,
                ProtocolOp::ExtendedResponse {
                    result: LdapResult::error(52, "shutting down"),
                    name: Some(NOTICE_OF_DISCONNECTION_OID.into()),
                    value: None,
                },
            ),
            LdapMessage::new(
                5,
                ProtocolOp::ExtendedRequest {
                    name: START_TLS_OID.into(),
                    value: None,
                },
            ),
            LdapMessage::new(6, ProtocolOp::UnbindRequest),
            LdapMessage::new(7, ProtocolOp::AbandonRequest(3)),
            LdapMessage::new(8, ProtocolOp::BindResponse(LdapResult::success())),
        ];
        for message in messages {
            assert_eq!(LdapMessage::decode(&message.encode()), Ok(message));
        }
    }

    #[test]
    fn rejects_indefinite_length_and_trailing_data() {
        assert!(LdapMessage::decode(&[0x30, 0x80, 0x02, 0x01, 0x01, 0x42, 0x00, 0, 0]).is_err());
        let mut bytes = LdapMessage::new(1, ProtocolOp::UnbindRequest).encode();
        bytes.push(0);
        assert!(LdapMessage::decode(&bytes).is_err());
    }

    fn arb_filter() -> impl Strategy<Value = Filter> {
        let attr = "[a-z][a-z0-9-]{0,6}";
        let value = proptest::collection::vec(any::<u8>(), 0..8);
        let leaf = prop_oneof![
            (attr, value.clone()).prop_map(|(a, v)| Filter::equality(a, v)),
            attr.prop_map(Filter::present),
            (attr, value.clone()).prop_map(|(a, v)| Filter::greater_or_equal(a, v)),
            (attr, value.clone()).prop_map(|(a, v)| Filter::approx(a, v)),
            (
                attr,
                proptest::collection::vec(any::<u8>(), 1..4),
                proptest::collection::vec(proptest::collection::vec(any::<u8>(), 1..4), 0..3)
            )
                .prop_map(|(a, i, any)| Filter::substrings(a, Some(i), any, None)),
        ];
        leaf.prop_recursive(4, 24, 4, |inner| {
            prop_oneof![
                proptest::collection::vec(inner.clone(), 1..4).prop_map(Filter::And),
                proptest::collection::vec(inner.clone(), 1..4).prop_map(Filter::Or),
                inner.prop_map(Filter::not),
            ]
        })
    }

    proptest! {
        /// Arbitrary bytes never panic the decoder.
        #[test]
        fn decoding_arbitrary_bytes_never_panics(bytes in proptest::collection::vec(any::<u8>(), 0..512)) {
            let _ = LdapMessage::decode(&bytes);
        }

        /// Arbitrary bytes inside a valid envelope never panic either.
        #[test]
        fn decoding_arbitrary_ops_never_panics(
            tag in any::<u8>(),
            body in proptest::collection::vec(any::<u8>(), 0..256),
        ) {
            let mut w = Writer::new();
            w.sequence(|w| {
                w.integer_i64(Tag::INTEGER, 1);
                w.raw(&[tag]);
                w.raw(&[u8::try_from(body.len().min(127)).unwrap_or(0)]);
                w.raw(&body[..body.len().min(127)]);
            });
            let _ = LdapMessage::decode(&w.into_bytes());
        }

        /// Filters survive encode / decode and text / parse round trips.
        #[test]
        fn filters_round_trip(filter in arb_filter()) {
            let message = LdapMessage::new(9, ProtocolOp::SearchRequest(Box::new(SearchPdu {
                base: String::new(),
                scope: 0,
                deref: 0,
                size_limit: 0,
                time_limit: 0,
                types_only: false,
                filter: filter.clone(),
                attributes: Vec::new(),
            })));
            prop_assert_eq!(LdapMessage::decode(&message.encode()), Ok(message));
            let reparsed = Filter::parse(&filter.to_string());
            prop_assert_eq!(reparsed.ok(), Some(filter));
        }

        /// Search result entries with arbitrary values round-trip.
        #[test]
        fn entries_round_trip(
            dn in "[a-z=,]{0,20}",
            values in proptest::collection::vec(proptest::collection::vec(any::<u8>(), 0..300), 0..4),
        ) {
            let message = LdapMessage::new(1, ProtocolOp::SearchResultEntry {
                dn,
                attributes: vec![("cn".into(), values)],
            });
            prop_assert_eq!(LdapMessage::decode(&message.encode()), Ok(message));
        }
    }
}

#[cfg(test)]
mod mutation_tests {
    use super::*;
    use proptest::prelude::*;

    /// One encoding of every operation the client reads or writes.
    fn samples() -> Vec<Vec<u8>> {
        let referral = LdapResult {
            code: 10,
            matched_dn: "dc=x".into(),
            message: "elsewhere \u{e9}".into(),
            referral: vec!["ldap://other/dc=x".into()],
        };
        [
            ProtocolOp::BindResponse(LdapResult::success()),
            ProtocolOp::BindResponse(LdapResult::error(49, "invalid credentials")),
            ProtocolOp::SearchResultEntry {
                dn: "uid=a,dc=x".into(),
                attributes: vec![
                    (
                        "cn".into(),
                        vec![b"A".to_vec(), vec![0, 0xff, b'\r', b'\n']],
                    ),
                    ("memberOf".into(), Vec::new()),
                ],
            },
            ProtocolOp::SearchResultDone(referral.clone()),
            ProtocolOp::SearchResultReference(vec!["ldap://a/".into(), "ldap://b/".into()]),
            ProtocolOp::ExtendedResponse {
                result: LdapResult::success(),
                name: Some("1.3.6.1.4.1.1466.20037".into()),
                value: Some(vec![1, 2, 3]),
            },
            ProtocolOp::Other(6),
        ]
        .into_iter()
        .enumerate()
        .map(|(i, op)| LdapMessage::new(i32::try_from(i).unwrap_or(0) + 1, op).encode())
        .collect()
    }

    fn check(data: &[u8]) -> Result<(), TestCaseError> {
        if let Ok(message) = LdapMessage::decode(data) {
            // What decodes re-encodes to something that decodes the same.
            prop_assert_eq!(LdapMessage::decode(&message.encode()), Ok(message));
        }
        Ok(())
    }

    #[test]
    fn valid_samples_round_trip() -> Result<(), TestCaseError> {
        for sample in samples() {
            let decoded = LdapMessage::decode(&sample);
            assert!(decoded.is_ok(), "{sample:?}: {decoded:?}");
            check(&sample)?;
        }
        Ok(())
    }

    /// Every truncation, bit flip and length / integer edit of every
    /// sample returns, and what still decodes round-trips.
    #[test]
    fn every_mutation_of_valid_messages_returns() -> Result<(), TestCaseError> {
        for sample in samples() {
            for cut in crate::fuzz_support::every_truncation(&sample) {
                assert!(LdapMessage::decode(cut).is_err(), "a prefix decoded");
            }
            for flipped in crate::fuzz_support::every_bit_flip(&sample) {
                check(&flipped)?;
            }
            for edited in crate::fuzz_support::every_field_edit(&sample, false) {
                check(&edited)?;
            }
        }
        Ok(())
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1024))]

        #[test]
        fn structurally_mutated_messages_never_panic(
            data in crate::fuzz_support::one_mutated_binary(samples()),
        ) {
            check(&data)?;
        }
    }
}
