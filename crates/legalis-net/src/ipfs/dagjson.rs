//! Local transcoding of verified blocks to dag-json, so a `dag get` answer
//! can be checked instead of trusted.

use base64::Engine;
use legalis_crypto::multiformats::{Cid, Multicodec};

use super::dagpb::{PbNode, cid_error};
use super::error::{limit, malformed, unsupported};
use crate::error::NetError;

/// Deepest nesting of a dag-cbor value transcoded, and of a dag-json
/// block checked.
pub const MAX_DAG_CBOR_DEPTH: usize = 64;

/// Most items (array entries plus map entries) of a dag-cbor block.
pub const MAX_DAG_CBOR_ITEMS: usize = 1_000_000;

/// The block `data` of `cid` as dag-json: transcoded canonically from
/// dag-cbor, dag-pb and raw; a dag-json block is checked
/// ([`check_dag_json`]) and returned verbatim.
pub(crate) fn to_dag_json(cid: &Cid, data: &[u8]) -> Result<String, NetError> {
    match cid.multicodec() {
        Some(Multicodec::DagCbor) => {
            let mut decoder = CborDecoder {
                bytes: data,
                pos: 0,
                items: 0,
            };
            let mut out = String::new();
            decoder.value(&mut out, 0)?;
            if decoder.pos != data.len() {
                return Err(malformed("dag-cbor block", "trailing bytes"));
            }
            Ok(out)
        }
        Some(Multicodec::DagJson) => {
            let text =
                std::str::from_utf8(data).map_err(|_| malformed("dag-json block", "not UTF-8"))?;
            check_dag_json(text)?;
            Ok(text.to_string())
        }
        Some(Multicodec::Raw) => Ok(bytes_json(data)),
        Some(Multicodec::DagPb) => dag_pb_json(data),
        _ => Err(unsupported(format!(
            "transcoding codec 0x{:x} to dag-json",
            cid.codec()
        ))),
    }
}

/// Check a dag-json block: valid JSON (whose parser has its own nesting
/// limit, so deep input cannot exhaust the stack), nested at most
/// [`MAX_DAG_CBOR_DEPTH`] levels, and every map with the reserved key `"/"`
/// a well-formed link (`{"/": "<CID>"}`) or bytes
/// (`{"/": {"bytes": "<unpadded base64>"}}`). Key order and whitespace are
/// not checked: the block is not re-encoded.
fn check_dag_json(text: &str) -> Result<(), NetError> {
    let value: serde_json::Value =
        serde_json::from_str(text).map_err(|e| malformed("dag-json block", e.to_string()))?;
    let mut stack = vec![(&value, 0usize)];
    while let Some((value, depth)) = stack.pop() {
        if depth > MAX_DAG_CBOR_DEPTH {
            return Err(limit("dag-json depth", MAX_DAG_CBOR_DEPTH as u64));
        }
        match value {
            serde_json::Value::Array(items) => {
                stack.extend(items.iter().map(|item| (item, depth + 1)));
            }
            serde_json::Value::Object(map) => match map.get("/") {
                Some(reserved) => check_reserved(map.len(), reserved)?,
                None => stack.extend(map.values().map(|item| (item, depth + 1))),
            },
            _ => {}
        }
    }
    Ok(())
}

/// A map with the key `"/"` (of `entries` entries) must be a link or bytes.
fn check_reserved(entries: usize, reserved: &serde_json::Value) -> Result<(), NetError> {
    let bad = |reason: &str| malformed("dag-json block", reason.to_string());
    if entries != 1 {
        return Err(bad("a map with the key \"/\" has other keys"));
    }
    match reserved {
        serde_json::Value::String(text) => {
            Cid::parse_allowing_identity(text).map_err(|e| cid_error("dag-json link", e))?;
            Ok(())
        }
        serde_json::Value::Object(inner) => match (inner.len(), inner.get("bytes")) {
            (1, Some(serde_json::Value::String(encoded))) => {
                base64::engine::general_purpose::STANDARD_NO_PAD
                    .decode(encoded)
                    .map_err(|_| bad("bytes that are not unpadded base64"))?;
                Ok(())
            }
            _ => Err(bad("a \"/\" map other than {\"bytes\": ...}")),
        },
        _ => Err(bad("\"/\" is neither a link nor bytes")),
    }
}

fn bytes_json(data: &[u8]) -> String {
    format!(
        "{{\"/\":{{\"bytes\":\"{}\"}}}}",
        base64::engine::general_purpose::STANDARD_NO_PAD.encode(data)
    )
}

fn string_json(text: &str) -> String {
    // Serializing a str cannot fail.
    serde_json::to_string(text).unwrap_or_default()
}

fn link_json(cid: &Cid) -> String {
    format!("{{\"/\":{}}}", string_json(&cid.to_string()))
}

