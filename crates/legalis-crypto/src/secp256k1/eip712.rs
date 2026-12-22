//! EIP-712 typed structured data hashing.

use std::collections::{BTreeMap, BTreeSet};

use num_bigint::{BigInt, Sign};
use serde_json::{Map, Value};

use super::ethereum::EthereumAddress;
use crate::error::{CryptoError, Result};
use crate::hash::keccak256;

/// Deepest nesting of structs and arrays that is encoded.
pub const MAX_TYPED_DATA_DEPTH: usize = 32;
/// Most array elements, struct members and values encoded for one hash.
pub const MAX_TYPED_DATA_VALUES: usize = 65_536;
/// Most struct types in one [`TypedData`].
pub const MAX_TYPED_DATA_TYPES: usize = 256;
/// Largest input accepted by [`TypedData::from_json`], in bytes.
pub const MAX_TYPED_DATA_JSON: usize = 1 << 20;

const DOMAIN_TYPE: &str = "EIP712Domain";
const WHAT: &str = "EIP-712 typed data";

/// An atomic or dynamic EIP-712 member type.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Base {
    Uint(u16),
    Int(u16),
    FixedBytes(u8),
    Bool,
    Address,
    Bytes,
    String,
    Struct(String),
}

/// A parsed member type: a base and its array dimensions, innermost first
/// (`uint8[2][]` is `Uint(8)` with `[Some(2), None]`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct MemberType {
    base: Base,
    dims: Vec<Option<usize>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Member {
    name: String,
    type_text: String,
    ty: MemberType,
}

/// EIP-712 typed structured data: the `types`, `primaryType`, `domain` and
/// `message` of an `eth_signTypedData` request.
///
/// * [`TypedData::domain_separator`] = `hashStruct(EIP712Domain, domain)`.
/// * [`TypedData::message_hash`] = `hashStruct(primaryType, message)`.
/// * [`TypedData::signing_digest`] = `keccak256(0x19 ‖ 0x01 ‖
///   domainSeparator ‖ hashStruct(message))`, the value an Ethereum wallet
///   signs ([`super::Secp256k1SigningKey::sign_typed_data`]).
///
/// Strictness, beyond what EIP-712 spells out (each rule refuses input a
/// lenient encoder would hash in some arbitrary way):
///
/// * Type names and member names are identifiers (`[A-Za-z_$][A-Za-z0-9_$]*`);
///   a struct may not be named like an atomic type; member names are unique;
///   every referenced struct type is declared; `EIP712Domain` is declared.
/// * There are no `uint` / `int` aliases; widths are multiples of 8 up to
///   256, `bytesN` has `1 <= N <= 32`, fixed array sizes are decimal.
/// * Every declared member must be present in a value and no other member
///   may be: a signature never covers a subset of what was shown.
/// * Integers are JSON integers, decimal strings or `0x` hex strings, in the
///   range of their type; booleans are JSON booleans; addresses pass the
///   EIP-55 rules of [`EthereumAddress`]; `bytesN` values have exactly `N`
///   bytes.
/// * Nesting is limited to [`MAX_TYPED_DATA_DEPTH`] and the work per hash to
///   [`MAX_TYPED_DATA_VALUES`] values ([`CryptoError::LimitExceeded`]).
/// * `primaryType = "EIP712Domain"` has no digest defined by EIP-712 and is
///   [`CryptoError::Unsupported`] for [`TypedData::signing_digest`].
///
/// # Example
///
/// ```
/// use legalis_crypto::encoding::hex_encode;
/// use legalis_crypto::secp256k1::TypedData;
///
/// // The `Mail` example of EIP-712.
/// let data = TypedData::from_json(r#"{"types":{"EIP712Domain":[{"name":"name","type":"string"},{"name":"version","type":"string"},{"name":"chainId","type":"uint256"},{"name":"verifyingContract","type":"address"}],"Person":[{"name":"name","type":"string"},{"name":"wallet","type":"address"}],"Mail":[{"name":"from","type":"Person"},{"name":"to","type":"Person"},{"name":"contents","type":"string"}]},"primaryType":"Mail","domain":{"name":"Ether Mail","version":"1","chainId":1,"verifyingContract":"0xCcCCccccCCCCcCCCCCCcCcCccCcCCCcCcccccccC"},"message":{"from":{"name":"Cow","wallet":"0xCD2a3d9F938E13CD947Ec05AbC7FE734Df8DD826"},"to":{"name":"Bob","wallet":"0xbBbBBBBbbBBBbbbBbbBbbbbBBbBbbbbBbBbbBBbB"},"contents":"Hello, Bob!"}}"#)?;
/// assert_eq!(
///     hex_encode(&data.signing_digest()?),
///     "be609aee343fb3c4b28e1df9e632fca64fcfaede20f02e86244efddf30957bd2"
/// );
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Debug, Clone, PartialEq)]
pub struct TypedData {
    types: BTreeMap<String, Vec<Member>>,
    primary_type: String,
    domain: Value,
    message: Value,
}

