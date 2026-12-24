//! XML reading and writing of statutes (format versions 1 and 2).
//!
//! Version 2 (written since 0.1.7) is marked by `format-version="2"` on the
//! root element and carries every field of a [`Statute`]. Text and
//! attribute values are written exactly (tabs, line breaks and carriage
//! returns as character references) and read back exactly. Characters that
//! XML 1.0 cannot carry at all (most C0 control characters) make writing
//! fail instead of being dropped.
//!
//! Version 1 (0.1.6) has no marker. It wrote `Age` and `Income` conditions
//! as empty `<condition type=".." operator=".." value=".."/>` elements and
//! every other condition as `<condition type="Custom">display text</condition>`;
//! reading gives back exactly that. Version-1 text fields were trimmed on
//! reading, as 0.1.6 did; a version-1 document without a `version`
//! attribute was written for a statute of version 0.
//!
//! Reading is strict: an unknown element or attribute, mixed content, a
//! malformed number or a nesting deeper than [`MAX_XML_DEPTH`] is an error.

use super::FormatError;
use super::names::{
    duration_unit_name, effect_type_name, finite, format_timestamp, op_name, parse_date,
    parse_duration_unit, parse_effect_type, parse_op, parse_region, parse_relationship,
    parse_timestamp, region_name, relationship_name,
};
use crate::{Condition, Effect, Statute, StatuteException, TemporalValidity};

/// The XML format version written by this release.
pub const XML_FORMAT_VERSION: u32 = 2;

/// Deepest element nesting accepted when reading (and produced when
/// writing).
pub const MAX_XML_DEPTH: usize = 128;

// ---------------------------------------------------------------------------
// Writing (version 2)
// ---------------------------------------------------------------------------

fn check_xml_chars(s: &str, field: &str) -> Result<(), FormatError> {
    for ch in s.chars() {
        let ok = matches!(ch, '\t' | '\n' | '\r')
            || ('\u{20}'..='\u{D7FF}').contains(&ch)
            || ('\u{E000}'..='\u{FFFD}').contains(&ch)
            || ch >= '\u{10000}';
        if !ok {
            return Err(FormatError::InvalidValue(format!(
                "{field}: character U+{:04X} cannot be written in XML 1.0",
                u32::from(ch)
            )));
        }
    }
    Ok(())
}

/// Escapes text content (exact round trip).
fn esc_text(s: &str, field: &str) -> Result<String, FormatError> {
    check_xml_chars(s, field)?;
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\r' => out.push_str("&#13;"),
            c => out.push(c),
        }
    }
    Ok(out)
}

/// Escapes an attribute value (exact round trip, also through parsers that
/// normalise whitespace in attributes).
fn esc_attr(s: &str, field: &str) -> Result<String, FormatError> {
    check_xml_chars(s, field)?;
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\t' => out.push_str("&#9;"),
            '\n' => out.push_str("&#10;"),
            '\r' => out.push_str("&#13;"),
            c => out.push(c),
        }
    }
    Ok(out)
}

fn f64_text(v: f64, field: &str) -> Result<String, FormatError> {
    // `Debug` of f64 is the shortest text that parses back to the same
    // value (with an exponent for very large and small magnitudes).
    Ok(format!("{:?}", finite(v, field)?))
}

struct Writer {
    out: String,
}

impl Writer {
    fn indent(&mut self, depth: usize) {
        for _ in 0..depth {
            self.out.push_str("  ");
        }
    }

    /// `<name a="..">` or `<name a=".."/>`.
    fn open(&mut self, depth: usize, name: &str, attrs: &[(&str, String)], empty: bool) {
        self.indent(depth);
        self.out.push('<');
        self.out.push_str(name);
        for (k, v) in attrs {
            self.out.push(' ');
            self.out.push_str(k);
            self.out.push_str("=\"");
            self.out.push_str(v);
            self.out.push('"');
        }
        self.out.push_str(if empty { "/>\n" } else { ">\n" });
    }

    fn close(&mut self, depth: usize, name: &str) {
        self.indent(depth);
        self.out.push_str("</");
        self.out.push_str(name);
        self.out.push_str(">\n");
    }

    /// `<name>text</name>` with the text escaped exactly.
    fn leaf(&mut self, depth: usize, name: &str, text: &str) -> Result<(), FormatError> {
        let t = esc_text(text, name)?;
        self.indent(depth);
        self.out.push('<');
        self.out.push_str(name);
        self.out.push('>');
        self.out.push_str(&t);
        self.out.push_str("</");
        self.out.push_str(name);
        self.out.push_str(">\n");
        Ok(())
    }

