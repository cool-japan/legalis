//! MQTT 5.0 properties (section 2.2.2), encoded and decoded strictly:
//! every property at most once except User Property and Subscription
//! Identifier, and only the types the specification defines.

use super::{Reader, write_binary, write_string, write_varint};

/// The properties this client reads or writes. Unknown identifiers are a
/// protocol error (the specification defines no extension mechanism).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Properties {
    pub(crate) payload_format_utf8: Option<bool>,
    pub(crate) message_expiry: Option<u32>,
    pub(crate) content_type: Option<String>,
    pub(crate) response_topic: Option<String>,
    pub(crate) correlation_data: Option<Vec<u8>>,
    pub(crate) subscription_ids: Vec<u32>,
    pub(crate) session_expiry: Option<u32>,
    pub(crate) assigned_client_id: Option<String>,
    pub(crate) server_keep_alive: Option<u16>,
    pub(crate) authentication_method: Option<String>,
    pub(crate) authentication_data: Option<Vec<u8>>,
    pub(crate) request_problem_information: Option<bool>,
    pub(crate) will_delay: Option<u32>,
    pub(crate) request_response_information: Option<bool>,
    pub(crate) response_information: Option<String>,
    pub(crate) server_reference: Option<String>,
    pub(crate) reason_string: Option<String>,
    pub(crate) receive_maximum: Option<u16>,
    pub(crate) topic_alias_maximum: Option<u16>,
    pub(crate) topic_alias: Option<u16>,
    pub(crate) maximum_qos: Option<u8>,
    pub(crate) retain_available: Option<bool>,
    pub(crate) user: Vec<(String, String)>,
    pub(crate) maximum_packet_size: Option<u32>,
    pub(crate) wildcard_available: Option<bool>,
    pub(crate) subscription_ids_available: Option<bool>,
    pub(crate) shared_available: Option<bool>,
}

fn flag(r: &mut Reader<'_>, what: &str) -> Result<bool, String> {
    match r.u8()? {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(format!("{what} must be 0 or 1")),
    }
}

fn once<T>(slot: &mut Option<T>, value: T, id: u8) -> Result<(), String> {
    if slot.is_some() {
        return Err(format!("property 0x{id:02x} appears twice"));
    }
    *slot = Some(value);
    Ok(())
}

impl Properties {
    /// Decode a property block (its length first).
    pub(crate) fn decode(r: &mut Reader<'_>) -> Result<Self, String> {
        let length = r.varint()?;
        let length = usize::try_from(length).map_err(|_| "property length overflows")?;
        let mut block = r.sub(length)?;
        let mut p = Self::default();
        while !block.is_empty() {
            let id = block.varint()?;
            let id = u8::try_from(id).map_err(|_| format!("unknown property 0x{id:x}"))?;
            let b = &mut block;
            match id {
                0x01 => once(&mut p.payload_format_utf8, flag(b, "payload format")?, id)?,
                0x02 => once(&mut p.message_expiry, b.u32()?, id)?,
                0x03 => once(&mut p.content_type, b.string()?, id)?,
                0x08 => once(&mut p.response_topic, b.string()?, id)?,
                0x09 => once(&mut p.correlation_data, b.binary()?, id)?,
                0x0B => {
                    let v = b.varint()?;
                    if v == 0 {
                        return Err("subscription identifier 0".into());
                    }
                    p.subscription_ids.push(v);
                }
                0x11 => once(&mut p.session_expiry, b.u32()?, id)?,
                0x12 => once(&mut p.assigned_client_id, b.string()?, id)?,
                0x13 => once(&mut p.server_keep_alive, b.u16()?, id)?,
                0x15 => once(&mut p.authentication_method, b.string()?, id)?,
                0x16 => once(&mut p.authentication_data, b.binary()?, id)?,
                0x17 => once(
                    &mut p.request_problem_information,
                    flag(b, "request problem information")?,
                    id,
                )?,
                0x18 => once(&mut p.will_delay, b.u32()?, id)?,
                0x19 => once(
                    &mut p.request_response_information,
                    flag(b, "request response information")?,
                    id,
                )?,
                0x1A => once(&mut p.response_information, b.string()?, id)?,
                0x1C => once(&mut p.server_reference, b.string()?, id)?,
                0x1F => once(&mut p.reason_string, b.string()?, id)?,
                0x21 => {
                    let v = b.u16()?;
                    if v == 0 {
                        return Err("receive maximum 0".into());
                    }
                    once(&mut p.receive_maximum, v, id)?;
                }
                0x22 => once(&mut p.topic_alias_maximum, b.u16()?, id)?,
                0x23 => once(&mut p.topic_alias, b.u16()?, id)?,
                0x24 => {
                    let v = b.u8()?;
                    if v > 1 {
                        return Err("maximum QoS must be 0 or 1".into());
                    }
                    once(&mut p.maximum_qos, v, id)?;
                }
                0x25 => once(&mut p.retain_available, flag(b, "retain available")?, id)?,
                0x26 => {
                    let key = b.string()?;
                    let value = b.string()?;
                    p.user.push((key, value));
                }
                0x27 => {
                    let v = b.u32()?;
                    if v == 0 {
                        return Err("maximum packet size 0".into());
                    }
                    once(&mut p.maximum_packet_size, v, id)?;
                }
                0x28 => once(
                    &mut p.wildcard_available,
                    flag(b, "wildcard available")?,
                    id,
                )?,
                0x29 => once(
                    &mut p.subscription_ids_available,
                    flag(b, "subscription identifiers available")?,
                    id,
                )?,
                0x2A => once(
                    &mut p.shared_available,
                    flag(b, "shared subscriptions available")?,
                    id,
                )?,
                other => return Err(format!("unknown property 0x{other:02x}")),
            }
        }
        Ok(p)
    }

