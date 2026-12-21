//! A strict `serde::Serializer` that builds a `serde_json::Value`.
//!
//! `serde_json::to_value` silently turns NaN and infinities into `null` and
//! accepts integers that no IEEE 754 double can hold. Content hashes must not
//! be computed over silently altered data, so this serializer rejects both,
//! and also rejects duplicate object keys and non-string map keys that have
//! no JSON spelling.

use std::fmt;

use serde::ser::{self, Serialize};
use serde_json::{Map, Number, Value};

use super::number::{inexact_integer, integer_text_if_exact};
use crate::error::CryptoError;

/// Error type for the serializer; converts into [`CryptoError`].
#[derive(Debug)]
pub(crate) struct SerError(pub(crate) CryptoError);

impl fmt::Display for SerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl std::error::Error for SerError {}

impl ser::Error for SerError {
    fn custom<T: fmt::Display>(msg: T) -> Self {
        SerError(CryptoError::malformed(
            "canonical JSON",
            format!("serialization failed: {msg}"),
        ))
    }
}

fn bad(reason: &'static str) -> SerError {
    SerError(CryptoError::malformed("canonical JSON", reason))
}

fn int_value(v: i128) -> Result<Value, SerError> {
    if integer_text_if_exact(v).is_none() {
        return Err(SerError(inexact_integer()));
    }
    if let Ok(n) = i64::try_from(v) {
        return Ok(Value::Number(Number::from(n)));
    }
    if let Ok(n) = u64::try_from(v) {
        return Ok(Value::Number(Number::from(n)));
    }
    // Beyond 64 bits but exactly a double's JCS text (e.g. 10^20).
    float_value(v as f64)
}

fn float_value(v: f64) -> Result<Value, SerError> {
    Number::from_f64(v)
        .map(Value::Number)
        .ok_or_else(|| bad("NaN and Infinity are not representable in JSON (RFC 8785 §3.2.2.3)"))
}

fn insert_unique(map: &mut Map<String, Value>, key: String, value: Value) -> Result<(), SerError> {
    if map.insert(key, value).is_some() {
        return Err(bad("duplicate object key"));
    }
    Ok(())
}

/// Serializes `value` strictly into a `serde_json::Value`.
pub(crate) fn to_value<T: Serialize + ?Sized>(value: &T) -> Result<Value, CryptoError> {
    value.serialize(ValueSerializer).map_err(|e| e.0)
}

pub(crate) struct ValueSerializer;

impl ser::Serializer for ValueSerializer {
    type Ok = Value;
    type Error = SerError;
    type SerializeSeq = SeqBuilder;
    type SerializeTuple = SeqBuilder;
    type SerializeTupleStruct = SeqBuilder;
    type SerializeTupleVariant = VariantSeqBuilder;
    type SerializeMap = MapBuilder;
    type SerializeStruct = MapBuilder;
    type SerializeStructVariant = VariantMapBuilder;