fn malformed(reason: impl Into<std::borrow::Cow<'static, str>>) -> CryptoError {
    CryptoError::malformed(WHAT, reason)
}

fn is_identifier(s: &str) -> bool {
    let mut chars = s.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_' || c == '$')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
}

/// Parses `uint<N>` / `int<N>` widths: multiples of 8 in 8..=256, decimal
/// without leading zeros.
fn parse_width(digits: &str) -> Option<u16> {
    if digits.is_empty() || digits.starts_with('0') || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n: u16 = digits.parse().ok()?;
    (n.is_multiple_of(8) && (8..=256).contains(&n)).then_some(n)
}

fn atomic_base(name: &str) -> Option<Base> {
    match name {
        "bool" => return Some(Base::Bool),
        "address" => return Some(Base::Address),
        "bytes" => return Some(Base::Bytes),
        "string" => return Some(Base::String),
        _ => {}
    }
    if let Some(d) = name.strip_prefix("uint") {
        return parse_width(d).map(Base::Uint);
    }
    if let Some(d) = name.strip_prefix("int") {
        return parse_width(d).map(Base::Int);
    }
    if let Some(d) = name.strip_prefix("bytes") {
        if d.is_empty() || d.starts_with('0') || !d.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let n: u8 = d.parse().ok()?;
        return (1..=32).contains(&n).then_some(Base::FixedBytes(n));
    }
    None
}

/// `true` for names that look like atomic types, valid or not (a struct may
/// not take such a name).
fn looks_atomic(name: &str) -> bool {
    matches!(
        name,
        "bool" | "address" | "bytes" | "string" | "uint" | "int"
    ) || ["uint", "int", "bytes"].iter().any(|p| {
        name.strip_prefix(p)
            .is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
    })
}

fn parse_member_type(text: &str, declared: &BTreeSet<&str>) -> Result<MemberType> {
    let base_end = text.find('[').unwrap_or(text.len());
    let (base_text, mut rest) = text.split_at(base_end);
    let base = match atomic_base(base_text) {
        Some(b) => b,
        None if looks_atomic(base_text) => {
            return Err(malformed(format!("invalid atomic type {base_text:?}")));
        }
        None if declared.contains(base_text) => Base::Struct(base_text.to_owned()),
        None => return Err(malformed(format!("unknown type {base_text:?}"))),
    };
    let mut dims = Vec::new();
    while !rest.is_empty() {
        let inner = rest
            .strip_prefix('[')
            .and_then(|r| r.split_once(']'))
            .ok_or_else(|| malformed(format!("bad array suffix in {text:?}")))?;
        let (size, after) = inner;
        if size.is_empty() {
            dims.push(None);
        } else {
            if size.starts_with('0') || !size.bytes().all(|b| b.is_ascii_digit()) {
                return Err(malformed(format!("bad array size in {text:?}")));
            }
            let n: usize = size
                .parse()
                .map_err(|_| malformed(format!("bad array size in {text:?}")))?;
            if n > MAX_TYPED_DATA_VALUES {
                return Err(CryptoError::limit("EIP-712 fixed array size"));
            }
            dims.push(Some(n));
        }
        rest = after;
        if dims.len() > MAX_TYPED_DATA_DEPTH {
            return Err(CryptoError::limit("EIP-712 array dimensions"));
        }
    }
    Ok(MemberType { base, dims })
}

fn field<'a>(obj: &'a Map<String, Value>, name: &str) -> Result<&'a Value> {
    obj.get(name)
        .ok_or_else(|| malformed(format!("missing member {name:?}")))
}

impl TypedData {
    /// Parses the JSON text of an `eth_signTypedData` request body (`types`,
    /// `primaryType`, `domain`, `message`). Duplicate JSON members are
    /// refused.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for invalid JSON or types (see the type
    /// documentation); [`CryptoError::LimitExceeded`] for input over
    /// [`MAX_TYPED_DATA_JSON`] bytes or too many types.
    pub fn from_json(text: &str) -> Result<Self> {
        if text.len() > MAX_TYPED_DATA_JSON {
            return Err(CryptoError::limit("EIP-712 JSON size"));
        }
        let value = crate::json_strict::parse_value(WHAT, text.as_bytes())?;
        Self::from_value(&value)
    }