    fn condition(&mut self, c: &Condition, depth: usize) -> Result<(), FormatError> {
        if depth > MAX_XML_DEPTH {
            return Err(FormatError::InvalidValue(format!(
                "condition nesting exceeds the XML limit of {MAX_XML_DEPTH} elements"
            )));
        }
        match c {
            Condition::Composite {
                conditions,
                threshold,
            } => {
                self.open(
                    depth,
                    "condition",
                    &[
                        ("type", "Composite".into()),
                        ("threshold", f64_text(*threshold, "Composite threshold")?),
                    ],
                    false,
                );
                for (w, sub) in conditions {
                    self.open(
                        depth + 1,
                        "weighted",
                        &[("weight", f64_text(*w, "Composite weight")?)],
                        false,
                    );
                    self.condition(sub, depth + 2)?;
                    self.close(depth + 1, "weighted");
                }
                self.close(depth, "condition");
            }
            Condition::Probabilistic {
                condition,
                probability,
                threshold,
            } => {
                self.open(
                    depth,
                    "condition",
                    &[
                        ("type", "Probabilistic".into()),
                        (
                            "probability",
                            f64_text(*probability, "Probabilistic probability")?,
                        ),
                        (
                            "threshold",
                            f64_text(*threshold, "Probabilistic threshold")?,
                        ),
                    ],
                    false,
                );
                self.condition(condition, depth + 1)?;
                self.close(depth, "condition");
            }
            Condition::And(l, r) | Condition::Or(l, r) => {
                let kind = if matches!(c, Condition::And(..)) {
                    "And"
                } else {
                    "Or"
                };
                self.open(depth, "condition", &[("type", kind.into())], false);
                self.condition(l, depth + 1)?;
                self.condition(r, depth + 1)?;
                self.close(depth, "condition");
            }
            Condition::Not(inner) => {
                self.open(depth, "condition", &[("type", "Not".into())], false);
                self.condition(inner, depth + 1)?;
                self.close(depth, "condition");
            }
            _ => self.condition_leaf(c, depth)?,
        }
        Ok(())
    }

    /// [`Self::condition`] of a condition without operands (kept out of the
    /// recursive function so that its stack frame stays small).
    #[inline(never)]
    fn condition_leaf(&mut self, c: &Condition, depth: usize) -> Result<(), FormatError> {
        let a = |k: &'static str, v: &str| -> Result<(&'static str, String), FormatError> {
            Ok((k, esc_attr(v, k)?))
        };
        let op = |o: &crate::ComparisonOp| ("operator", op_name(*o).to_string());
        match c {
            Condition::Age { operator, value } => self.open(
                depth,
                "condition",
                &[
                    ("type", "Age".into()),
                    op(operator),
                    ("value", value.to_string()),
                ],
                true,
            ),
            Condition::Income { operator, value } => self.open(
                depth,
                "condition",
                &[
                    ("type", "Income".into()),
                    op(operator),
                    ("value", value.to_string()),
                ],
                true,
            ),
            Condition::HasAttribute { key } => self.open(
                depth,
                "condition",
                &[("type", "HasAttribute".into()), a("key", key)?],
                true,
            ),
            Condition::AttributeEquals { key, value } => self.open(
                depth,
                "condition",
                &[
                    ("type", "AttributeEquals".into()),
                    a("key", key)?,
                    a("value", value)?,
                ],
                true,
            ),
            Condition::DateRange { start, end } => {
                let mut attrs = vec![("type", "DateRange".to_string())];
                if let Some(s) = start {
                    attrs.push(("start", s.to_string()));
                }
                if let Some(e) = end {
                    attrs.push(("end", e.to_string()));
                }
                self.open(depth, "condition", &attrs, true);
            }
            Condition::Geographic {
                region_type,
                region_id,
            } => self.open(
                depth,
                "condition",
                &[
                    ("type", "Geographic".into()),
                    ("region-type", region_name(*region_type).into()),
                    a("region-id", region_id)?,
                ],
                true,
            ),
            Condition::EntityRelationship {
                relationship_type,
                target_entity_id,
            } => {
                let mut attrs = vec![
                    ("type", "EntityRelationship".to_string()),
                    (
                        "relationship-type",
                        relationship_name(*relationship_type).to_string(),
                    ),
                ];
                if let Some(t) = target_entity_id {
                    attrs.push(a("target-entity-id", t)?);
                }
                self.open(depth, "condition", &attrs, true);
            }
            Condition::ResidencyDuration { operator, months } => self.open(
                depth,
                "condition",
                &[
                    ("type", "ResidencyDuration".into()),
                    op(operator),
                    ("months", months.to_string()),
                ],
                true,
            ),
            Condition::Duration {
                operator,
                value,
                unit,
            } => self.open(
                depth,
                "condition",
                &[
                    ("type", "Duration".into()),
                    op(operator),
                    ("value", value.to_string()),
                    ("unit", duration_unit_name(*unit).into()),
                ],
                true,
            ),
            Condition::Percentage {
                operator,
                value,
                context,
            } => self.open(
                depth,
                "condition",
                &[
                    ("type", "Percentage".into()),
                    op(operator),
                    ("value", value.to_string()),
                    a("context", context)?,
                ],
                true,
            ),
            Condition::SetMembership {
                attribute,
                values,
                negated,
            } => {
                self.open(
                    depth,
                    "condition",
                    &[
                        ("type", "SetMembership".into()),
                        a("attribute", attribute)?,
                        ("negated", negated.to_string()),
                    ],
                    false,
                );
                for v in values {
                    self.leaf(depth + 1, "value", v)?;
                }
                self.close(depth, "condition");
            }
            Condition::Pattern {
                attribute,
                pattern,
                negated,
            } => self.open(
                depth,
                "condition",
                &[
                    ("type", "Pattern".into()),
                    a("attribute", attribute)?,
                    a("pattern", pattern)?,
                    ("negated", negated.to_string()),
                ],
                true,
            ),
            Condition::Calculation {
                formula,
                operator,
                value,
            } => self.open(
                depth,
                "condition",
                &[
                    ("type", "Calculation".into()),
                    a("formula", formula)?,
                    op(operator),
                    ("value", f64_text(*value, "Calculation value")?),
                ],
                true,
            ),
            Condition::Threshold {
                attributes,
                operator,
                value,
            } => {
                self.open(
                    depth,
                    "condition",
                    &[
                        ("type", "Threshold".into()),
                        op(operator),
                        ("value", f64_text(*value, "Threshold value")?),
                    ],
                    false,
                );
                for (name, m) in attributes {
                    self.open(
                        depth + 1,
                        "term",
                        &[
                            a("attribute", name)?,
                            ("multiplier", f64_text(*m, "Threshold multiplier")?),
                        ],
                        true,
                    );
                }
                self.close(depth, "condition");
            }
            Condition::Fuzzy {
                attribute,
                membership_points,
                min_membership,
            } => {
                self.open(
                    depth,
                    "condition",
                    &[
                        ("type", "Fuzzy".into()),
                        a("attribute", attribute)?,
                        (
                            "min-membership",
                            f64_text(*min_membership, "Fuzzy minimum")?,
                        ),
                    ],
                    false,
                );
                for (x, y) in membership_points {
                    self.open(
                        depth + 1,
                        "point",
                        &[
                            ("x", f64_text(*x, "Fuzzy point")?),
                            ("degree", f64_text(*y, "Fuzzy degree")?),
                        ],
                        true,
                    );
                }
                self.close(depth, "condition");
            }
            Condition::Temporal {
                base_value,
                reference_time,
                rate,
                operator,
                target_value,
            } => self.open(
                depth,
                "condition",
                &[
                    ("type", "Temporal".into()),
                    ("base-value", f64_text(*base_value, "Temporal base value")?),
                    ("reference-time", reference_time.to_string()),
                    ("rate", f64_text(*rate, "Temporal rate")?),
                    op(operator),
                    (
                        "target-value",
                        f64_text(*target_value, "Temporal target value")?,
                    ),
                ],
                true,
            ),
            Condition::Custom { description } => self.open(
                depth,
                "condition",
                &[("type", "Custom".into()), a("description", description)?],
                true,
            ),
            Condition::Composite { .. }
            | Condition::Probabilistic { .. }
            | Condition::And(..)
            | Condition::Or(..)
            | Condition::Not(..) => {
                return Err(FormatError::InvalidValue(
                    "a compound condition outside the compound writer".to_string(),
                ));
            }
        }
        Ok(())
    }
}

