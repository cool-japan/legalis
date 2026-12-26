//! Streaming RDF serialization for large datasets.
//!
//! This module provides streaming serializers that write RDF data incrementally,
//! allowing for efficient processing of large statute collections without loading
//! everything into memory at once.
//!
//! Every batch is checked and written by [`crate::rdf_io`], so a batch that
//! cannot be expressed is refused before any of it reaches the writer.

use crate::rdf_io::{self, PrefixMap};
use crate::{LodError, LodResult, Namespaces, RdfFormat, Triple};
use std::io::Write;

/// A streaming RDF serializer.
///
/// Subjects are grouped within a batch, not across batches: a subject whose
/// statements arrive in two batches appears twice, which means the same.
pub struct StreamingSerializer<W: Write> {
    writer: W,
    format: RdfFormat,
    namespaces: Namespaces,
    header_written: bool,
    subject_count: usize,
}

impl<W: Write> StreamingSerializer<W> {
    /// Creates a new streaming serializer.
    pub fn new(writer: W, format: RdfFormat, namespaces: Namespaces) -> Self {
        Self {
            writer,
            format,
            namespaces,
            header_written: false,
            subject_count: 0,
        }
    }

    fn put(&mut self, text: &str) -> LodResult<()> {
        self.writer
            .write_all(text.as_bytes())
            .map_err(|e| LodError::SerializationError(e.to_string()))
    }

    /// Writes the RDF header (prefixes, etc.).
    ///
    /// # Errors
    ///
    /// [`LodError::InvalidUri`] for a base or custom prefix that is not
    /// valid, and [`LodError::SerializationError`] when the writer fails.
    pub fn write_header(&mut self) -> LodResult<()> {
        if self.header_written {
            return Ok(());
        }
        let prefixes = PrefixMap::new(&self.namespaces)?;
        let header = match self.format {
            RdfFormat::Turtle | RdfFormat::TriG => rdf_io::turtle_header(&prefixes),
            RdfFormat::RdfXml => rdf_io::xml_header(&prefixes),
            RdfFormat::JsonLd => format!(
                "{{\n\"@context\": {},\n\"@graph\": [\n",
                rdf_io::json_ld_context(&prefixes)
            ),
            RdfFormat::NTriples => String::new(),
        };
        self.put(&header)?;
        self.header_written = true;
        Ok(())
    }

    /// Writes a batch of triples.
    ///
    /// In TriG they go into the default graph; [`Self::write_graph`] names
    /// one.
    ///
    /// # Errors
    ///
    /// As [`crate::rdf_io::write`], and [`LodError::SerializationError`]
    /// when the writer fails.
    pub fn write_triples(&mut self, triples: &[Triple]) -> LodResult<()> {
        self.write_batch(None, triples)
    }

    /// Writes a batch of triples into the graph called `graph`. The same
    /// graph may be written in several batches.
    ///
    /// # Errors
    ///
    /// As [`Self::write_triples`]; also [`LodError::unsupported`] when the
    /// format has no named graphs (only TriG and JSON-LD do).
    pub fn write_graph(&mut self, graph: &str, triples: &[Triple]) -> LodResult<()> {
        self.write_batch(Some(graph), triples)
    }

    fn write_batch(&mut self, graph: Option<&str>, triples: &[Triple]) -> LodResult<()> {
        self.write_header()?;
        let prefixes = PrefixMap::new(&self.namespaces)?;
        if graph.is_some() && !matches!(self.format, RdfFormat::TriG | RdfFormat::JsonLd) {
            return Err(LodError::unsupported(format!(
                "named graphs in {}",
                self.format.mime_type()
            )));
        }
        let mut objects = 0;
        let text = match self.format {
            RdfFormat::Turtle => {
                rdf_io::turtle_subjects(&rdf_io::group(triples, &prefixes)?, &prefixes, "")
            }
            RdfFormat::TriG => rdf_io::trig_block(graph, triples, &prefixes)?,
            RdfFormat::NTriples => rdf_io::n_triples(triples, &prefixes)?,
            RdfFormat::RdfXml => {
                rdf_io::xml_subjects(&rdf_io::group(triples, &prefixes)?, &prefixes)?
            }
            RdfFormat::JsonLd => {
                let nodes = rdf_io::json_ld_nodes(&rdf_io::group(triples, &prefixes)?, &prefixes)?;
                let nodes: Vec<serde_json::Value> = match graph {
                    None => nodes.into_iter().map(serde_json::Value::Object).collect(),
                    Some(name) => vec![rdf_io::json_ld_graph(name, nodes, &prefixes)?],
                };
                let mut text = String::new();
                for node in &nodes {
                    if self.subject_count + objects > 0 {
                        text.push_str(",\n");
                    }
                    text.push_str(&node.to_string());
                    objects += 1;
                }
                text
            }
        };
        self.put(&text)?;
        self.subject_count += objects;
        Ok(())
    }