    /// Builds typed data from an already parsed JSON value.
    ///
    /// # Errors
    ///
    /// As for [`TypedData::from_json`].
    pub fn from_value(value: &Value) -> Result<Self> {
        let obj = value
            .as_object()
            .ok_or_else(|| malformed("not a JSON object"))?;
        for key in obj.keys() {
            if !matches!(key.as_str(), "types" | "primaryType" | "domain" | "message") {
                return Err(malformed(format!("unexpected member {key:?}")));
            }
        }
        let types_obj = field(obj, "types")?
            .as_object()
            .ok_or_else(|| malformed("types is not an object"))?;
        if types_obj.len() > MAX_TYPED_DATA_TYPES {
            return Err(CryptoError::limit("EIP-712 type count"));
        }
        let declared: BTreeSet<&str> = types_obj.keys().map(String::as_str).collect();
        let mut types = BTreeMap::new();
        for (name, members) in types_obj {
            if !is_identifier(name) || looks_atomic(name) {
                return Err(malformed(format!("invalid struct name {name:?}")));
            }
            let list = members
                .as_array()
                .ok_or_else(|| malformed(format!("members of {name:?} are not an array")))?;
            if list.len() > MAX_TYPED_DATA_VALUES {
                return Err(CryptoError::limit("EIP-712 member count"));
            }
            let mut seen = BTreeSet::new();
            let mut parsed = Vec::with_capacity(list.len());
            for m in list {
                let m = m
                    .as_object()
                    .ok_or_else(|| malformed("a member is not an object"))?;
                if m.len() != 2 {
                    return Err(malformed("a member must have exactly name and type"));
                }
                let member_name = field(m, "name")?
                    .as_str()
                    .ok_or_else(|| malformed("member name is not a string"))?;
                let type_text = field(m, "type")?
                    .as_str()
                    .ok_or_else(|| malformed("member type is not a string"))?;
                if !is_identifier(member_name) {
                    return Err(malformed(format!("invalid member name {member_name:?}")));
                }
                if !seen.insert(member_name) {
                    return Err(malformed(format!(
                        "duplicate member {member_name:?} in {name:?}"
                    )));
                }
                parsed.push(Member {
                    name: member_name.to_owned(),
                    type_text: type_text.to_owned(),
                    ty: parse_member_type(type_text, &declared)?,
                });
            }
            types.insert(name.clone(), parsed);
        }
        if !types.contains_key(DOMAIN_TYPE) {
            return Err(malformed("the EIP712Domain type is not declared"));
        }
        let primary_type = field(obj, "primaryType")?
            .as_str()
            .ok_or_else(|| malformed("primaryType is not a string"))?
            .to_owned();
        if !types.contains_key(&primary_type) {
            return Err(malformed(format!(
                "primary type {primary_type:?} is not declared"
            )));
        }
        Ok(Self {
            types,
            primary_type,
            domain: field(obj, "domain")?.clone(),
            message: field(obj, "message")?.clone(),
        })
    }

    /// The primary type name.
    #[must_use]
    pub fn primary_type(&self) -> &str {
        &self.primary_type
    }

    fn members(&self, name: &str) -> Result<&[Member]> {
        self.types
            .get(name)
            .map(Vec::as_slice)
            .ok_or_else(|| malformed(format!("unknown type {name:?}")))
    }

    /// `encodeType(name)`: the struct's own signature followed by those of
    /// every struct it references, directly or not, sorted by name.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for an undeclared name.
    pub fn encode_type(&self, name: &str) -> Result<String> {
        let mut deps = BTreeSet::new();
        let mut stack = vec![name.to_owned()];
        while let Some(current) = stack.pop() {
            for m in self.members(&current)? {
                if let Base::Struct(s) = &m.ty.base
                    && s != name
                    && deps.insert(s.clone())
                {
                    stack.push(s.clone());
                }
            }
        }
        let mut out = self.struct_signature(name)?;
        for dep in deps {
            out.push_str(&self.struct_signature(&dep)?);
        }
        Ok(out)
    }

    fn struct_signature(&self, name: &str) -> Result<String> {
        let members = self.members(name)?;
        let list: Vec<String> = members
            .iter()
            .map(|m| format!("{} {}", m.type_text, m.name))
            .collect();
        Ok(format!("{name}({})", list.join(",")))
    }

    /// `typeHash(name) = keccak256(encodeType(name))`.
    ///
    /// # Errors
    ///
    /// As for [`TypedData::encode_type`].
    pub fn type_hash(&self, name: &str) -> Result<[u8; 32]> {
        Ok(keccak256(self.encode_type(name)?.as_bytes()).into_bytes())
    }