/// Writes a statute as a version-2 XML document.
pub(crate) fn statute_to_xml(statute: &Statute) -> Result<String, FormatError> {
    let mut w = Writer {
        out: String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n"),
    };
    let mut root = vec![("format-version", XML_FORMAT_VERSION.to_string())];
    if let Some(j) = &statute.jurisdiction {
        root.push(("jurisdiction", esc_attr(j, "jurisdiction")?));
    }
    root.push(("version", statute.version.to_string()));
    w.open(0, "statute", &root, false);
    w.leaf(1, "id", &statute.id)?;
    w.leaf(1, "title", &statute.title)?;

    w.open(1, "effect", &[], false);
    w.leaf(2, "type", effect_type_name(&statute.effect.effect_type))?;
    w.leaf(2, "description", &statute.effect.description)?;
    if !statute.effect.parameters.is_empty() {
        w.open(2, "parameters", &[], false);
        let mut keys: Vec<&String> = statute.effect.parameters.keys().collect();
        keys.sort();
        for k in keys {
            if let Some(v) = statute.effect.parameters.get(k) {
                let text = esc_text(v, "parameter")?;
                w.indent(3);
                w.out.push_str("<parameter name=\"");
                w.out.push_str(&esc_attr(k, "parameter name")?);
                w.out.push_str("\">");
                w.out.push_str(&text);
                w.out.push_str("</parameter>\n");
            }
        }
        w.close(2, "parameters");
    }
    w.close(1, "effect");

    if !statute.preconditions.is_empty() {
        w.open(1, "preconditions", &[], false);
        for c in &statute.preconditions {
            w.condition(c, 2)?;
        }
        w.close(1, "preconditions");
    }
    if let Some(d) = &statute.discretion_logic {
        w.leaf(1, "discretion", d)?;
    }

    let t = &statute.temporal_validity;
    w.open(1, "temporalValidity", &[], false);
    if let Some(d) = t.effective_date {
        w.leaf(2, "effectiveDate", &d.to_string())?;
    }
    if let Some(d) = t.expiry_date {
        w.leaf(2, "expiryDate", &d.to_string())?;
    }
    if let Some(ts) = t.enacted_at {
        w.leaf(2, "enactedAt", &format_timestamp(&ts))?;
    }
    if let Some(ts) = t.amended_at {
        w.leaf(2, "amendedAt", &format_timestamp(&ts))?;
    }
    w.close(1, "temporalValidity");

    if !statute.derives_from.is_empty() {
        w.open(1, "derivesFrom", &[], false);
        for s in &statute.derives_from {
            w.leaf(2, "source", s)?;
        }
        w.close(1, "derivesFrom");
    }
    if !statute.applies_to.is_empty() {
        w.open(1, "appliesTo", &[], false);
        for s in &statute.applies_to {
            w.leaf(2, "entityType", s)?;
        }
        w.close(1, "appliesTo");
    }
    if !statute.exceptions.is_empty() {
        w.open(1, "exceptions", &[], false);
        for x in &statute.exceptions {
            w.open(
                2,
                "exception",
                &[("id", esc_attr(&x.id, "exception id")?)],
                false,
            );
            w.leaf(3, "description", &x.description)?;
            w.condition(&x.condition, 3)?;
            w.close(2, "exception");
        }
        w.close(1, "exceptions");
    }
    w.out.push_str("</statute>");
    Ok(w.out)
}

