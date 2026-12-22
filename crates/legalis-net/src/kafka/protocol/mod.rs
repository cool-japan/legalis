//! Kafka request and response messages.
//!
//! Every message has an encoder and a decoder (the client uses one side,
//! the mock broker the other). The client speaks only the flexible
//! (KIP-482) versions of each API, which every KRaft-era broker (Kafka 3.x
//! and later) supports, plus `SaslHandshake` v1, which has no flexible
//! version. Decoders are strict: every byte of a response must be
//! consumed, unknown tagged fields are skipped.

pub(crate) mod admin;
pub(crate) mod fetch;
pub(crate) mod group;
pub(crate) mod metadata;
pub(crate) mod produce;

use super::wire::{DecodeError, Reader, Writer};

/// A request or response body.
pub(crate) trait Message: Sized {
    fn encode(&self, w: &mut Writer, version: i16) -> Result<(), String>;
    fn decode(r: &mut Reader<'_>, version: i16) -> Result<Self, DecodeError>;
}

/// A request type: its API key, the versions this client speaks and the
/// first flexible version.
pub(crate) trait Request: Message {
    const KEY: i16;
    const NAME: &'static str;
    const MIN_VERSION: i16;
    const MAX_VERSION: i16;
    const FIRST_FLEXIBLE: i16;
    type Response: Message;
}

/// Whether requests of `key` at `version` use request header v2 and
/// responses use response header v1 (both carry tagged fields).
pub(crate) fn header_flexible(key: i16, version: i16, first_flexible: i16) -> (bool, bool) {
    let request = version >= first_flexible;
    // ApiVersions responses always use header v0, so that a client can
    // parse them whatever version it asked for.
    let response = request && key != ApiVersionsRequest::KEY;
    (request, response)
}

/// Encode a request frame without the size prefix: the header and the body.
pub(crate) fn encode_request<R: Request>(
    request: &R,
    version: i16,
    correlation_id: i32,
    client_id: &str,
) -> Result<Vec<u8>, String> {
    let (flexible, _) = header_flexible(R::KEY, version, R::FIRST_FLEXIBLE);
    let mut w = Writer::with_capacity(256);
    w.i16(R::KEY);
    w.i16(version);
    w.i32(correlation_id);
    w.nullable_string(Some(client_id))?;
    w.tags(flexible);
    request.encode(&mut w, version)?;
    Ok(w.into_inner())
}

/// The header of a received request (used by the mock broker).
#[cfg_attr(not(feature = "test-util"), allow(dead_code))]
#[derive(Debug, Clone)]
pub(crate) struct RequestHeader {
    pub(crate) api_key: i16,
    pub(crate) api_version: i16,
    pub(crate) correlation_id: i32,
    pub(crate) client_id: Option<String>,
}

/// Decode a request header; `flexible_from` gives the first flexible
/// version of an API key (`None` for keys the caller does not know, whose
/// header is then read as v1).
#[cfg_attr(not(feature = "test-util"), allow(dead_code))]
pub(crate) fn decode_request_header(
    r: &mut Reader<'_>,
    flexible_from: impl Fn(i16) -> Option<i16>,
) -> Result<RequestHeader, DecodeError> {
    let api_key = r.i16()?;
    let api_version = r.i16()?;
    let correlation_id = r.i32()?;
    let client_id = r.nullable_string()?;
    if let Some(first) = flexible_from(api_key)
        && api_version >= first
    {
        r.tags(true)?;
    }
    Ok(RequestHeader {
        api_key,
        api_version,
        correlation_id,
        client_id,
    })
}

/// Read a compact array of `i32`.
pub(crate) fn read_i32_array(r: &mut Reader<'_>) -> Result<Vec<i32>, DecodeError> {
    let n = r.array_len(true, 4)?;
    (0..n).map(|_| r.i32()).collect()
}

/// Write a compact array of `i32`.
pub(crate) fn write_i32_array(w: &mut Writer, values: &[i32]) -> Result<(), String> {
    w.array_len(values.len(), true)?;
    for v in values {
        w.i32(*v);
    }
    Ok(())
}

/// Read a compact array of elements decoded by `item`.
pub(crate) fn read_array<'a, T>(
    r: &mut Reader<'a>,
    min_element: usize,
    mut item: impl FnMut(&mut Reader<'a>) -> Result<T, DecodeError>,
) -> Result<Vec<T>, DecodeError> {
    let n = r.array_len(true, min_element)?;
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        out.push(item(r)?);
    }
    Ok(out)
}