    /// `typeHash ‖ encodeData(message)` of the primary type (the input of
    /// [`TypedData::message_hash`]).
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for a value that does not match its type;
    /// [`CryptoError::LimitExceeded`] past the documented limits.
    pub fn encode_message_data(&self) -> Result<Vec<u8>> {
        let mut budget = Budget::default();
        self.encode_struct_data(&self.primary_type, &self.message, 0, &mut budget)
    }

    /// `hashStruct(EIP712Domain, domain)`.
    ///
    /// # Errors
    ///
    /// As for [`TypedData::encode_message_data`].
    pub fn domain_separator(&self) -> Result<[u8; 32]> {
        let mut budget = Budget::default();
        self.hash_struct(DOMAIN_TYPE, &self.domain, 0, &mut budget)
    }

    /// `hashStruct(primaryType, message)`.
    ///
    /// # Errors
    ///
    /// As for [`TypedData::encode_message_data`].
    pub fn message_hash(&self) -> Result<[u8; 32]> {
        let mut budget = Budget::default();
        self.hash_struct(&self.primary_type, &self.message, 0, &mut budget)
    }

    /// `keccak256(0x19 ‖ 0x01 ‖ domainSeparator ‖ hashStruct(message))`.
    ///
    /// # Errors
    ///
    /// As for [`TypedData::encode_message_data`];
    /// [`CryptoError::Unsupported`] when the primary type is
    /// `EIP712Domain`.
    pub fn signing_digest(&self) -> Result<[u8; 32]> {
        if self.primary_type == DOMAIN_TYPE {
            return Err(CryptoError::unsupported(
                "EIP-712 digest with EIP712Domain as the primary type",
            ));
        }
        let mut data = Vec::with_capacity(66);
        data.extend_from_slice(&[0x19, 0x01]);
        data.extend_from_slice(&self.domain_separator()?);
        data.extend_from_slice(&self.message_hash()?);
        Ok(keccak256(&data).into_bytes())
    }

    fn hash_struct(
        &self,
        name: &str,
        value: &Value,
        depth: usize,
        budget: &mut Budget,
    ) -> Result<[u8; 32]> {
        Ok(keccak256(&self.encode_struct_data(name, value, depth, budget)?).into_bytes())
    }

    fn encode_struct_data(
        &self,
        name: &str,
        value: &Value,
        depth: usize,
        budget: &mut Budget,
    ) -> Result<Vec<u8>> {
        if depth > MAX_TYPED_DATA_DEPTH {
            return Err(CryptoError::limit("EIP-712 nesting depth"));
        }
        let obj = value
            .as_object()
            .ok_or_else(|| malformed(format!("value of struct {name:?} is not an object")))?;
        let members = self.members(name)?;
        if obj.len() != members.len() {
            return Err(malformed(format!(
                "value of {name:?} has {} members, the type declares {}",
                obj.len(),
                members.len()
            )));
        }
        let mut out = Vec::with_capacity(32 * (members.len() + 1));
        out.extend_from_slice(&self.type_hash(name)?);
        for m in members {
            let v = field(obj, &m.name)?;
            out.extend_from_slice(&self.encode_value(
                &m.ty.base,
                &m.ty.dims,
                v,
                depth + 1,
                budget,
            )?);
        }
        Ok(out)
    }

    /// The 32-byte encoding of one member value of type `base` with array
    /// dimensions `dims` (innermost first).
    fn encode_value(
        &self,
        base: &Base,
        dims: &[Option<usize>],
        value: &Value,
        depth: usize,
        budget: &mut Budget,
    ) -> Result<[u8; 32]> {
        budget.spend()?;
        if depth > MAX_TYPED_DATA_DEPTH {
            return Err(CryptoError::limit("EIP-712 nesting depth"));
        }
        if let Some((outer, inner)) = dims.split_last() {
            let items = value
                .as_array()
                .ok_or_else(|| malformed("array value is not a JSON array"))?;
            if let Some(n) = outer
                && items.len() != *n
            {
                return Err(malformed(format!(
                    "fixed array of {n} elements has {}",
                    items.len()
                )));
            }
            let mut concat = Vec::with_capacity(32 * items.len());
            for item in items {
                concat.extend_from_slice(&self.encode_value(
                    base,
                    inner,
                    item,
                    depth + 1,
                    budget,
                )?);
            }
            return Ok(keccak256(&concat).into_bytes());
        }
        match base {
            Base::Struct(name) => self.hash_struct(name, value, depth, budget),
            Base::Bool => match value {
                Value::Bool(b) => {
                    let mut w = [0u8; 32];
                    w[31] = u8::from(*b);
                    Ok(w)
                }
                _ => Err(malformed("bool value is not a JSON boolean")),
            },
            Base::Address => {
                let text = value
                    .as_str()
                    .ok_or_else(|| malformed("address value is not a string"))?;
                let addr: EthereumAddress = text.parse()?;
                let mut w = [0u8; 32];
                w[12..].copy_from_slice(addr.as_bytes());
                Ok(w)
            }
            Base::String => {
                let text = value
                    .as_str()
                    .ok_or_else(|| malformed("string value is not a JSON string"))?;
                Ok(keccak256(text.as_bytes()).into_bytes())
            }
            Base::Bytes => Ok(keccak256(&hex_value(value)?).into_bytes()),
            Base::FixedBytes(n) => {
                let bytes = hex_value(value)?;
                if bytes.len() != usize::from(*n) {
                    return Err(malformed(format!(
                        "bytes{n} value has {} bytes",
                        bytes.len()
                    )));
                }
                let mut w = [0u8; 32];
                w[..bytes.len()].copy_from_slice(&bytes);
                Ok(w)
            }
            Base::Uint(bits) => encode_integer(value, *bits, false),
            Base::Int(bits) => encode_integer(value, *bits, true),
        }
    }
}