// ---------------------------------------------------------------------------
// Reading: a small, bounded element tree
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
struct Element {
    name: String,
    attrs: Vec<(String, String)>,
    children: Vec<Element>,
    text: String,
}

fn xml_err(context: &str, e: impl std::fmt::Display) -> FormatError {
    FormatError::XmlError(format!("{context}: {e}"))
}

fn start_element(e: &quick_xml::events::BytesStart<'_>) -> Result<Element, FormatError> {
    let name = std::str::from_utf8(e.name().as_ref())
        .map_err(|err| xml_err("element name", err))?
        .to_string();
    let mut attrs = Vec::new();
    for attr in e.attributes() {
        let attr = attr.map_err(|err| xml_err("attribute", err))?;
        let key = std::str::from_utf8(attr.key.as_ref())
            .map_err(|err| xml_err("attribute name", err))?
            .to_string();
        if attrs.iter().any(|(k, _)| *k == key) {
            return Err(FormatError::XmlError(format!(
                "duplicate attribute {key:?} on <{name}>"
            )));
        }
        let value = attr
            .normalized_value(quick_xml::XmlVersion::Explicit1_0)
            .map_err(|err| xml_err("attribute value", err))?
            .into_owned();
        attrs.push((key, value));
    }
    Ok(Element {
        name,
        attrs,
        children: Vec::new(),
        text: String::new(),
    })
}

/// Parses the document into a tree, bounded by [`MAX_XML_DEPTH`].
fn parse_tree(xml: &str) -> Result<Element, FormatError> {
    use quick_xml::Reader;
    use quick_xml::events::Event;

    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(false);
    let mut stack: Vec<Element> = Vec::new();
    let mut root: Option<Element> = None;

    fn attach(
        stack: &mut [Element],
        root: &mut Option<Element>,
        el: Element,
    ) -> Result<(), FormatError> {
        if let Some(parent) = stack.last_mut() {
            parent.children.push(el);
            Ok(())
        } else if root.is_none() {
            *root = Some(el);
            Ok(())
        } else {
            Err(FormatError::XmlError("more than one root element".into()))
        }
    }

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) => {
                if stack.len() >= MAX_XML_DEPTH {
                    return Err(FormatError::XmlError(format!(
                        "elements nested deeper than {MAX_XML_DEPTH}"
                    )));
                }
                if root.is_some() && stack.is_empty() {
                    return Err(FormatError::XmlError("more than one root element".into()));
                }
                stack.push(start_element(e)?);
            }
            Ok(Event::Empty(ref e)) => {
                if stack.len() >= MAX_XML_DEPTH {
                    return Err(FormatError::XmlError(format!(
                        "elements nested deeper than {MAX_XML_DEPTH}"
                    )));
                }
                let el = start_element(e)?;
                attach(&mut stack, &mut root, el)?;
            }
            Ok(Event::End(ref e)) => {
                let name = std::str::from_utf8(e.name().as_ref())
                    .map_err(|err| xml_err("element name", err))?
                    .to_string();
                let el = stack
                    .pop()
                    .ok_or_else(|| FormatError::XmlError(format!("unexpected </{name}>")))?;
                if el.name != name {
                    return Err(FormatError::XmlError(format!(
                        "</{name}> closes <{}>",
                        el.name
                    )));
                }
                attach(&mut stack, &mut root, el)?;
            }
            Ok(Event::Text(ref e)) => {
                let fragment = e.decode().map_err(|err| xml_err("text", err))?;
                match stack.last_mut() {
                    Some(el) => el.text.push_str(&fragment),
                    None if fragment.trim().is_empty() => {}
                    None => {
                        return Err(FormatError::XmlError(
                            "text outside the root element".into(),
                        ));
                    }
                }
            }
            Ok(Event::CData(ref e)) => {
                let fragment = e.decode().map_err(|err| xml_err("CDATA", err))?;
                match stack.last_mut() {
                    Some(el) => el.text.push_str(&fragment),
                    None => {
                        return Err(FormatError::XmlError(
                            "CDATA outside the root element".into(),
                        ));
                    }
                }
            }
            Ok(Event::GeneralRef(ref e)) => {
                let replacement = match e
                    .resolve_char_ref()
                    .map_err(|err| xml_err("character reference", err))?
                {
                    Some(ch) => ch.to_string(),
                    None => {
                        let name = e.decode().map_err(|err| xml_err("entity", err))?;
                        quick_xml::escape::resolve_predefined_entity(&name)
                            .map(str::to_string)
                            .ok_or_else(|| {
                                FormatError::XmlError(format!("unknown XML entity &{name};"))
                            })?
                    }
                };
                match stack.last_mut() {
                    Some(el) => el.text.push_str(&replacement),
                    None => {
                        return Err(FormatError::XmlError(
                            "entity reference outside the root element".into(),
                        ));
                    }
                }
            }
            Ok(Event::DocType(_)) => {
                return Err(FormatError::XmlError(
                    "document type declarations are not accepted".into(),
                ));
            }
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(err) => return Err(xml_err("XML parse error", err)),
        }
    }
    if !stack.is_empty() {
        return Err(FormatError::XmlError("unclosed element".into()));
    }
    root.ok_or_else(|| FormatError::XmlError("no root element".into()))
}