    fn serialize_bool(self, v: bool) -> Result<Value, SerError> {
        Ok(Value::Bool(v))
    }
    fn serialize_i8(self, v: i8) -> Result<Value, SerError> {
        int_value(i128::from(v))
    }
    fn serialize_i16(self, v: i16) -> Result<Value, SerError> {
        int_value(i128::from(v))
    }
    fn serialize_i32(self, v: i32) -> Result<Value, SerError> {
        int_value(i128::from(v))
    }
    fn serialize_i64(self, v: i64) -> Result<Value, SerError> {
        int_value(i128::from(v))
    }
    fn serialize_i128(self, v: i128) -> Result<Value, SerError> {
        int_value(v)
    }
    fn serialize_u8(self, v: u8) -> Result<Value, SerError> {
        int_value(i128::from(v))
    }
    fn serialize_u16(self, v: u16) -> Result<Value, SerError> {
        int_value(i128::from(v))
    }
    fn serialize_u32(self, v: u32) -> Result<Value, SerError> {
        int_value(i128::from(v))
    }
    fn serialize_u64(self, v: u64) -> Result<Value, SerError> {
        int_value(i128::from(v))
    }
    fn serialize_u128(self, v: u128) -> Result<Value, SerError> {
        let v = i128::try_from(v).map_err(|_| bad("integer out of range"))?;
        int_value(v)
    }
    fn serialize_f32(self, v: f32) -> Result<Value, SerError> {
        // JCS numbers are doubles; the f32 is widened exactly.
        float_value(f64::from(v))
    }
    fn serialize_f64(self, v: f64) -> Result<Value, SerError> {
        float_value(v)
    }
    fn serialize_char(self, v: char) -> Result<Value, SerError> {
        Ok(Value::String(v.to_string()))
    }
    fn serialize_str(self, v: &str) -> Result<Value, SerError> {
        Ok(Value::String(v.to_owned()))
    }
    fn serialize_bytes(self, v: &[u8]) -> Result<Value, SerError> {
        Ok(Value::Array(
            v.iter().map(|b| Value::Number(Number::from(*b))).collect(),
        ))
    }
    fn serialize_none(self) -> Result<Value, SerError> {
        Ok(Value::Null)
    }
    fn serialize_some<T: Serialize + ?Sized>(self, value: &T) -> Result<Value, SerError> {
        value.serialize(self)
    }
    fn serialize_unit(self) -> Result<Value, SerError> {
        Ok(Value::Null)
    }
    fn serialize_unit_struct(self, _name: &'static str) -> Result<Value, SerError> {
        Ok(Value::Null)
    }
    fn serialize_unit_variant(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
    ) -> Result<Value, SerError> {
        Ok(Value::String(variant.to_owned()))
    }
    fn serialize_newtype_struct<T: Serialize + ?Sized>(
        self,
        _name: &'static str,
        value: &T,
    ) -> Result<Value, SerError> {
        value.serialize(self)
    }
    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
        value: &T,
    ) -> Result<Value, SerError> {
        let mut map = Map::new();
        map.insert(variant.to_owned(), value.serialize(ValueSerializer)?);
        Ok(Value::Object(map))
    }
    fn serialize_seq(self, len: Option<usize>) -> Result<SeqBuilder, SerError> {
        Ok(SeqBuilder {
            items: Vec::with_capacity(len.unwrap_or(0)),
        })
    }
    fn serialize_tuple(self, len: usize) -> Result<SeqBuilder, SerError> {
        self.serialize_seq(Some(len))
    }
    fn serialize_tuple_struct(
        self,
        _name: &'static str,
        len: usize,
    ) -> Result<SeqBuilder, SerError> {
        self.serialize_seq(Some(len))
    }
    fn serialize_tuple_variant(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
        len: usize,
    ) -> Result<VariantSeqBuilder, SerError> {
        Ok(VariantSeqBuilder {
            variant,
            items: Vec::with_capacity(len),
        })
    }
    fn serialize_map(self, _len: Option<usize>) -> Result<MapBuilder, SerError> {
        Ok(MapBuilder {
            map: Map::new(),
            pending_key: None,
            token: Token::None,
        })
    }
    fn serialize_struct(self, name: &'static str, len: usize) -> Result<MapBuilder, SerError> {
        let mut builder = self.serialize_map(Some(len))?;
        builder.token = Token::from_struct_name(name);
        Ok(builder)
    }
    fn serialize_struct_variant(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
        _len: usize,
    ) -> Result<VariantMapBuilder, SerError> {
        Ok(VariantMapBuilder {
            variant,
            map: Map::new(),
        })
    }
}

pub(crate) struct SeqBuilder {
    items: Vec<Value>,
}

impl ser::SerializeSeq for SeqBuilder {
    type Ok = Value;
    type Error = SerError;
    fn serialize_element<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), SerError> {
        self.items.push(value.serialize(ValueSerializer)?);
        Ok(())
    }
    fn end(self) -> Result<Value, SerError> {
        Ok(Value::Array(self.items))
    }
}

impl ser::SerializeTuple for SeqBuilder {
    type Ok = Value;
    type Error = SerError;
    fn serialize_element<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), SerError> {
        ser::SerializeSeq::serialize_element(self, value)
    }
    fn end(self) -> Result<Value, SerError> {
        ser::SerializeSeq::end(self)
    }
}

impl ser::SerializeTupleStruct for SeqBuilder {
    type Ok = Value;
    type Error = SerError;
    fn serialize_field<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), SerError> {
        ser::SerializeSeq::serialize_element(self, value)
    }
    fn end(self) -> Result<Value, SerError> {
        ser::SerializeSeq::end(self)
    }
}

pub(crate) struct VariantSeqBuilder {
    variant: &'static str,
    items: Vec<Value>,
}