/// Counts encoded values so that hostile input cannot force unbounded work.
#[derive(Default)]
struct Budget {
    used: usize,
}

impl Budget {
    fn spend(&mut self) -> Result<()> {
        self.used += 1;
        if self.used > MAX_TYPED_DATA_VALUES {
            Err(CryptoError::limit("EIP-712 value count"))
        } else {
            Ok(())
        }
    }
}

/// Decodes a `0x`-prefixed hex string (either case, even length).
fn hex_value(value: &Value) -> Result<Vec<u8>> {
    let text = value
        .as_str()
        .ok_or_else(|| malformed("bytes value is not a string"))?;
    let digits = text
        .strip_prefix("0x")
        .ok_or_else(|| malformed("bytes value lacks the 0x prefix"))?;
    crate::encoding::hex_decode(&digits.to_ascii_lowercase())
}

/// Encodes an integer of `bits` bits, signed or not, as a sign-extended
/// 32-byte big-endian word after a range check.
fn encode_integer(value: &Value, bits: u16, signed: bool) -> Result<[u8; 32]> {
    let n: BigInt = match value {
        Value::Number(num) => {
            if let Some(u) = num.as_u64() {
                BigInt::from(u)
            } else if let Some(i) = num.as_i64() {
                BigInt::from(i)
            } else {
                return Err(malformed("integer value is not an integer"));
            }
        }
        Value::String(text) => parse_integer_text(text)?,
        _ => return Err(malformed("integer value is not a number or string")),
    };
    let (lo, hi) = if signed {
        let half = BigInt::from(1u8) << (usize::from(bits) - 1);
        (-half.clone(), half)
    } else {
        (BigInt::from(0u8), BigInt::from(1u8) << usize::from(bits))
    };
    if n < lo || n >= hi {
        return Err(malformed(format!(
            "integer out of range for {}int{bits}",
            if signed { "" } else { "u" }
        )));
    }
    // Two's complement over 256 bits.
    let modulus = BigInt::from(1u8) << 256usize;
    let wrapped = if n.sign() == Sign::Minus {
        modulus + n
    } else {
        n
    };
    let (_, bytes) = wrapped.to_bytes_be();
    if bytes.len() > 32 {
        return Err(CryptoError::Internal {
            context: "EIP-712 integer encoding",
        });
    }
    let mut w = [0u8; 32];
    w[32 - bytes.len()..].copy_from_slice(&bytes);
    Ok(w)
}

/// Parses `-?[0-9]+` (no leading zeros except `0`) or `0x[0-9a-fA-F]+`.
fn parse_integer_text(text: &str) -> Result<BigInt> {
    if text.len() > 80 {
        return Err(malformed("integer text too long"));
    }
    if let Some(hex) = text.strip_prefix("0x") {
        if hex.is_empty() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(malformed("bad hex integer"));
        }
        return BigInt::parse_bytes(hex.as_bytes(), 16).ok_or_else(|| malformed("bad hex integer"));
    }
    let digits = text.strip_prefix('-').unwrap_or(text);
    if digits.is_empty()
        || !digits.bytes().all(|b| b.is_ascii_digit())
        || (digits.len() > 1 && digits.starts_with('0'))
    {
        return Err(malformed("bad decimal integer"));
    }
    BigInt::parse_bytes(text.as_bytes(), 10).ok_or_else(|| malformed("bad decimal integer"))
}