/// Strict access to an element's attributes and children.
struct El<'a> {
    el: &'a Element,
    used_attrs: Vec<&'a str>,
}

impl<'a> El<'a> {
    fn new(el: &'a Element, expected: &str) -> Result<Self, FormatError> {
        if el.name != expected {
            return Err(FormatError::XmlError(format!(
                "expected <{expected}>, found <{}>",
                el.name
            )));
        }
        Ok(Self {
            el,
            used_attrs: Vec::new(),
        })
    }

    fn attr(&mut self, key: &str) -> Option<&'a str> {
        let found = self.el.attrs.iter().find(|(k, _)| k == key);
        found.map(|(k, v)| {
            self.used_attrs.push(k.as_str());
            v.as_str()
        })
    }

    fn req_attr(&mut self, key: &str) -> Result<&'a str, FormatError> {
        let name = &self.el.name;
        self.attr(key)
            .ok_or_else(|| FormatError::MissingField(format!("<{name}> attribute {key}")))
    }

    fn parse_attr<T: std::str::FromStr>(&mut self, key: &str) -> Result<T, FormatError> {
        let v = self.req_attr(key)?;
        v.parse::<T>().map_err(|_| {
            FormatError::InvalidValue(format!("<{}> attribute {key}: {v:?}", self.el.name))
        })
    }

    fn f64_attr(&mut self, key: &str) -> Result<f64, FormatError> {
        let v: f64 = self.parse_attr(key)?;
        finite(v, key)
    }

    fn bool_attr(&mut self, key: &str) -> Result<bool, FormatError> {
        match self.req_attr(key)? {
            "true" => Ok(true),
            "false" => Ok(false),
            other => Err(FormatError::InvalidValue(format!(
                "<{}> attribute {key}: {other:?} is not true or false",
                self.el.name
            ))),
        }
    }

    /// Finishes: no unread attributes; if `leaf`, no children.
    fn finish(self) -> Result<(), FormatError> {
        for (k, _) in &self.el.attrs {
            if !self.used_attrs.contains(&k.as_str()) {
                return Err(FormatError::XmlError(format!(
                    "unknown attribute {k:?} on <{}>",
                    self.el.name
                )));
            }
        }
        Ok(())
    }
}

/// The text of a leaf element: exact in version 2, trimmed in version 1.
fn leaf_text(el: &Element, version: u32) -> Result<String, FormatError> {
    if !el.children.is_empty() {
        return Err(FormatError::XmlError(format!(
            "<{}> must contain text only",
            el.name
        )));
    }
    if !el.attrs.is_empty() && el.name != "parameter" {
        return Err(FormatError::XmlError(format!(
            "<{}> takes no attributes",
            el.name
        )));
    }
    Ok(if version == 1 {
        el.text.trim().to_string()
    } else {
        el.text.clone()
    })
}

/// Elements with children may only have layout whitespace as text.
fn no_text(el: &Element) -> Result<(), FormatError> {
    if el.text.trim().is_empty() {
        Ok(())
    } else {
        Err(FormatError::XmlError(format!(
            "<{}> must not contain text",
            el.name
        )))
    }
}

fn only_child(el: &Element) -> Result<&Element, FormatError> {
    match el.children.as_slice() {
        [one] => Ok(one),
        other => Err(FormatError::XmlError(format!(
            "<{}> must contain exactly one condition, found {}",
            el.name,
            other.len()
        ))),
    }
}