impl ser::SerializeTupleVariant for VariantSeqBuilder {
    type Ok = Value;
    type Error = SerError;
    fn serialize_field<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), SerError> {
        self.items.push(value.serialize(ValueSerializer)?);
        Ok(())
    }
    fn end(self) -> Result<Value, SerError> {
        let mut map = Map::new();
        map.insert(self.variant.to_owned(), Value::Array(self.items));
        Ok(Value::Object(map))
    }
}

/// serde_json's private struct names: `Box<RawValue>` (feature
/// `raw_value`, enabled in this workspace) and arbitrary-precision numbers
/// (feature `arbitrary_precision`) serialise as one-field structs with these
/// names. Treating them as ordinary structs would produce a wrong object, so
/// their JSON text is parsed instead.
const RAW_VALUE_TOKEN: &str = "$serde_json::private::RawValue";
const NUMBER_TOKEN: &str = "$serde_json::private::Number";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Token {
    None,
    RawValue,
    Number,
}

impl Token {
    fn from_struct_name(name: &str) -> Self {
        match name {
            RAW_VALUE_TOKEN => Token::RawValue,
            NUMBER_TOKEN => Token::Number,
            _ => Token::None,
        }
    }
}

pub(crate) struct MapBuilder {
    map: Map<String, Value>,
    pending_key: Option<String>,
    token: Token,
}

/// Parses the JSON text carried by a serde_json private token.
fn token_value(token: Token, value: Value) -> Result<Value, SerError> {
    let Value::String(text) = value else {
        return Err(bad("serde_json private token without JSON text"));
    };
    // The strict parser: raw JSON text must not smuggle in a duplicate
    // member or an integer that would be rounded.
    let parsed = super::parse_strict(&text).map_err(SerError)?;
    if token == Token::Number && !parsed.is_number() {
        return Err(bad("serde_json number token that is not a number"));
    }
    Ok(parsed)
}

impl ser::SerializeMap for MapBuilder {
    type Ok = Value;
    type Error = SerError;
    fn serialize_key<T: Serialize + ?Sized>(&mut self, key: &T) -> Result<(), SerError> {
        self.pending_key = Some(key.serialize(KeySerializer)?);
        Ok(())
    }
    fn serialize_value<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), SerError> {
        let key = self
            .pending_key
            .take()
            .ok_or_else(|| bad("map value without a key"))?;
        let value = value.serialize(ValueSerializer)?;
        insert_unique(&mut self.map, key, value)
    }
    fn end(self) -> Result<Value, SerError> {
        if self.pending_key.is_some() {
            return Err(bad("map key without a value"));
        }
        Ok(Value::Object(self.map))
    }
}

impl ser::SerializeStruct for MapBuilder {
    type Ok = Value;
    type Error = SerError;
    fn serialize_field<T: Serialize + ?Sized>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), SerError> {
        let value = value.serialize(ValueSerializer)?;
        insert_unique(&mut self.map, key.to_owned(), value)
    }
    fn end(self) -> Result<Value, SerError> {
        if self.token == Token::None {
            return Ok(Value::Object(self.map));
        }
        let mut fields = self.map.into_iter();
        match (fields.next(), fields.next()) {
            (Some((_, inner)), None) => token_value(self.token, inner),
            _ => Err(bad("malformed serde_json private token")),
        }
    }
}

pub(crate) struct VariantMapBuilder {
    variant: &'static str,
    map: Map<String, Value>,
}

impl ser::SerializeStructVariant for VariantMapBuilder {
    type Ok = Value;
    type Error = SerError;
    fn serialize_field<T: Serialize + ?Sized>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), SerError> {
        let value = value.serialize(ValueSerializer)?;
        insert_unique(&mut self.map, key.to_owned(), value)
    }
    fn end(self) -> Result<Value, SerError> {
        let mut outer = Map::new();
        outer.insert(self.variant.to_owned(), Value::Object(self.map));
        Ok(Value::Object(outer))
    }
}

/// Serializes map keys. Strings and chars are used as-is; integers and
/// booleans get their decimal / literal spelling, as `serde_json` does.
/// Anything else (floats, sequences, maps, `None`, unit) has no unambiguous
/// JSON key spelling and is rejected.
struct KeySerializer;

fn key_err() -> SerError {
    bad("object keys must be strings, chars, integers or booleans")
}