fn dag_pb_json(data: &[u8]) -> Result<String, NetError> {
    let node = PbNode::decode(data)?;
    let mut out = String::from("{");
    if let Some(data) = &node.data {
        out.push_str("\"Data\":");
        out.push_str(&bytes_json(data));
        out.push(',');
    }
    out.push_str("\"Links\":[");
    for (index, link) in node.links.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        out.push_str("{\"Hash\":");
        out.push_str(&link_json(&link.hash));
        if let Some(name) = &link.name {
            out.push_str(",\"Name\":");
            out.push_str(&string_json(name));
        }
        if let Some(tsize) = link.tsize {
            out.push_str(&format!(",\"Tsize\":{tsize}"));
        }
        out.push('}');
    }
    out.push_str("]}");
    Ok(out)
}

struct CborDecoder<'a> {
    bytes: &'a [u8],
    pos: usize,
    items: usize,
}

impl<'a> CborDecoder<'a> {
    fn byte(&mut self) -> Result<u8, NetError> {
        let b = *self
            .bytes
            .get(self.pos)
            .ok_or_else(|| malformed("dag-cbor block", "truncated"))?;
        self.pos += 1;
        Ok(b)
    }

    fn take(&mut self, len: u64) -> Result<&'a [u8], NetError> {
        let len = usize::try_from(len).map_err(|_| malformed("dag-cbor block", "length"))?;
        let end = self
            .pos
            .checked_add(len)
            .filter(|e| *e <= self.bytes.len())
            .ok_or_else(|| malformed("dag-cbor block", "truncated"))?;
        let out = &self.bytes[self.pos..end];
        self.pos = end;
        Ok(out)
    }

    /// (major type, additional info, argument), with minimal encoding
    /// enforced for integers and lengths.
    fn head(&mut self) -> Result<(u8, u8, u64), NetError> {
        let initial = self.byte()?;
        let major = initial >> 5;
        let info = initial & 0x1f;
        let value = match info {
            0..=23 => u64::from(info),
            24 => u64::from(self.byte()?),
            25 => u64::from(u16::from_be_bytes([self.byte()?, self.byte()?])),
            26 => u64::from(u32::from_be_bytes([
                self.byte()?,
                self.byte()?,
                self.byte()?,
                self.byte()?,
            ])),
            27 => {
                let b = self.take(8)?;
                let mut a = [0u8; 8];
                a.copy_from_slice(b);
                u64::from_be_bytes(a)
            }
            _ => {
                return Err(malformed(
                    "dag-cbor block",
                    "indefinite length or reserved value",
                ));
            }
        };
        if major != 7 {
            let minimal = match info {
                24 => value >= 24,
                25 => value > 0xff,
                26 => value > 0xffff,
                27 => value > 0xffff_ffff,
                _ => true,
            };
            if !minimal {
                return Err(malformed("dag-cbor block", "non-minimal integer or length"));
            }
        }
        Ok((major, info, value))
    }

    fn count(&mut self, n: u64) -> Result<(), NetError> {
        self.items = self
            .items
            .saturating_add(usize::try_from(n).unwrap_or(usize::MAX));
        if self.items > MAX_DAG_CBOR_ITEMS {
            return Err(limit("dag-cbor items", MAX_DAG_CBOR_ITEMS as u64));
        }
        Ok(())
    }

    fn text(&mut self, len: u64) -> Result<&'a str, NetError> {
        std::str::from_utf8(self.take(len)?)
            .map_err(|_| malformed("dag-cbor block", "text is not UTF-8"))
    }

    fn value(&mut self, out: &mut String, depth: usize) -> Result<(), NetError> {
        if depth > MAX_DAG_CBOR_DEPTH {
            return Err(limit("dag-cbor depth", MAX_DAG_CBOR_DEPTH as u64));
        }
        let (major, info, value) = self.head()?;
        match major {
            0 => out.push_str(&value.to_string()),
            1 => out.push_str(&(-1 - i128::from(value)).to_string()),
            2 => {
                let data = self.take(value)?;
                out.push_str(&bytes_json(data));
            }
            3 => {
                let text = self.text(value)?;
                out.push_str(&string_json(text));
            }
            4 => {
                self.count(value)?;
                out.push('[');
                for index in 0..value {
                    if index > 0 {
                        out.push(',');
                    }
                    self.value(out, depth + 1)?;
                }
                out.push(']');
            }
            5 => {
                self.count(value)?;
                let mut entries: Vec<(&str, String)> = Vec::new();
                let mut previous: Option<&str> = None;
                for _ in 0..value {
                    let (key_major, _, key_len) = self.head()?;
                    if key_major != 3 {
                        return Err(malformed("dag-cbor block", "a map key is not a string"));
                    }
                    let key = self.text(key_len)?;
                    if let Some(previous) = previous {
                        // dag-cbor: length first, then bytewise; strictly
                        // increasing (no duplicates).
                        let ordered =
                            (previous.len(), previous.as_bytes()) < (key.len(), key.as_bytes());
                        if !ordered {
                            return Err(malformed(
                                "dag-cbor block",
                                "map keys out of order or repeated",
                            ));
                        }
                    }
                    previous = Some(key);
                    let mut item = String::new();
                    self.value(&mut item, depth + 1)?;
                    entries.push((key, item));
                }
                // dag-json: bytewise order.
                entries.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
                out.push('{');
                for (index, (key, item)) in entries.iter().enumerate() {
                    if index > 0 {
                        out.push(',');
                    }
                    out.push_str(&string_json(key));
                    out.push(':');
                    out.push_str(item);
                }
                out.push('}');
            }
            6 => {
                if value != 42 {
                    return Err(malformed(
                        "dag-cbor block",
                        format!("tag {value} (only 42 is allowed)"),
                    ));
                }
                let (inner, _, len) = self.head()?;
                if inner != 2 {
                    return Err(malformed("dag-cbor block", "tag 42 without a byte string"));
                }
                let raw = self.take(len)?;
                let Some((&0, cid)) = raw.split_first() else {
                    return Err(malformed("dag-cbor block", "CID without the 0x00 prefix"));
                };
                let cid = Cid::from_bytes_allowing_identity(cid)
                    .map_err(|e| cid_error("dag-cbor link", e))?;
                out.push_str(&link_json(&cid));
            }
            _ => match info {
                20 => out.push_str("false"),
                21 => out.push_str("true"),
                22 => out.push_str("null"),
                27 => {
                    let float = f64::from_bits(value);
                    let number = serde_json::Number::from_f64(float)
                        .ok_or_else(|| malformed("dag-cbor block", "NaN or infinite float"))?;
                    let mut text = number.to_string();
                    if !text.contains(['.', 'e', 'E']) {
                        text.push_str(".0");
                    }
                    out.push_str(&text);
                }
                _ => {
                    return Err(malformed(
                        "dag-cbor block",
                        "simple value or float other than 64-bit",
                    ));
                }
            },
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use legalis_crypto::HashAlgorithm;

    fn cid(codec: Multicodec, data: &[u8]) -> Result<Cid, NetError> {
        Cid::compute_v1(codec, HashAlgorithm::Sha256, data).map_err(|e| cid_error("t", e))
    }

    #[test]
    fn dag_cbor_values() -> Result<(), NetError> {
        // {"a": 1, "bb": [true, null, -2, h'0102', 1.5]}
        let block = [
            0xa2, 0x61, b'a', 0x01, 0x62, b'b', b'b', 0x85, 0xf5, 0xf6, 0x21, 0x42, 0x01, 0x02,
            0xfb, 0x3f, 0xf8, 0, 0, 0, 0, 0, 0,
        ];
        let json = to_dag_json(&cid(Multicodec::DagCbor, &block)?, &block)?;
        assert_eq!(
            json,
            r#"{"a":1,"bb":[true,null,-2,{"/":{"bytes":"AQI"}},1.5]}"#
        );
        // Keys out of length-first order.
        let bad = [0xa2, 0x62, b'b', b'b', 0x01, 0x61, b'a', 0x01];
        assert!(to_dag_json(&cid(Multicodec::DagCbor, &bad)?, &bad).is_err());
        // Non-minimal integer.
        let bad = [0x18, 0x01];
        assert!(to_dag_json(&cid(Multicodec::DagCbor, &bad)?, &bad).is_err());
        // 32-bit float.
        let bad = [0xfa, 0x3f, 0xc0, 0, 0];
        assert!(to_dag_json(&cid(Multicodec::DagCbor, &bad)?, &bad).is_err());
        Ok(())
    }

    #[test]
    fn dag_json_is_checked_and_returned_verbatim() -> Result<(), NetError> {
        let check = |text: &str| -> Result<String, NetError> {
            to_dag_json(&cid(Multicodec::DagJson, text.as_bytes())?, text.as_bytes())
        };
        let link = cid(Multicodec::Raw, b"x")?;
        for good in [
            r#"{"a":1,"b":[true,null,"s"]}"#,
            &format!(r#"{{"l":{{"/":"{link}"}}}}"#),
            r#"{"b":{"/":{"bytes":"AQI"}}}"#,
            r#"[ 1, 2 ]"#,
        ] {
            assert_eq!(check(good)?, good, "returned verbatim");
        }
        let deep = format!("{}{}", "[".repeat(100_000), "]".repeat(100_000));
        let just_over = format!(
            "{}{}",
            "[".repeat(MAX_DAG_CBOR_DEPTH + 2),
            "]".repeat(MAX_DAG_CBOR_DEPTH + 2)
        );
        for bad in [
            deep.as_str(),
            just_over.as_str(),
            r#"{"/":5}"#,
            r#"{"/":"not a cid"}"#,
            &format!(r#"{{"/":"{link}","x":1}}"#),
            r#"{"/":{"bytes":"!!"}}"#,
            r#"{"/":{"bytes":"AQI","more":1}}"#,
            r#"{"/":{"other":"AQI"}}"#,
            "{\"a\":1} trailing",
            "not json",
        ] {
            assert!(check(bad).is_err(), "accepted {:.60}", bad);
        }
        Ok(())
    }
}