fn read_condition(el: &Element, version: u32) -> Result<Condition, FormatError> {
    let mut e = El::new(el, "condition")?;
    let kind = e.req_attr("type")?;
    if version == 1 {
        let c = match kind {
            "Age" => Condition::Age {
                operator: parse_op(e.req_attr("operator")?)?,
                value: e.parse_attr("value")?,
            },
            "Income" => Condition::Income {
                operator: parse_op(e.req_attr("operator")?)?,
                value: e.parse_attr("value")?,
            },
            "Custom" => {
                e.finish()?;
                return Ok(Condition::Custom {
                    description: leaf_text_v1_condition(el)?,
                });
            }
            other => {
                return Err(FormatError::InvalidValue(format!(
                    "condition type {other:?} does not occur in format version 1"
                )));
            }
        };
        if !el.children.is_empty() || !el.text.trim().is_empty() {
            return Err(FormatError::XmlError(format!(
                "<condition type=\"{kind}\"> must be empty"
            )));
        }
        e.finish()?;
        return Ok(c);
    }

    let leaf = |el: &Element| -> Result<(), FormatError> {
        if el.children.is_empty() && el.text.trim().is_empty() {
            Ok(())
        } else {
            Err(FormatError::XmlError(format!(
                "<condition type=\"{kind}\"> must be empty"
            )))
        }
    };
    let c = match kind {
        "Age" => {
            leaf(el)?;
            Condition::Age {
                operator: parse_op(e.req_attr("operator")?)?,
                value: e.parse_attr("value")?,
            }
        }
        "Income" => {
            leaf(el)?;
            Condition::Income {
                operator: parse_op(e.req_attr("operator")?)?,
                value: e.parse_attr("value")?,
            }
        }
        "HasAttribute" => {
            leaf(el)?;
            Condition::HasAttribute {
                key: e.req_attr("key")?.to_string(),
            }
        }
        "AttributeEquals" => {
            leaf(el)?;
            Condition::AttributeEquals {
                key: e.req_attr("key")?.to_string(),
                value: e.req_attr("value")?.to_string(),
            }
        }
        "DateRange" => {
            leaf(el)?;
            Condition::DateRange {
                start: e
                    .attr("start")
                    .map(|s| parse_date(s, "DateRange start"))
                    .transpose()?,
                end: e
                    .attr("end")
                    .map(|s| parse_date(s, "DateRange end"))
                    .transpose()?,
            }
        }
        "Geographic" => {
            leaf(el)?;
            Condition::Geographic {
                region_type: parse_region(e.req_attr("region-type")?)?,
                region_id: e.req_attr("region-id")?.to_string(),
            }
        }
        "EntityRelationship" => {
            leaf(el)?;
            Condition::EntityRelationship {
                relationship_type: parse_relationship(e.req_attr("relationship-type")?)?,
                target_entity_id: e.attr("target-entity-id").map(str::to_string),
            }
        }
        "ResidencyDuration" => {
            leaf(el)?;
            Condition::ResidencyDuration {
                operator: parse_op(e.req_attr("operator")?)?,
                months: e.parse_attr("months")?,
            }
        }
        "Duration" => {
            leaf(el)?;
            Condition::Duration {
                operator: parse_op(e.req_attr("operator")?)?,
                value: e.parse_attr("value")?,
                unit: parse_duration_unit(e.req_attr("unit")?)?,
            }
        }
        "Percentage" => {
            leaf(el)?;
            Condition::Percentage {
                operator: parse_op(e.req_attr("operator")?)?,
                value: e.parse_attr("value")?,
                context: e.req_attr("context")?.to_string(),
            }
        }
        "SetMembership" => {
            no_text(el)?;
            let mut values = Vec::with_capacity(el.children.len());
            for child in &el.children {
                if child.name != "value" {
                    return Err(FormatError::XmlError(format!(
                        "unexpected <{}> in SetMembership",
                        child.name
                    )));
                }
                values.push(leaf_text(child, version)?);
            }
            Condition::SetMembership {
                attribute: e.req_attr("attribute")?.to_string(),
                values,
                negated: e.bool_attr("negated")?,
            }
        }
        "Pattern" => {
            leaf(el)?;
            Condition::Pattern {
                attribute: e.req_attr("attribute")?.to_string(),
                pattern: e.req_attr("pattern")?.to_string(),
                negated: e.bool_attr("negated")?,
            }
        }
        "Calculation" => {
            leaf(el)?;
            Condition::Calculation {
                formula: e.req_attr("formula")?.to_string(),
                operator: parse_op(e.req_attr("operator")?)?,
                value: e.f64_attr("value")?,
            }
        }
        "Composite" => {
            no_text(el)?;
            let mut conditions = Vec::with_capacity(el.children.len());
            for child in &el.children {
                let mut w = El::new(child, "weighted")?;
                let weight = w.f64_attr("weight")?;
                w.finish()?;
                no_text(child)?;
                let sub = read_condition(only_child(child)?, version)?;
                conditions.push((weight, Box::new(sub)));
            }
            Condition::Composite {
                conditions,
                threshold: e.f64_attr("threshold")?,
            }
        }
        "Threshold" => {
            no_text(el)?;
            let mut attributes = Vec::with_capacity(el.children.len());
            for child in &el.children {
                let mut t = El::new(child, "term")?;
                let name = t.req_attr("attribute")?.to_string();
                let m = t.f64_attr("multiplier")?;
                t.finish()?;
                if !child.children.is_empty() || !child.text.trim().is_empty() {
                    return Err(FormatError::XmlError("<term> must be empty".into()));
                }
                attributes.push((name, m));
            }
            Condition::Threshold {
                attributes,
                operator: parse_op(e.req_attr("operator")?)?,
                value: e.f64_attr("value")?,
            }
        }
        "Fuzzy" => {
            no_text(el)?;
            let mut points = Vec::with_capacity(el.children.len());
            for child in &el.children {
                let mut p = El::new(child, "point")?;
                let x = p.f64_attr("x")?;
                let y = p.f64_attr("degree")?;
                p.finish()?;
                if !child.children.is_empty() || !child.text.trim().is_empty() {
                    return Err(FormatError::XmlError("<point> must be empty".into()));
                }
                points.push((x, y));
            }
            Condition::Fuzzy {
                attribute: e.req_attr("attribute")?.to_string(),
                membership_points: points,
                min_membership: e.f64_attr("min-membership")?,
            }
        }
        "Probabilistic" => {
            no_text(el)?;
            Condition::Probabilistic {
                condition: Box::new(read_condition(only_child(el)?, version)?),
                probability: e.f64_attr("probability")?,
                threshold: e.f64_attr("threshold")?,
            }
        }
        "Temporal" => {
            leaf(el)?;
            Condition::Temporal {
                base_value: e.f64_attr("base-value")?,
                reference_time: e.parse_attr("reference-time")?,
                rate: e.f64_attr("rate")?,
                operator: parse_op(e.req_attr("operator")?)?,
                target_value: e.f64_attr("target-value")?,
            }
        }
        "And" | "Or" => {
            no_text(el)?;
            let [l, r] = el.children.as_slice() else {
                return Err(FormatError::XmlError(format!(
                    "<condition type=\"{kind}\"> must contain exactly two conditions"
                )));
            };
            let l = Box::new(read_condition(l, version)?);
            let r = Box::new(read_condition(r, version)?);
            if kind == "And" {
                Condition::And(l, r)
            } else {
                Condition::Or(l, r)
            }
        }
        "Not" => {
            no_text(el)?;
            Condition::Not(Box::new(read_condition(only_child(el)?, version)?))
        }
        "Custom" => {
            leaf(el)?;
            Condition::Custom {
                description: e.req_attr("description")?.to_string(),
            }
        }
        other => {
            return Err(FormatError::InvalidValue(format!(
                "unknown condition type {other:?}"
            )));
        }
    };
    e.finish()?;
    Ok(c)
}