impl ser::Serializer for KeySerializer {
    type Ok = String;
    type Error = SerError;
    type SerializeSeq = ser::Impossible<String, SerError>;
    type SerializeTuple = ser::Impossible<String, SerError>;
    type SerializeTupleStruct = ser::Impossible<String, SerError>;
    type SerializeTupleVariant = ser::Impossible<String, SerError>;
    type SerializeMap = ser::Impossible<String, SerError>;
    type SerializeStruct = ser::Impossible<String, SerError>;
    type SerializeStructVariant = ser::Impossible<String, SerError>;

    fn serialize_bool(self, v: bool) -> Result<String, SerError> {
        Ok(v.to_string())
    }
    fn serialize_i8(self, v: i8) -> Result<String, SerError> {
        Ok(v.to_string())
    }
    fn serialize_i16(self, v: i16) -> Result<String, SerError> {
        Ok(v.to_string())
    }
    fn serialize_i32(self, v: i32) -> Result<String, SerError> {
        Ok(v.to_string())
    }
    fn serialize_i64(self, v: i64) -> Result<String, SerError> {
        Ok(v.to_string())
    }
    fn serialize_i128(self, v: i128) -> Result<String, SerError> {
        Ok(v.to_string())
    }
    fn serialize_u8(self, v: u8) -> Result<String, SerError> {
        Ok(v.to_string())
    }
    fn serialize_u16(self, v: u16) -> Result<String, SerError> {
        Ok(v.to_string())
    }
    fn serialize_u32(self, v: u32) -> Result<String, SerError> {
        Ok(v.to_string())
    }
    fn serialize_u64(self, v: u64) -> Result<String, SerError> {
        Ok(v.to_string())
    }
    fn serialize_u128(self, v: u128) -> Result<String, SerError> {
        Ok(v.to_string())
    }
    fn serialize_f32(self, _v: f32) -> Result<String, SerError> {
        Err(key_err())
    }
    fn serialize_f64(self, _v: f64) -> Result<String, SerError> {
        Err(key_err())
    }
    fn serialize_char(self, v: char) -> Result<String, SerError> {
        Ok(v.to_string())
    }
    fn serialize_str(self, v: &str) -> Result<String, SerError> {
        Ok(v.to_owned())
    }
    fn serialize_bytes(self, _v: &[u8]) -> Result<String, SerError> {
        Err(key_err())
    }
    fn serialize_none(self) -> Result<String, SerError> {
        Err(key_err())
    }
    fn serialize_some<T: Serialize + ?Sized>(self, _value: &T) -> Result<String, SerError> {
        Err(key_err())
    }
    fn serialize_unit(self) -> Result<String, SerError> {
        Err(key_err())
    }
    fn serialize_unit_struct(self, _name: &'static str) -> Result<String, SerError> {
        Err(key_err())
    }
    fn serialize_unit_variant(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
    ) -> Result<String, SerError> {
        Ok(variant.to_owned())
    }
    fn serialize_newtype_struct<T: Serialize + ?Sized>(
        self,
        _name: &'static str,
        value: &T,
    ) -> Result<String, SerError> {
        value.serialize(self)
    }
    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _name: &'static str,
        _index: u32,
        _variant: &'static str,
        _value: &T,
    ) -> Result<String, SerError> {
        Err(key_err())
    }
    fn serialize_seq(self, _len: Option<usize>) -> Result<Self::SerializeSeq, SerError> {
        Err(key_err())
    }
    fn serialize_tuple(self, _len: usize) -> Result<Self::SerializeTuple, SerError> {
        Err(key_err())
    }
    fn serialize_tuple_struct(
        self,
        _name: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeTupleStruct, SerError> {
        Err(key_err())
    }
    fn serialize_tuple_variant(
        self,
        _name: &'static str,
        _index: u32,
        _variant: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeTupleVariant, SerError> {
        Err(key_err())
    }
    fn serialize_map(self, _len: Option<usize>) -> Result<Self::SerializeMap, SerError> {
        Err(key_err())
    }
    fn serialize_struct(
        self,
        _name: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeStruct, SerError> {
        Err(key_err())
    }
    fn serialize_struct_variant(
        self,
        _name: &'static str,
        _index: u32,
        _variant: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeStructVariant, SerError> {
        Err(key_err())
    }
}