    /// Writes the RDF footer and finalizes the output. A header that was not
    /// written yet is written first, so an empty export is a valid document.
    ///
    /// # Errors
    ///
    /// As [`Self::write_header`].
    pub fn finalize(mut self) -> LodResult<W> {
        self.write_header()?;
        match self.format {
            RdfFormat::RdfXml => self.put("</rdf:RDF>\n")?,
            RdfFormat::JsonLd => self.put("\n]\n}\n")?,
            RdfFormat::Turtle | RdfFormat::NTriples | RdfFormat::TriG => {}
        }
        self.writer
            .flush()
            .map_err(|e| LodError::SerializationError(e.to_string()))?;
        Ok(self.writer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{RdfFormat, RdfValue};

    #[test]
    fn test_streaming_turtle() {
        let mut buffer = Vec::new();
        let ns = Namespaces::default();
        let mut serializer = StreamingSerializer::new(&mut buffer, RdfFormat::Turtle, ns);

        serializer.write_header().unwrap();

        let triples = vec![Triple {
            subject: "https://example.org/test".to_string(),
            predicate: "rdf:type".to_string(),
            object: RdfValue::Uri("legalis:Statute".to_string()),
        }];

        serializer.write_triples(&triples).unwrap();
        serializer.finalize().unwrap();

        let output = String::from_utf8(buffer).unwrap();
        assert!(output.contains("@prefix"));
        assert!(output.contains("rdf:type"));
    }

    #[test]
    fn test_streaming_ntriples() {
        let mut buffer = Vec::new();
        let ns = Namespaces::default();
        let mut serializer = StreamingSerializer::new(&mut buffer, RdfFormat::NTriples, ns);

        let triples = vec![Triple {
            subject: "https://example.org/test".to_string(),
            predicate: "rdf:type".to_string(),
            object: RdfValue::Uri("legalis:Statute".to_string()),
        }];

        serializer.write_triples(&triples).unwrap();
        serializer.finalize().unwrap();

        let output = String::from_utf8(buffer).unwrap();
        assert!(output.contains("<https://example.org/test>"));
        assert!(output.contains("<http://www.w3.org/1999/02/22-rdf-syntax-ns#type>"));
    }

    #[test]
    fn test_streaming_multiple_batches() {
        let mut buffer = Vec::new();
        let ns = Namespaces::default();
        let mut serializer = StreamingSerializer::new(&mut buffer, RdfFormat::Turtle, ns);

        serializer.write_header().unwrap();

        // First batch
        let triples1 = vec![Triple {
            subject: "https://example.org/test1".to_string(),
            predicate: "rdf:type".to_string(),
            object: RdfValue::Uri("legalis:Statute".to_string()),
        }];

        serializer.write_triples(&triples1).unwrap();

        // Second batch
        let triples2 = vec![Triple {
            subject: "https://example.org/test2".to_string(),
            predicate: "rdf:type".to_string(),
            object: RdfValue::Uri("legalis:Statute".to_string()),
        }];

        serializer.write_triples(&triples2).unwrap();
        serializer.finalize().unwrap();

        let output = String::from_utf8(buffer).unwrap();
        assert!(output.contains("test1"));
        assert!(output.contains("test2"));
    }

    #[test]
    fn batches_in_every_format_read_back() {
        let triple = |s: &str, text: &str| Triple {
            subject: format!("https://example.org/{s}"),
            predicate: "rdfs:label".to_string(),
            object: RdfValue::string(text),
        };
        let batches = [
            vec![triple("a", "one"), triple("a", "two")],
            vec![triple("b", "\"three\"\n"), triple("a", "four")],
        ];
        for format in RdfFormat::all_formats() {
            let mut out = StreamingSerializer::new(Vec::new(), format, Namespaces::default());
            for batch in &batches {
                out.write_triples(batch).unwrap();
            }
            let text = String::from_utf8(out.finalize().unwrap()).unwrap();
            let back = rdf_io::parse(format, &text, None).unwrap();
            assert_eq!(back.len(), 4, "{format:?}\n{text}");
            let empty = StreamingSerializer::new(Vec::new(), format, Namespaces::default());
            let text = String::from_utf8(empty.finalize().unwrap()).unwrap();
            assert_eq!(rdf_io::parse(format, &text, None).unwrap(), Vec::new());
        }
    }

    #[test]
    fn named_graphs_are_kept() {
        let triple = Triple {
            subject: "https://example.org/a".to_string(),
            predicate: "rdfs:label".to_string(),
            object: RdfValue::string("x"),
        };
        let batch = std::slice::from_ref(&triple);
        for format in RdfFormat::all_formats() {
            let mut out = StreamingSerializer::new(Vec::new(), format, Namespaces::default());
            let written = out.write_graph("https://example.org/g", batch);
            if !matches!(format, RdfFormat::TriG | RdfFormat::JsonLd) {
                assert!(written.unwrap_err().is_unsupported());
                continue;
            }
            written.unwrap();
            out.write_triples(batch).unwrap();
            let text = String::from_utf8(out.finalize().unwrap()).unwrap();
            let graphs: Vec<_> = rdf_io::parse_quads(format, &text, None)
                .unwrap()
                .into_iter()
                .map(|quad| quad.graph)
                .collect();
            assert_eq!(graphs.len(), 2);
            assert!(graphs.contains(&None));
            assert!(graphs.contains(&Some("https://example.org/g".to_string())));
        }
    }
}
