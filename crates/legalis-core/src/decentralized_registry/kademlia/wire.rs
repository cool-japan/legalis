//! Binary wire format of the Kademlia messages (version 1).
//!
//! ```text
//! message  = "LGK" version:u8 kind:u8 request:u64be sender-addr body
//! addr     = 0x00                      (none)
//!          | 0x04 ipv4:4 port:u16be
//!          | 0x06 ipv6:16 port:u16be
//! contact  = name-len:u8 name addr     (1..=255 bytes of UTF-8)
//! contacts = count:u16be contact*      (count <= MAX_CONTACTS_PER_MESSAGE)
//! cid      = len:u16be text            (len <= MAX_CID_TEXT, a statute CID)
//! body     = PING: empty | PONG: empty
//!          | FIND_NODE: target:32 | NODES: contacts
//!          | GET_PROVIDERS: cid | PROVIDERS: providers:contacts closer:contacts
//!          | ADD_PROVIDER: cid | ADD_PROVIDER_ACK: accepted:u8 (0 or 1)
//! ```
//!
//! Identifiers are never sent: a receiver derives each contact's key from
//! its name. Decoding checks every length against the remaining input
//! and the bounds above, rejects trailing bytes, and never panics
//! (property-tested over mutated valid messages).

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use super::key::KadKey;
use super::routing::Contact;
use crate::decentralized_registry::ContentId;
use crate::transport::PeerId;

/// Magic bytes of the Kademlia protocol.
pub const MAGIC: &[u8; 3] = b"LGK";
/// The wire version written and read.
pub const WIRE_VERSION: u8 = 1;
/// Most contacts in one list of a message.
pub const MAX_CONTACTS_PER_MESSAGE: usize = 64;
/// Longest CID text accepted.
pub const MAX_CID_TEXT: usize = 128;

const PING: u8 = 1;
const PONG: u8 = 2;
const FIND_NODE: u8 = 3;
const NODES: u8 = 4;
const GET_PROVIDERS: u8 = 5;
const PROVIDERS: u8 = 6;
const ADD_PROVIDER: u8 = 7;
const ADD_PROVIDER_ACK: u8 = 8;

/// The body of a Kademlia message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Body {
    Ping,
    Pong,
    FindNode(KadKey),
    Nodes(Vec<Contact>),
    GetProviders(ContentId),
    Providers {
        providers: Vec<Contact>,
        closer: Vec<Contact>,
    },
    AddProvider(ContentId),
    AddProviderAck(bool),
}

impl Body {
    pub(crate) fn is_request(&self) -> bool {
        matches!(
            self,
            Self::Ping | Self::FindNode(_) | Self::GetProviders(_) | Self::AddProvider(_)
        )
    }
}

/// A Kademlia message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Message {
    pub(crate) request: u64,
    /// The address the sender announces for itself.
    pub(crate) sender_address: Option<SocketAddr>,
    pub(crate) body: Body,
}

fn put_addr(out: &mut Vec<u8>, addr: Option<SocketAddr>) {
    match addr {
        None => out.push(0),
        Some(SocketAddr::V4(a)) => {
            out.push(4);
            out.extend_from_slice(&a.ip().octets());
            out.extend_from_slice(&a.port().to_be_bytes());
        }
        Some(SocketAddr::V6(a)) => {
            out.push(6);
            out.extend_from_slice(&a.ip().octets());
            out.extend_from_slice(&a.port().to_be_bytes());
        }
    }
}

fn put_contacts(out: &mut Vec<u8>, contacts: &[Contact]) {
    let contacts = &contacts[..contacts.len().min(MAX_CONTACTS_PER_MESSAGE)];
    // At most MAX_CONTACTS_PER_MESSAGE, which fits a u16.
    out.extend_from_slice(&(contacts.len() as u16).to_be_bytes());
    for c in contacts {
        let name = c.peer.as_str().as_bytes();
        // PeerId names are 1..=255 bytes.
        out.push(name.len() as u8);
        out.extend_from_slice(name);
        put_addr(out, c.address);
    }
}

fn put_cid(out: &mut Vec<u8>, cid: &ContentId) {
    let text = cid.as_str().as_bytes();
    let text = &text[..text.len().min(MAX_CID_TEXT)];
    out.extend_from_slice(&(text.len() as u16).to_be_bytes());
    out.extend_from_slice(text);
}