/// Version 1 `Custom` conditions hold their display text as content.
fn leaf_text_v1_condition(el: &Element) -> Result<String, FormatError> {
    if !el.children.is_empty() {
        return Err(FormatError::XmlError(
            "<condition type=\"Custom\"> must contain text only".into(),
        ));
    }
    Ok(el.text.trim().to_string())
}

fn read_effect(el: &Element, version: u32) -> Result<Effect, FormatError> {
    El::new(el, "effect")?.finish()?;
    no_text(el)?;
    let mut effect_type = None;
    let mut description = None;
    let mut parameters = std::collections::HashMap::new();
    for child in &el.children {
        match child.name.as_str() {
            "type" if effect_type.is_none() => {
                effect_type = Some(parse_effect_type(&leaf_text(child, version)?)?);
            }
            "description" if description.is_none() => {
                description = Some(leaf_text(child, version)?);
            }
            "parameters" if parameters.is_empty() => {
                El::new(child, "parameters")?.finish()?;
                no_text(child)?;
                for p in &child.children {
                    let mut pe = El::new(p, "parameter")?;
                    let name = pe.req_attr("name")?.to_string();
                    pe.finish()?;
                    let value = leaf_text(p, version)?;
                    if parameters.insert(name.clone(), value).is_some() {
                        return Err(FormatError::XmlError(format!(
                            "duplicate parameter {name:?}"
                        )));
                    }
                }
            }
            other => {
                return Err(FormatError::XmlError(format!(
                    "unexpected or repeated <{other}> in <effect>"
                )));
            }
        }
    }
    let mut effect = Effect::new(
        effect_type.ok_or_else(|| FormatError::MissingField("effect/type".into()))?,
        description.ok_or_else(|| FormatError::MissingField("effect/description".into()))?,
    );
    effect.parameters = parameters;
    Ok(effect)
}

fn read_temporal(el: &Element, version: u32) -> Result<TemporalValidity, FormatError> {
    El::new(el, "temporalValidity")?.finish()?;
    no_text(el)?;
    let mut t = TemporalValidity::default();
    for child in &el.children {
        let text = leaf_text(child, version)?;
        let slot_taken = match child.name.as_str() {
            "effectiveDate" => t
                .effective_date
                .replace(parse_date(&text, "effectiveDate")?)
                .is_some(),
            "expiryDate" => t
                .expiry_date
                .replace(parse_date(&text, "expiryDate")?)
                .is_some(),
            "enactedAt" => t
                .enacted_at
                .replace(parse_timestamp(&text, "enactedAt")?)
                .is_some(),
            "amendedAt" => t
                .amended_at
                .replace(parse_timestamp(&text, "amendedAt")?)
                .is_some(),
            other => {
                return Err(FormatError::XmlError(format!(
                    "unexpected <{other}> in <temporalValidity>"
                )));
            }
        };
        if slot_taken {
            return Err(FormatError::XmlError(format!(
                "repeated <{}> in <temporalValidity>",
                child.name
            )));
        }
    }
    Ok(t)
}

