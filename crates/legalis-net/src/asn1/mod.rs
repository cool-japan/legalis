//! A bounded BER / DER codec shared by the LDAP client ([`crate::ldap`]),
//! the X.509 / CMS module ([`crate::x509`]) and the RFC 3161 time-stamp
//! client ([`crate::tsa`]).
//!
//! The reader never panics on arbitrary input: lengths are checked against
//! the remaining input before anything is sliced, indefinite lengths are
//! refused (LDAP forbids them, DER has none), lengths take at most four
//! octets, and nesting is limited ([`MAX_DEPTH`]). In [`Rules::Der`] mode
//! the reader also insists on minimal length encodings and canonical
//! booleans, which is what a signature verifier needs: the bytes that were
//! signed are exactly the bytes that were parsed.

#[cfg(test)]
mod fuzz_tests;
mod oid;
mod reader;
mod time;
mod writer;

#[cfg(test)]
pub(crate) use oid::oid_from_arcs;
pub(crate) use oid::{Oid, is_valid_oid};
pub(crate) use reader::{
    Reader, Rules, Tlv, check_integer_der, integer_to_i64, parse_header, unsigned_magnitude,
};
#[cfg(any(test, feature = "test-util"))]
pub(crate) use time::format_generalized_time;
pub(crate) use time::{UTC_TIME, format_x509_time, parse_generalized_time, parse_x509_time};
pub(crate) use writer::Writer;

/// Deepest nesting of constructed values the reader accepts.
pub(crate) const MAX_DEPTH: usize = 64;

/// Tag class.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Class {
    Universal,
    Application,
    Context,
    Private,
}

/// An identifier octet (or octets): class, primitive / constructed and
/// number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct Tag {
    pub(crate) class: Class,
    pub(crate) constructed: bool,
    pub(crate) number: u32,
}

impl Tag {
    pub(crate) const fn new(class: Class, constructed: bool, number: u32) -> Self {
        Self {
            class,
            constructed,
            number,
        }
    }

    pub(crate) const fn universal(number: u32) -> Self {
        Self::new(Class::Universal, false, number)
    }

    pub(crate) const fn application(number: u32, constructed: bool) -> Self {
        Self::new(Class::Application, constructed, number)
    }

    pub(crate) const fn context(number: u32, constructed: bool) -> Self {
        Self::new(Class::Context, constructed, number)
    }

    pub(crate) const BOOLEAN: Tag = Tag::universal(1);
    pub(crate) const INTEGER: Tag = Tag::universal(2);
    pub(crate) const BIT_STRING: Tag = Tag::universal(3);
    pub(crate) const OCTET_STRING: Tag = Tag::universal(4);
    pub(crate) const NULL: Tag = Tag::universal(5);
    pub(crate) const OID: Tag = Tag::universal(6);
    pub(crate) const ENUMERATED: Tag = Tag::universal(10);
    pub(crate) const UTF8_STRING: Tag = Tag::universal(12);
    pub(crate) const PRINTABLE_STRING: Tag = Tag::universal(19);
    pub(crate) const TELETEX_STRING: Tag = Tag::universal(20);
    pub(crate) const IA5_STRING: Tag = Tag::universal(22);
    pub(crate) const UNIVERSAL_STRING: Tag = Tag::universal(28);
    pub(crate) const BMP_STRING: Tag = Tag::universal(30);
    pub(crate) const GENERALIZED_TIME: Tag = Tag::universal(24);
    pub(crate) const SEQUENCE: Tag = Tag::new(Class::Universal, true, 16);
    pub(crate) const SET: Tag = Tag::new(Class::Universal, true, 17);
}

/// A decoding failure: what was wrong and the byte offset (relative to the
/// start of the outermost input) at which it was found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Asn1Error {
    pub(crate) reason: String,
    pub(crate) offset: usize,
}

impl std::fmt::Display for Asn1Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} at byte {}", self.reason, self.offset)
    }
}

impl std::error::Error for Asn1Error {}