impl Message {
    pub(crate) fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(64);
        out.extend_from_slice(MAGIC);
        out.push(WIRE_VERSION);
        let kind = match &self.body {
            Body::Ping => PING,
            Body::Pong => PONG,
            Body::FindNode(_) => FIND_NODE,
            Body::Nodes(_) => NODES,
            Body::GetProviders(_) => GET_PROVIDERS,
            Body::Providers { .. } => PROVIDERS,
            Body::AddProvider(_) => ADD_PROVIDER,
            Body::AddProviderAck(_) => ADD_PROVIDER_ACK,
        };
        out.push(kind);
        out.extend_from_slice(&self.request.to_be_bytes());
        put_addr(&mut out, self.sender_address);
        match &self.body {
            Body::Ping | Body::Pong => {}
            Body::FindNode(target) => out.extend_from_slice(target.as_bytes()),
            Body::Nodes(contacts) => put_contacts(&mut out, contacts),
            Body::GetProviders(cid) | Body::AddProvider(cid) => put_cid(&mut out, cid),
            Body::Providers { providers, closer } => {
                put_contacts(&mut out, providers);
                put_contacts(&mut out, closer);
            }
            Body::AddProviderAck(accepted) => out.push(u8::from(*accepted)),
        }
        out
    }

    pub(crate) fn decode(bytes: &[u8]) -> Result<Self, String> {
        let mut r = Reader { bytes, pos: 0 };
        if r.take(3)? != MAGIC {
            return Err("not a Kademlia message".to_string());
        }
        let version = r.u8()?;
        if version != WIRE_VERSION {
            return Err(format!("unsupported Kademlia wire version {version}"));
        }
        let kind = r.u8()?;
        let request = r.u64()?;
        let sender_address = r.addr()?;
        let body = match kind {
            PING => Body::Ping,
            PONG => Body::Pong,
            FIND_NODE => {
                let mut key = [0u8; 32];
                key.copy_from_slice(r.take(32)?);
                Body::FindNode(KadKey::from_bytes(key))
            }
            NODES => Body::Nodes(r.contacts()?),
            GET_PROVIDERS => Body::GetProviders(r.cid()?),
            PROVIDERS => Body::Providers {
                providers: r.contacts()?,
                closer: r.contacts()?,
            },
            ADD_PROVIDER => Body::AddProvider(r.cid()?),
            ADD_PROVIDER_ACK => Body::AddProviderAck(match r.u8()? {
                0 => false,
                1 => true,
                other => return Err(format!("acknowledgement flag {other}")),
            }),
            other => return Err(format!("unknown Kademlia message kind {other}")),
        };
        if r.pos != bytes.len() {
            return Err("trailing bytes".to_string());
        }
        Ok(Self {
            request,
            sender_address,
            body,
        })
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self
            .pos
            .checked_add(n)
            .filter(|end| *end <= self.bytes.len())
            .ok_or_else(|| "truncated message".to_string())?;
        let slice = &self.bytes[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, String> {
        let b = self.take(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }

    fn u64(&mut self) -> Result<u64, String> {
        let mut b = [0u8; 8];
        b.copy_from_slice(self.take(8)?);
        Ok(u64::from_be_bytes(b))
    }

    fn addr(&mut self) -> Result<Option<SocketAddr>, String> {
        match self.u8()? {
            0 => Ok(None),
            4 => {
                let mut ip = [0u8; 4];
                ip.copy_from_slice(self.take(4)?);
                let port = self.u16()?;
                Ok(Some(SocketAddr::new(IpAddr::V4(Ipv4Addr::from(ip)), port)))
            }
            6 => {
                let mut ip = [0u8; 16];
                ip.copy_from_slice(self.take(16)?);
                let port = self.u16()?;
                Ok(Some(SocketAddr::new(IpAddr::V6(Ipv6Addr::from(ip)), port)))
            }
            other => Err(format!("address tag {other}")),
        }
    }

    fn contacts(&mut self) -> Result<Vec<Contact>, String> {
        let count = usize::from(self.u16()?);
        if count > MAX_CONTACTS_PER_MESSAGE {
            return Err(format!(
                "{count} contacts exceed {MAX_CONTACTS_PER_MESSAGE}"
            ));
        }
        let mut contacts = Vec::with_capacity(count);
        for _ in 0..count {
            let len = usize::from(self.u8()?);
            let name = std::str::from_utf8(self.take(len)?)
                .map_err(|_| "contact name is not UTF-8".to_string())?;
            let peer = PeerId::new(name).map_err(|e| e.to_string())?;
            let address = self.addr()?;
            contacts.push(Contact::new(peer, address));
        }
        Ok(contacts)
    }

    fn cid(&mut self) -> Result<ContentId, String> {
        let len = usize::from(self.u16()?);
        if len > MAX_CID_TEXT {
            return Err("CID text too long".to_string());
        }
        let text =
            std::str::from_utf8(self.take(len)?).map_err(|_| "CID is not UTF-8".to_string())?;
        ContentId::parse(text).map_err(|e| e.to_string())
    }
}