    /// Encode with the length prefix.
    pub(crate) fn encode(&self, out: &mut Vec<u8>) {
        let mut b = Vec::new();
        let byte = |b: &mut Vec<u8>, id: u8, v: u8| {
            b.push(id);
            b.push(v);
        };
        if let Some(v) = self.payload_format_utf8 {
            byte(&mut b, 0x01, u8::from(v));
        }
        if let Some(v) = self.message_expiry {
            b.push(0x02);
            b.extend_from_slice(&v.to_be_bytes());
        }
        if let Some(v) = &self.content_type {
            b.push(0x03);
            write_string(&mut b, v);
        }
        if let Some(v) = &self.response_topic {
            b.push(0x08);
            write_string(&mut b, v);
        }
        if let Some(v) = &self.correlation_data {
            b.push(0x09);
            write_binary(&mut b, v);
        }
        for id in &self.subscription_ids {
            b.push(0x0B);
            write_varint(&mut b, *id);
        }
        if let Some(v) = self.session_expiry {
            b.push(0x11);
            b.extend_from_slice(&v.to_be_bytes());
        }
        if let Some(v) = &self.assigned_client_id {
            b.push(0x12);
            write_string(&mut b, v);
        }
        if let Some(v) = self.server_keep_alive {
            b.push(0x13);
            b.extend_from_slice(&v.to_be_bytes());
        }
        if let Some(v) = &self.authentication_method {
            b.push(0x15);
            write_string(&mut b, v);
        }
        if let Some(v) = &self.authentication_data {
            b.push(0x16);
            write_binary(&mut b, v);
        }
        if let Some(v) = self.request_problem_information {
            byte(&mut b, 0x17, u8::from(v));
        }
        if let Some(v) = self.will_delay {
            b.push(0x18);
            b.extend_from_slice(&v.to_be_bytes());
        }
        if let Some(v) = self.request_response_information {
            byte(&mut b, 0x19, u8::from(v));
        }
        if let Some(v) = &self.response_information {
            b.push(0x1A);
            write_string(&mut b, v);
        }
        if let Some(v) = &self.server_reference {
            b.push(0x1C);
            write_string(&mut b, v);
        }
        if let Some(v) = &self.reason_string {
            b.push(0x1F);
            write_string(&mut b, v);
        }
        if let Some(v) = self.receive_maximum {
            b.push(0x21);
            b.extend_from_slice(&v.to_be_bytes());
        }
        if let Some(v) = self.topic_alias_maximum {
            b.push(0x22);
            b.extend_from_slice(&v.to_be_bytes());
        }
        if let Some(v) = self.topic_alias {
            b.push(0x23);
            b.extend_from_slice(&v.to_be_bytes());
        }
        if let Some(v) = self.maximum_qos {
            byte(&mut b, 0x24, v);
        }
        if let Some(v) = self.retain_available {
            byte(&mut b, 0x25, u8::from(v));
        }
        for (k, v) in &self.user {
            b.push(0x26);
            write_string(&mut b, k);
            write_string(&mut b, v);
        }
        if let Some(v) = self.maximum_packet_size {
            b.push(0x27);
            b.extend_from_slice(&v.to_be_bytes());
        }
        if let Some(v) = self.wildcard_available {
            byte(&mut b, 0x28, u8::from(v));
        }
        if let Some(v) = self.subscription_ids_available {
            byte(&mut b, 0x29, u8::from(v));
        }
        if let Some(v) = self.shared_available {
            byte(&mut b, 0x2A, u8::from(v));
        }
        write_varint(out, u32::try_from(b.len()).unwrap_or(u32::MAX));
        out.extend_from_slice(&b);
    }

    /// Whether nothing is set.
    pub(crate) fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn roundtrip_and_strictness() -> Result<(), String> {
        let props = Properties {
            session_expiry: Some(60),
            content_type: Some("text/plain".into()),
            user: vec![("a".into(), "b".into()), ("a".into(), "c".into())],
            subscription_ids: vec![1, 268_435_455],
            ..Properties::default()
        };
        let mut out = Vec::new();
        props.encode(&mut out);
        assert_eq!(Properties::decode(&mut Reader::new(&out))?, props);
        // A property given twice (other than user properties and
        // subscription identifiers) is a protocol error.
        let twice = [10_u8, 0x11, 0, 0, 0, 1, 0x11, 0, 0, 0, 2];
        assert!(Properties::decode(&mut Reader::new(&twice)).is_err());
        // An unknown identifier is a protocol error.
        assert!(Properties::decode(&mut Reader::new(&[1, 0x7E])).is_err());
        // A length running past the end of the packet.
        assert!(Properties::decode(&mut Reader::new(&[9, 0x01])).is_err());
        Ok(())
    }

    proptest! {
        #[test]
        fn arbitrary_bytes_never_panic(data in proptest::collection::vec(any::<u8>(), 0..300)) {
            let _ = Properties::decode(&mut Reader::new(&data));
        }

        #[test]
        fn arbitrary_property_blocks_never_panic(
            ids in proptest::collection::vec(any::<u8>(), 0..8),
            rest in proptest::collection::vec(any::<u8>(), 0..64),
        ) {
            let mut body = Vec::new();
            for id in &ids {
                body.push(*id);
                body.extend_from_slice(&rest[..rest.len().min(4)]);
            }
            body.extend_from_slice(&rest);
            let mut data = Vec::new();
            super::super::write_varint(&mut data, u32::try_from(body.len()).unwrap_or(0));
            data.extend_from_slice(&body);
            let _ = Properties::decode(&mut Reader::new(&data));
        }
    }
}