/// Write a compact array of elements encoded by `item`.
pub(crate) fn write_array<T>(
    w: &mut Writer,
    items: &[T],
    mut item: impl FnMut(&mut Writer, &T) -> Result<(), String>,
) -> Result<(), String> {
    w.array_len(items.len(), true)?;
    for x in items {
        item(w, x)?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// ApiVersions (key 18), v3.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ApiVersionsRequest {
    pub(crate) software_name: String,
    pub(crate) software_version: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ApiVersionRange {
    pub(crate) api_key: i16,
    pub(crate) min_version: i16,
    pub(crate) max_version: i16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ApiVersionsResponse {
    pub(crate) error_code: i16,
    pub(crate) api_keys: Vec<ApiVersionRange>,
    pub(crate) throttle_time_ms: i32,
}

impl Message for ApiVersionsRequest {
    fn encode(&self, w: &mut Writer, _version: i16) -> Result<(), String> {
        w.compact_string(&self.software_name)?;
        w.compact_string(&self.software_version)?;
        w.tags(true);
        Ok(())
    }

    fn decode(r: &mut Reader<'_>, _version: i16) -> Result<Self, DecodeError> {
        let software_name = r.compact_string()?;
        let software_version = r.compact_string()?;
        r.tags(true)?;
        Ok(Self {
            software_name,
            software_version,
        })
    }
}

impl Request for ApiVersionsRequest {
    const KEY: i16 = 18;
    const NAME: &'static str = "ApiVersions";
    const MIN_VERSION: i16 = 3;
    const MAX_VERSION: i16 = 3;
    const FIRST_FLEXIBLE: i16 = 3;
    type Response = ApiVersionsResponse;
}

impl Message for ApiVersionsResponse {
    fn encode(&self, w: &mut Writer, _version: i16) -> Result<(), String> {
        w.i16(self.error_code);
        write_array(w, &self.api_keys, |w, k| {
            w.i16(k.api_key);
            w.i16(k.min_version);
            w.i16(k.max_version);
            w.tags(true);
            Ok(())
        })?;
        w.i32(self.throttle_time_ms);
        w.tags(true);
        Ok(())
    }

    fn decode(r: &mut Reader<'_>, _version: i16) -> Result<Self, DecodeError> {
        let error_code = r.i16()?;
        if error_code == 35 {
            // UNSUPPORTED_VERSION: the broker answered in the v0 layout
            // (int32 array). Report only the error.
            return Ok(Self {
                error_code,
                api_keys: Vec::new(),
                throttle_time_ms: 0,
            });
        }
        let api_keys = read_array(r, 7, |r| {
            let api_key = r.i16()?;
            let min_version = r.i16()?;
            let max_version = r.i16()?;
            r.tags(true)?;
            Ok(ApiVersionRange {
                api_key,
                min_version,
                max_version,
            })
        })?;
        let throttle_time_ms = r.i32()?;
        r.tags(true)?;
        Ok(Self {
            error_code,
            api_keys,
            throttle_time_ms,
        })
    }
}

// ---------------------------------------------------------------------------
// SaslHandshake (key 17), v1 (no flexible version exists).
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SaslHandshakeRequest {
    pub(crate) mechanism: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SaslHandshakeResponse {
    pub(crate) error_code: i16,
    pub(crate) mechanisms: Vec<String>,
}

impl Message for SaslHandshakeRequest {
    fn encode(&self, w: &mut Writer, _version: i16) -> Result<(), String> {
        w.string(&self.mechanism)
    }

    fn decode(r: &mut Reader<'_>, _version: i16) -> Result<Self, DecodeError> {
        Ok(Self {
            mechanism: r.string()?,
        })
    }
}

impl Request for SaslHandshakeRequest {
    const KEY: i16 = 17;
    const NAME: &'static str = "SaslHandshake";
    const MIN_VERSION: i16 = 1;
    const MAX_VERSION: i16 = 1;
    const FIRST_FLEXIBLE: i16 = i16::MAX;
    type Response = SaslHandshakeResponse;
}

impl Message for SaslHandshakeResponse {
    fn encode(&self, w: &mut Writer, _version: i16) -> Result<(), String> {
        w.i16(self.error_code);
        w.array_len(self.mechanisms.len(), false)?;
        for m in &self.mechanisms {
            w.string(m)?;
        }
        Ok(())
    }

    fn decode(r: &mut Reader<'_>, _version: i16) -> Result<Self, DecodeError> {
        let error_code = r.i16()?;
        let n = r.array_len(false, 2)?;
        let mechanisms = (0..n).map(|_| r.string()).collect::<Result<_, _>>()?;
        Ok(Self {
            error_code,
            mechanisms,
        })
    }
}

// ---------------------------------------------------------------------------
// SaslAuthenticate (key 36), v2.
// ---------------------------------------------------------------------------

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct SaslAuthenticateRequest {
    pub(crate) auth_bytes: zeroize::Zeroizing<Vec<u8>>,
}

impl std::fmt::Debug for SaslAuthenticateRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SaslAuthenticateRequest([REDACTED])")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SaslAuthenticateResponse {
    pub(crate) error_code: i16,
    pub(crate) error_message: Option<String>,
    pub(crate) auth_bytes: Vec<u8>,
    pub(crate) session_lifetime_ms: i64,
}

impl Message for SaslAuthenticateRequest {
    fn encode(&self, w: &mut Writer, _version: i16) -> Result<(), String> {
        w.compact_bytes(&self.auth_bytes)?;
        w.tags(true);
        Ok(())
    }

    fn decode(r: &mut Reader<'_>, _version: i16) -> Result<Self, DecodeError> {
        let auth_bytes = zeroize::Zeroizing::new(r.compact_bytes()?.to_vec());
        r.tags(true)?;
        Ok(Self { auth_bytes })
    }
}

impl Request for SaslAuthenticateRequest {
    const KEY: i16 = 36;
    const NAME: &'static str = "SaslAuthenticate";
    const MIN_VERSION: i16 = 2;
    const MAX_VERSION: i16 = 2;
    const FIRST_FLEXIBLE: i16 = 2;
    type Response = SaslAuthenticateResponse;
}

impl Message for SaslAuthenticateResponse {
    fn encode(&self, w: &mut Writer, _version: i16) -> Result<(), String> {
        w.i16(self.error_code);
        w.compact_nullable_string(self.error_message.as_deref())?;
        w.compact_bytes(&self.auth_bytes)?;
        w.i64(self.session_lifetime_ms);
        w.tags(true);
        Ok(())
    }

    fn decode(r: &mut Reader<'_>, _version: i16) -> Result<Self, DecodeError> {
        let error_code = r.i16()?;
        let error_message = r.compact_nullable_string()?;
        let auth_bytes = r.compact_bytes()?.to_vec();
        let session_lifetime_ms = r.i64()?;
        r.tags(true)?;
        Ok(Self {
            error_code,
            error_message,
            auth_bytes,
            session_lifetime_ms,
        })
    }
}

/// The first flexible version of every API this crate knows, for the mock
/// broker's header parser.
#[cfg_attr(not(feature = "test-util"), allow(dead_code))]
pub(crate) fn first_flexible_version(api_key: i16) -> Option<i16> {
    Some(match api_key {
        0 => 9,
        1 => 12,
        2 => 6,
        3 => 9,
        8 => 8,
        9 => 6,
        10 => 3,
        11 => 6,
        12 => 4,
        13 => 4,
        14 => 4,
        17 => i16::MAX,
        18 => 3,
        19 => 5,
        22 => 2,
        36 => 2,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Encode with `encode`, decode with `decode`, and require every byte
    /// to be consumed.
    pub(crate) fn round_trip<M: Message + PartialEq + std::fmt::Debug>(
        message: &M,
        version: i16,
    ) -> Result<(), String> {
        let mut w = Writer::new();
        message.encode(&mut w, version)?;
        let bytes = w.into_inner();
        let mut r = Reader::new(&bytes);
        let back = M::decode(&mut r, version)?;
        r.finish("message")?;
        assert_eq!(&back, message);
        Ok(())
    }

    #[test]
    fn api_versions_header_is_v0_for_responses() {
        assert_eq!(header_flexible(18, 3, 3), (true, false));
        assert_eq!(header_flexible(0, 9, 9), (true, true));
        assert_eq!(header_flexible(17, 1, i16::MAX), (false, false));
    }

    #[test]
    fn handshake_messages_round_trip() -> Result<(), String> {
        round_trip(
            &ApiVersionsResponse {
                error_code: 0,
                api_keys: vec![ApiVersionRange {
                    api_key: 0,
                    min_version: 3,
                    max_version: 13,
                }],
                throttle_time_ms: 0,
            },
            3,
        )?;
        round_trip(
            &SaslHandshakeResponse {
                error_code: 0,
                mechanisms: vec!["PLAIN".into(), "SCRAM-SHA-512".into()],
            },
            1,
        )?;
        round_trip(
            &SaslAuthenticateResponse {
                error_code: 0,
                error_message: None,
                auth_bytes: b"v=abc".to_vec(),
                session_lifetime_ms: 0,
            },
            2,
        )
    }

    /// The ApiVersions request the client sends, byte for byte (header v2:
    /// key 18, version 3, correlation id 1, client id "c", no tags).
    #[test]
    fn api_versions_request_bytes() -> Result<(), String> {
        let bytes = encode_request(
            &ApiVersionsRequest {
                software_name: "legalis-net".into(),
                software_version: "1".into(),
            },
            3,
            1,
            "c",
        )?;
        let mut expected = vec![0, 18, 0, 3, 0, 0, 0, 1, 0, 1, b'c', 0, 12];
        expected.extend_from_slice(b"legalis-net");
        expected.extend_from_slice(&[2, b'1', 0]);
        assert_eq!(bytes, expected);
        Ok(())
    }
}
