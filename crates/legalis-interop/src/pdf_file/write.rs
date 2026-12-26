//! Writing files and incremental updates.

use super::read::Pdf;
use super::{Dictionary, HEADER, Object, Reference, malformed};
use crate::InteropResult;
use legalis_crypto::hash::sha256;
use oxiarc_deflate::zlib_compress;
use std::collections::BTreeMap;

/// Collects the objects of a file, or those that an update adds and
/// replaces.
#[derive(Debug)]
pub(crate) struct Writer {
    objects: BTreeMap<Reference, (Object, Option<Vec<u8>>)>,
    next: u32,
}

impl Writer {
    pub(crate) fn new() -> Self {
        Self {
            objects: BTreeMap::new(),
            next: 1,
        }
    }

    /// For an update of `pdf`.
    ///
    /// # Errors
    ///
    /// When the file has no usable cross-reference table to add to, or no
    /// number for another object.
    pub(crate) fn update(pdf: &Pdf<'_>) -> InteropResult<Self> {
        if pdf.newest.is_none() {
            return Err(malformed(
                "the cross-reference table is damaged, so that nothing can be added",
            ));
        }
        let next = pdf.next_number();
        Ok(Self {
            objects: BTreeMap::new(),
            next: next.ok_or_else(|| malformed("too many objects"))?,
        })
    }

    /// The reference of an object that is set later.
    pub(crate) fn reserve(&mut self) -> Reference {
        let reference = (self.next, 0);
        self.next = self.next.saturating_add(1);
        reference
    }

    pub(crate) fn set(&mut self, reference: Reference, object: Object) {
        self.objects.insert(reference, (object, None));
    }

    /// Sets an entry of a dictionary that was set before.
    pub(crate) fn set_entry(&mut self, reference: Reference, key: &str, value: Object) {
        if let Some((Object::Dictionary(dictionary), _)) = self.objects.get_mut(&reference) {
            dictionary.set(key, value);
        }
    }

    pub(crate) fn add(&mut self, dictionary: Dictionary) -> Reference {
        let reference = self.reserve();
        self.set(reference, Object::Dictionary(dictionary));
        reference
    }

    pub(crate) fn add_stream(&mut self, mut dictionary: Dictionary, content: Vec<u8>) -> Reference {
        let reference = self.reserve();
        let content = match zlib_compress(&content, 6) {
            Ok(compressed) => {
                dictionary.set("Filter", Object::name("FlateDecode"));
                compressed
            }
            Err(_) => content,
        };
        dictionary.set("Length", Object::Integer(content.len() as i64));
        let object = Object::Dictionary(dictionary);
        self.objects.insert(reference, (object, Some(content)));
        reference
    }

    /// Writes the objects behind `out` and says where they are.
    fn write_objects(&self, out: &mut Vec<u8>) -> Vec<(Reference, usize)> {
        let mut places = Vec::new();
        for (&reference, (object, content)) in &self.objects {
            places.push((reference, out.len()));
            out.extend_from_slice(format!("{} {} obj\n", reference.0, reference.1).as_bytes());
            object.write(out);
            if let Some(content) = content {
                out.extend_from_slice(b"\nstream\n");
                out.extend_from_slice(content);
                out.extend_from_slice(b"\nendstream");
            }
            out.extend_from_slice(b"\nendobj\n");
        }
        places
    }

    fn finish(self, mut out: Vec<u8>, mut trailer: Dictionary, as_stream: bool) -> Vec<u8> {
        let mut places = self.write_objects(&mut out);
        // An identifier that depends on the content and nothing else.
        let digest = sha256(&out);
        let id = digest.as_bytes().iter().copied().take(16).collect();
        let first = match trailer.get("ID") {
            Some(Object::Array(ids)) => ids.first().cloned(),
            _ => None,
        };
        let id = Object::String(id);
        let ids = vec![first.unwrap_or_else(|| id.clone()), id];
        trailer.set("ID", Object::Array(ids));

        let at = out.len();
        if as_stream {
            places.push(((self.next, 0), at));
            trailer.set("Size", Object::Integer(i64::from(self.next) + 1));
            write_stream_section(self.next, trailer, &places, &mut out);
        } else {
            trailer.set("Size", Object::Integer(i64::from(self.next)));
            out.extend_from_slice(b"xref\n0 1\n0000000000 65535 f \n");
            for ((number, generation), at) in places {
                let entry = format!("{number} 1\n{at:010} {generation:05} n \n");
                out.extend_from_slice(entry.as_bytes());
            }
            out.extend_from_slice(b"trailer\n");
            Object::Dictionary(trailer).write(&mut out);
        }
        out.extend_from_slice(format!("\nstartxref\n{at}\n%%EOF\n").as_bytes());
        out
    }

    /// The file with these objects.
    pub(crate) fn file(self, root: Reference, info: Option<Reference>) -> Vec<u8> {
        // The comment tells programs that this is no text.
        let mut out = format!("{HEADER}1.7\n%").into_bytes();
        out.extend_from_slice(&[0xe2, 0xe3, 0xcf, 0xd3, b'\n']);
        let mut trailer = Dictionary::of([("Root", Object::Reference(root))]);
        if let Some(info) = info {
            trailer.set("Info", Object::Reference(info));
        }
        self.finish(out, trailer, false)
    }

    /// `pdf` with an update behind it.
    pub(crate) fn append(self, pdf: &Pdf<'_>) -> Vec<u8> {
        let mut out = pdf.data().to_vec();
        if out.last() != Some(&b'\n') {
            out.push(b'\n');
        }
        let mut trailer = Dictionary::default();
        for key in ["Root", "Info", "ID"] {
            if let Some(value) = pdf.trailer().get(key) {
                trailer.set(key, value.clone());
            }
        }
        let (previous, as_stream) = pdf.newest.unwrap_or_default();
        trailer.set("Prev", Object::Integer(previous as i64));
        self.finish(out, trailer, as_stream)
    }
}

/// A file whose table is a stream gets another stream.
fn write_stream_section(
    number: u32,
    mut trailer: Dictionary,
    places: &[(Reference, usize)],
    out: &mut Vec<u8>,
) {
    let mut content = Vec::new();
    let mut index = Vec::new();
    for &((number, generation), at) in places {
        index.extend([Object::Integer(i64::from(number)), Object::Integer(1)]);
        content.push(1);
        content.extend_from_slice(&(at as u64).to_be_bytes());
        content.extend_from_slice(&generation.to_be_bytes());
    }
    trailer.set("Type", Object::name("XRef"));
    trailer.set("W", Object::Array([1, 8, 2].map(Object::Integer).to_vec()));
    trailer.set("Index", Object::Array(index));
    trailer.set("Length", Object::Integer(content.len() as i64));
    out.extend_from_slice(format!("{number} 0 obj\n").as_bytes());
    Object::Dictionary(trailer).write(out);
    out.extend_from_slice(b"\nstream\n");
    out.extend_from_slice(&content);
    out.extend_from_slice(b"\nendstream\nendobj");
}