fn read_list(el: &Element, item: &str, version: u32) -> Result<Vec<String>, FormatError> {
    El::new(el, &el.name)?.finish()?;
    no_text(el)?;
    el.children
        .iter()
        .map(|c| {
            if c.name == item {
                leaf_text(c, version)
            } else {
                Err(FormatError::XmlError(format!(
                    "unexpected <{}> in <{}>",
                    c.name, el.name
                )))
            }
        })
        .collect()
}

/// Reads a statute from an XML document of format version 1 or 2.
pub(crate) fn statute_from_xml(xml: &str) -> Result<Statute, FormatError> {
    statute_from_xml_versioned(xml).map(|(statute, _)| statute)
}

/// As [`statute_from_xml`], also returning the format version of the
/// document (1 or 2).
pub(crate) fn statute_from_xml_versioned(xml: &str) -> Result<(Statute, u32), FormatError> {
    let root = parse_tree(xml)?;
    let mut r = El::new(&root, "statute")?;
    let version: u32 = match r.attr("format-version") {
        None => 1,
        Some("2") => 2,
        Some(other) => {
            return Err(FormatError::UnsupportedVersion(format!(
                "XML format version {other} (this release reads 1 and 2)"
            )));
        }
    };
    let jurisdiction = r.attr("jurisdiction").map(str::to_string);
    let statute_version: u32 = match r.attr("version") {
        Some(v) => v
            .parse()
            .map_err(|_| FormatError::InvalidValue(format!("statute version {v:?}")))?,
        // Version 1 omitted the attribute exactly when the version was 0.
        None if version == 1 => 0,
        None => return Err(FormatError::MissingField("statute version".into())),
    };
    r.finish()?;
    no_text(&root)?;

    let mut id = None;
    let mut title = None;
    let mut effect = None;
    let mut preconditions: Option<Vec<Condition>> = None;
    let mut discretion = None;
    let mut temporal = None;
    let mut derives_from = None;
    let mut applies_to = None;
    let mut exceptions: Option<Vec<StatuteException>> = None;

    fn once<T>(slot: &mut Option<T>, value: T, name: &str) -> Result<(), FormatError> {
        if slot.replace(value).is_some() {
            Err(FormatError::XmlError(format!("repeated <{name}>")))
        } else {
            Ok(())
        }
    }

    for child in &root.children {
        let name = child.name.as_str();
        match name {
            "id" => once(&mut id, leaf_text(child, version)?, name)?,
            "title" => once(&mut title, leaf_text(child, version)?, name)?,
            "effect" => once(&mut effect, read_effect(child, version)?, name)?,
            "discretion" => once(&mut discretion, leaf_text(child, version)?, name)?,
            "temporalValidity" => once(&mut temporal, read_temporal(child, version)?, name)?,
            "preconditions" => {
                El::new(child, name)?.finish()?;
                no_text(child)?;
                let mut list = Vec::with_capacity(child.children.len());
                for c in &child.children {
                    list.push(read_condition(c, version)?);
                }
                once(&mut preconditions, list, name)?;
            }
            "derivesFrom" if version >= 2 => {
                once(
                    &mut derives_from,
                    read_list(child, "source", version)?,
                    name,
                )?;
            }
            "appliesTo" if version >= 2 => {
                once(
                    &mut applies_to,
                    read_list(child, "entityType", version)?,
                    name,
                )?;
            }
            "exceptions" if version >= 2 => {
                El::new(child, name)?.finish()?;
                no_text(child)?;
                let mut list = Vec::with_capacity(child.children.len());
                for x in &child.children {
                    let mut xe = El::new(x, "exception")?;
                    let xid = xe.req_attr("id")?.to_string();
                    xe.finish()?;
                    no_text(x)?;
                    let (desc, cond) = match x.children.as_slice() {
                        [d, c] if d.name == "description" => {
                            (leaf_text(d, version)?, read_condition(c, version)?)
                        }
                        _ => {
                            return Err(FormatError::XmlError(
                                "<exception> must contain <description> and one condition".into(),
                            ));
                        }
                    };
                    list.push(StatuteException {
                        id: xid,
                        description: desc,
                        condition: cond,
                    });
                }
                once(&mut exceptions, list, name)?;
            }
            other => {
                return Err(FormatError::XmlError(format!(
                    "unexpected <{other}> in <statute>"
                )));
            }
        }
    }

    let mut statute = Statute::new(
        id.ok_or_else(|| FormatError::MissingField("id".into()))?,
        title.ok_or_else(|| FormatError::MissingField("title".into()))?,
        effect.ok_or_else(|| FormatError::MissingField("effect".into()))?,
    );
    statute.version = statute_version;
    statute.jurisdiction = jurisdiction;
    statute.discretion_logic = discretion;
    statute.preconditions = preconditions.unwrap_or_default();
    statute.temporal_validity = temporal.unwrap_or_default();
    statute.derives_from = derives_from.unwrap_or_default();
    statute.applies_to = applies_to.unwrap_or_default();
    statute.exceptions = exceptions.unwrap_or_default();
    Ok((statute, version))
}
