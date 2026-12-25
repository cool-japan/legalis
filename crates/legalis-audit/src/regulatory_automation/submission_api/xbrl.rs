//! XBRL 2.1 instances of a [`ComplianceReport`] and their validation
//! against the bundled taxonomy.
//!
//! [`write_instance`] writes an instance document (XBRL 2.1, 2003-12-31
//! recommendation with errata) with the namespaces `xbrli`, `link`, `xlink`
//! and the taxonomy namespace [`TAXONOMY_NAMESPACE`] declared, a
//! `link:schemaRef` to [`TAXONOMY_FILE_NAME`] (whose content is
//! [`TAXONOMY_XSD`]: ship it next to the instance), one context with the
//! reporting entity and the report time as an instant, one unit
//! `xbrli:pure` for the counts (with `decimals="INF"`) and the five facts of
//! the report. The entity comes from the submission metadata
//! ([`XbrlEntity::from_metadata`]); there is no default entity.
//!
//! [`validate_instance`] checks an instance against the bundled taxonomy:
//! the root, the schema reference, unique context and unit ids, entity
//! identifiers, periods, and for every fact that its concept is declared,
//! that its context exists with the period type of the concept, that a
//! numeric fact has a unit and exactly one of `decimals` / `precision` and a
//! non-negative integer value, and that a boolean fact has no unit and a
//! boolean value. It is not a general XBRL processor: it knows only this
//! taxonomy and does not evaluate linkbases.
//!
//! The taxonomy is private to Legalis. SEC EDGAR accepts Inline XBRL with
//! the US-GAAP / DEI taxonomies, so these instances are not EDGAR filings;
//! they are for regulators and gateways that accept a filer's own taxonomy.

use crate::{AuditError, AuditResult, ComplianceReport};
use quick_xml::Writer;
use quick_xml::events::{BytesDecl, BytesEnd, BytesStart, BytesText, Event};
use std::collections::{BTreeMap, HashMap};
use std::io::Cursor;

/// The target namespace of the bundled taxonomy.
pub const TAXONOMY_NAMESPACE: &str = "urn:legalis-rs:audit:taxonomy:2026-12";

/// The file name instances use in their `link:schemaRef`.
pub const TAXONOMY_FILE_NAME: &str = "legalis-audit-2026-12.xsd";

/// The bundled taxonomy schema.
pub const TAXONOMY_XSD: &str = include_str!("taxonomy.xsd");

/// The XBRL 2.1 instance namespace.
pub const XBRLI_NAMESPACE: &str = "http://www.xbrl.org/2003/instance";
/// The XBRL 2.1 linkbase namespace.
pub const LINK_NAMESPACE: &str = "http://www.xbrl.org/2003/linkbase";
/// The XLink namespace.
pub const XLINK_NAMESPACE: &str = "http://www.w3.org/1999/xlink";
const XSD_NAMESPACE: &str = "http://www.w3.org/2001/XMLSchema";

/// The identifier scheme of SEC Central Index Keys.
pub const SEC_CIK_SCHEME: &str = "http://www.sec.gov/CIK";
/// The identifier scheme of ISO 17442 Legal Entity Identifiers.
pub const LEI_SCHEME: &str = "http://standards.iso.org/iso/17442";

/// Metadata key with the SEC Central Index Key (1-10 digits).
pub const METADATA_CIK: &str = "cik";
/// Metadata key with an ISO 17442 Legal Entity Identifier.
pub const METADATA_LEI: &str = "lei";
/// Metadata key with an entity identifier in [`METADATA_ENTITY_SCHEME`].
pub const METADATA_ENTITY_IDENTIFIER: &str = "entity_identifier";
/// Metadata key with the scheme URI of [`METADATA_ENTITY_IDENTIFIER`].
pub const METADATA_ENTITY_SCHEME: &str = "entity_scheme";

/// The largest instance [`validate_instance`] reads.
pub const MAX_INSTANCE_BYTES: usize = 1 << 20;
const MAX_DEPTH: usize = 16;
const MAX_ELEMENTS: usize = 10_000;

const CONTEXT_ID: &str = "report";
const UNIT_ID: &str = "decisions";

/// The reporting entity of an instance (`xbrli:entity/xbrli:identifier`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct XbrlEntity {
    scheme: String,
    identifier: String,
}

impl XbrlEntity {
    /// An entity identified in `scheme` (an absolute `http`, `https` or
    /// `urn` URI) by `identifier` (1-256 characters, an XML token: no
    /// control characters, no leading, trailing or repeated spaces).
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] for an invalid scheme or identifier.
    pub fn new(scheme: impl Into<String>, identifier: impl Into<String>) -> AuditResult<Self> {
        let scheme = scheme.into();
        let identifier = identifier.into();
        let lower = scheme.to_ascii_lowercase();
        let scheme_ok = (lower.starts_with("http://")
            || lower.starts_with("https://")
            || lower.starts_with("urn:"))
            && scheme.len() <= 512
            && !scheme.chars().any(|c| c.is_whitespace() || c.is_control());
        if !scheme_ok {
            return Err(AuditError::InvalidRecord(format!(
                "XBRL entity scheme must be an absolute http(s) or urn URI, got {scheme:?}"
            )));
        }
        let token_ok = !identifier.is_empty()
            && identifier.chars().count() <= 256
            && identifier.trim() == identifier
            && !identifier.contains("  ")
            && !identifier.chars().any(|c| c.is_control());
        if !token_ok {
            return Err(AuditError::InvalidRecord(format!(
                "XBRL entity identifier must be a non-empty token, got {identifier:?}"
            )));
        }
        Ok(Self { scheme, identifier })
    }

    /// An SEC Central Index Key: 1-10 digits, written with leading zeros
    /// to 10 digits.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] for anything else.
    pub fn sec_cik(cik: &str) -> AuditResult<Self> {
        let cik = cik.trim();
        if cik.is_empty() || cik.len() > 10 || !cik.bytes().all(|b| b.is_ascii_digit()) {
            return Err(AuditError::InvalidRecord(format!(
                "a CIK is 1 to 10 digits, got {cik:?}"
            )));
        }
        Self::new(SEC_CIK_SCHEME, format!("{cik:0>10}"))
    }

    /// An ISO 17442 Legal Entity Identifier: 20 characters `A-Z 0-9` whose
    /// ISO 7064 MOD 97-10 check (letters as 10-35) leaves 1.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] for a malformed LEI or a wrong check.
    pub fn lei(lei: &str) -> AuditResult<Self> {
        let lei = lei.trim().to_ascii_uppercase();
        if lei.len() != 20 || !lei.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Err(AuditError::InvalidRecord(format!(
                "an LEI is 20 characters A-Z and 0-9, got {lei:?}"
            )));
        }
        let mut remainder: u32 = 0;
        for b in lei.bytes() {
            let value = if b.is_ascii_digit() {
                u32::from(b - b'0')
            } else {
                u32::from(b - b'A') + 10
            };
            remainder = if value >= 10 {
                (remainder * 100 + value) % 97
            } else {
                (remainder * 10 + value) % 97
            };
        }
        if remainder != 1 {
            return Err(AuditError::InvalidRecord(format!(
                "LEI {lei} fails its ISO 7064 check digits"
            )));
        }
        Self::new(LEI_SCHEME, lei)
    }

    /// The entity named by submission metadata: [`METADATA_CIK`], else
    /// [`METADATA_LEI`], else [`METADATA_ENTITY_SCHEME`] with
    /// [`METADATA_ENTITY_IDENTIFIER`].
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] when none is given or the one given is
    /// invalid.
    pub fn from_metadata(metadata: &HashMap<String, String>) -> AuditResult<Self> {
        if let Some(cik) = metadata.get(METADATA_CIK) {
            return Self::sec_cik(cik);
        }
        if let Some(lei) = metadata.get(METADATA_LEI) {
            return Self::lei(lei);
        }
        match (
            metadata.get(METADATA_ENTITY_SCHEME),
            metadata.get(METADATA_ENTITY_IDENTIFIER),
        ) {
            (Some(scheme), Some(identifier)) => Self::new(scheme.as_str(), identifier.as_str()),
            _ => Err(AuditError::InvalidRecord(format!(
                "an XBRL instance needs the reporting entity: metadata '{METADATA_CIK}', \
                 '{METADATA_LEI}', or '{METADATA_ENTITY_SCHEME}' with '{METADATA_ENTITY_IDENTIFIER}'"
            ))),
        }
    }

    /// The identifier scheme URI.
    #[must_use]
    pub fn scheme(&self) -> &str {
        &self.scheme
    }

    /// The identifier.
    #[must_use]
    pub fn identifier(&self) -> &str {
        &self.identifier
    }
}

fn xml_error(e: impl std::fmt::Display) -> AuditError {
    AuditError::ExportError(format!("XBRL writer: {e}"))
}

/// Writes the XBRL instance of `report` for `entity`.
///
/// # Errors
///
/// [`AuditError::ExportError`] when the XML writer fails.
pub fn write_instance(report: &ComplianceReport, entity: &XbrlEntity) -> AuditResult<String> {
    let mut w = Writer::new_with_indent(Cursor::new(Vec::new()), b' ', 2);
    let mut emit = |event: Event<'_>| w.write_event(event).map_err(xml_error);
    emit(Event::Decl(BytesDecl::new("1.0", Some("UTF-8"), None)))?;
    let mut root = BytesStart::new("xbrli:xbrl");
    root.push_attribute(("xmlns:xbrli", XBRLI_NAMESPACE));
    root.push_attribute(("xmlns:link", LINK_NAMESPACE));
    root.push_attribute(("xmlns:xlink", XLINK_NAMESPACE));
    root.push_attribute(("xmlns:lgl", TAXONOMY_NAMESPACE));
    emit(Event::Start(root))?;

    let mut schema_ref = BytesStart::new("link:schemaRef");
    schema_ref.push_attribute(("xlink:type", "simple"));
    schema_ref.push_attribute(("xlink:href", TAXONOMY_FILE_NAME));
    emit(Event::Empty(schema_ref))?;

    let mut context = BytesStart::new("xbrli:context");
    context.push_attribute(("id", CONTEXT_ID));
    emit(Event::Start(context))?;
    emit(Event::Start(BytesStart::new("xbrli:entity")))?;
    let mut identifier = BytesStart::new("xbrli:identifier");
    identifier.push_attribute(("scheme", entity.scheme()));
    emit(Event::Start(identifier))?;
    emit(Event::Text(BytesText::new(entity.identifier())))?;
    emit(Event::End(BytesEnd::new("xbrli:identifier")))?;
    emit(Event::End(BytesEnd::new("xbrli:entity")))?;
    emit(Event::Start(BytesStart::new("xbrli:period")))?;
    emit(Event::Start(BytesStart::new("xbrli:instant")))?;
    let instant = report
        .generated_at
        .to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true);
    emit(Event::Text(BytesText::new(&instant)))?;
    emit(Event::End(BytesEnd::new("xbrli:instant")))?;
    emit(Event::End(BytesEnd::new("xbrli:period")))?;
    emit(Event::End(BytesEnd::new("xbrli:context")))?;

    let mut unit = BytesStart::new("xbrli:unit");
    unit.push_attribute(("id", UNIT_ID));
    emit(Event::Start(unit))?;
    emit(Event::Start(BytesStart::new("xbrli:measure")))?;
    emit(Event::Text(BytesText::new("xbrli:pure")))?;
    emit(Event::End(BytesEnd::new("xbrli:measure")))?;
    emit(Event::End(BytesEnd::new("xbrli:unit")))?;

    let counts = [
        ("TotalDecisions", report.total_decisions),
        ("AutomaticDecisions", report.automatic_decisions),
        ("DiscretionaryDecisions", report.discretionary_decisions),
        ("HumanOverrides", report.human_overrides),
    ];
    for (concept, value) in counts {
        let name = format!("lgl:{concept}");
        let mut fact = BytesStart::new(name.as_str());
        fact.push_attribute(("contextRef", CONTEXT_ID));
        fact.push_attribute(("unitRef", UNIT_ID));
        fact.push_attribute(("decimals", "INF"));
        emit(Event::Start(fact))?;
        emit(Event::Text(BytesText::new(&value.to_string())))?;
        emit(Event::End(BytesEnd::new(name.as_str())))?;
    }
    let mut fact = BytesStart::new("lgl:IntegrityVerified");
    fact.push_attribute(("contextRef", CONTEXT_ID));
    emit(Event::Start(fact))?;
    emit(Event::Text(BytesText::new(if report.integrity_verified {
        "true"
    } else {
        "false"
    })))?;
    emit(Event::End(BytesEnd::new("lgl:IntegrityVerified")))?;
    emit(Event::End(BytesEnd::new("xbrli:xbrl")))?;
    String::from_utf8(w.into_inner().into_inner()).map_err(xml_error)
}

// ---------------------------------------------------------------------------
// Reading
// ---------------------------------------------------------------------------

/// A parsed element with resolved namespaces.
#[derive(Debug, Clone)]
struct Node {
    ns: Option<String>,
    local: String,
    attrs: Vec<(Option<String>, String, String)>,
    children: Vec<Node>,
    text: String,
    prefixes: BTreeMap<String, String>,
}

impl Node {
    fn is(&self, ns: &str, local: &str) -> bool {
        self.ns.as_deref() == Some(ns) && self.local == local
    }

    fn attr(&self, ns: Option<&str>, local: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(n, l, _)| n.as_deref() == ns && l == local)
            .map(|(_, _, v)| v.as_str())
    }

    fn child(&self, ns: &str, local: &str) -> Option<&Node> {
        self.children.iter().find(|c| c.is(ns, local))
    }

    /// Resolves a QName written in content (`prefix:local`).
    fn resolve_qname(&self, qname: &str) -> Option<(String, String)> {
        let qname = qname.trim();
        match qname.split_once(':') {
            Some((prefix, local)) => self
                .prefixes
                .get(prefix)
                .map(|ns| (ns.clone(), local.to_string())),
            None => self
                .prefixes
                .get("")
                .map(|ns| (ns.clone(), qname.to_string())),
        }
    }
}

fn invalid(what: impl std::fmt::Display) -> AuditError {
    AuditError::InvalidRecord(format!("invalid XBRL: {what}"))
}

struct Raw {
    name: String,
    attrs: Vec<(String, String)>,
}

fn raw_start(e: &BytesStart<'_>) -> AuditResult<Raw> {
    let name = std::str::from_utf8(e.name().as_ref())
        .map_err(invalid)?
        .to_string();
    let mut attrs: Vec<(String, String)> = Vec::new();
    for attr in e.attributes() {
        let attr = attr.map_err(invalid)?;
        let key = std::str::from_utf8(attr.key.as_ref())
            .map_err(invalid)?
            .to_string();
        if attrs.iter().any(|(k, _)| *k == key) {
            return Err(invalid(format!("duplicate attribute {key:?} on <{name}>")));
        }
        let value = attr
            .normalized_value(quick_xml::XmlVersion::Explicit1_0)
            .map_err(invalid)?
            .into_owned();
        attrs.push((key, value));
    }
    Ok(Raw { name, attrs })
}

fn split(name: &str) -> (&str, &str) {
    name.split_once(':').unwrap_or(("", name))
}

fn resolve(raw: Raw, parent: Option<&BTreeMap<String, String>>) -> AuditResult<Node> {
    let mut prefixes = parent.cloned().unwrap_or_default();
    let mut plain = Vec::new();
    for (key, value) in raw.attrs {
        if key == "xmlns" {
            prefixes.insert(String::new(), value);
        } else if let Some(prefix) = key.strip_prefix("xmlns:") {
            prefixes.insert(prefix.to_string(), value);
        } else {
            plain.push((key, value));
        }
    }
    let lookup = |prefix: &str| -> AuditResult<Option<String>> {
        if prefix.is_empty() {
            return Ok(None);
        }
        if prefix == "xml" {
            return Ok(Some("http://www.w3.org/XML/1998/namespace".to_string()));
        }
        prefixes
            .get(prefix)
            .cloned()
            .map(Some)
            .ok_or_else(|| invalid(format!("undeclared namespace prefix {prefix:?}")))
    };
    let (prefix, local) = split(&raw.name);
    let ns = if prefix.is_empty() {
        prefixes.get("").cloned()
    } else {
        lookup(prefix)?
    };
    let mut attrs = Vec::new();
    for (key, value) in plain {
        let (p, l) = split(&key);
        attrs.push((lookup(p)?, l.to_string(), value));
    }
    Ok(Node {
        ns,
        local: local.to_string(),
        attrs,
        children: Vec::new(),
        text: String::new(),
        prefixes,
    })
}

/// Parses a document into a tree with resolved namespaces, bounded in size,
/// depth and element count; DTDs are refused.
fn parse(xml: &str) -> AuditResult<Node> {
    use quick_xml::Reader;
    if xml.len() > MAX_INSTANCE_BYTES {
        return Err(invalid(format!(
            "document larger than {MAX_INSTANCE_BYTES} bytes"
        )));
    }
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(false);
    let mut stack: Vec<(String, Node)> = Vec::new();
    let mut root: Option<Node> = None;
    let mut elements = 0usize;

    fn attach(
        stack: &mut [(String, Node)],
        root: &mut Option<Node>,
        node: Node,
    ) -> AuditResult<()> {
        if let Some((_, parent)) = stack.last_mut() {
            parent.children.push(node);
            Ok(())
        } else if root.is_none() {
            *root = Some(node);
            Ok(())
        } else {
            Err(invalid("more than one root element"))
        }
    }

    loop {
        let event = reader.read_event().map_err(invalid)?;
        match event {
            Event::Start(ref e) | Event::Empty(ref e) => {
                elements += 1;
                if stack.len() >= MAX_DEPTH || elements > MAX_ELEMENTS {
                    return Err(invalid("document too deep or too large"));
                }
                if root.is_some() && stack.is_empty() {
                    return Err(invalid("more than one root element"));
                }
                let raw = raw_start(e)?;
                let name = raw.name.clone();
                let node = resolve(raw, stack.last().map(|(_, n)| &n.prefixes))?;
                if matches!(event, Event::Start(_)) {
                    stack.push((name, node));
                } else {
                    attach(&mut stack, &mut root, node)?;
                }
            }
            Event::End(ref e) => {
                let qname = e.name();
                let name = std::str::from_utf8(qname.as_ref()).map_err(invalid)?;
                let (open, node) = stack
                    .pop()
                    .ok_or_else(|| invalid(format!("unexpected </{name}>")))?;
                if open != name {
                    return Err(invalid(format!("</{name}> closes <{open}>")));
                }
                attach(&mut stack, &mut root, node)?;
            }
            Event::Text(ref e) => {
                let fragment = e.decode().map_err(invalid)?;
                match stack.last_mut() {
                    Some((_, node)) => node.text.push_str(&fragment),
                    None if fragment.trim().is_empty() => {}
                    None => return Err(invalid("text outside the root element")),
                }
            }
            Event::CData(ref e) => {
                let fragment = e.decode().map_err(invalid)?;
                match stack.last_mut() {
                    Some((_, node)) => node.text.push_str(&fragment),
                    None => return Err(invalid("CDATA outside the root element")),
                }
            }
            Event::GeneralRef(ref e) => {
                let replacement = match e.resolve_char_ref().map_err(invalid)? {
                    Some(ch) => ch.to_string(),
                    None => {
                        let name = e.decode().map_err(invalid)?;
                        quick_xml::escape::resolve_predefined_entity(&name)
                            .map(str::to_string)
                            .ok_or_else(|| invalid(format!("unknown entity &{name};")))?
                    }
                };
                match stack.last_mut() {
                    Some((_, node)) => node.text.push_str(&replacement),
                    None => return Err(invalid("entity reference outside the root element")),
                }
            }
            Event::DocType(_) => return Err(invalid("document type declarations are refused")),
            Event::Eof => break,
            _ => {}
        }
    }
    if !stack.is_empty() {
        return Err(invalid("unclosed element"));
    }
    root.ok_or_else(|| invalid("no root element"))
}

/// The item types of the bundled taxonomy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ItemType {
    NonNegativeInteger,
    Boolean,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PeriodType {
    Instant,
    Duration,
}

/// The concepts declared by the bundled taxonomy.
fn taxonomy_concepts() -> AuditResult<BTreeMap<String, (ItemType, PeriodType)>> {
    let schema = parse(TAXONOMY_XSD)?;
    if !schema.is(XSD_NAMESPACE, "schema")
        || schema.attr(None, "targetNamespace") != Some(TAXONOMY_NAMESPACE)
    {
        return Err(invalid(
            "the bundled taxonomy is not a schema for its namespace",
        ));
    }
    let mut concepts = BTreeMap::new();
    for element in schema
        .children
        .iter()
        .filter(|c| c.is(XSD_NAMESPACE, "element"))
    {
        let name = element
            .attr(None, "name")
            .ok_or_else(|| invalid("taxonomy element without a name"))?;
        let ty = element
            .attr(None, "type")
            .and_then(|t| element.resolve_qname(t))
            .ok_or_else(|| invalid(format!("taxonomy element {name} without a type")))?;
        let item = match (ty.0.as_str(), ty.1.as_str()) {
            (XBRLI_NAMESPACE, "nonNegativeIntegerItemType") => ItemType::NonNegativeInteger,
            (XBRLI_NAMESPACE, "booleanItemType") => ItemType::Boolean,
            _ => return Err(invalid(format!("taxonomy element {name}: unknown type"))),
        };
        let period = match element.attr(Some(XBRLI_NAMESPACE), "periodType") {
            Some("instant") => PeriodType::Instant,
            Some("duration") => PeriodType::Duration,
            _ => {
                return Err(invalid(format!(
                    "taxonomy element {name} without a period type"
                )));
            }
        };
        concepts.insert(name.to_string(), (item, period));
    }
    Ok(concepts)
}

/// What [`validate_instance`] read from a valid instance.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct XbrlFacts {
    /// The entity of the (single) context.
    pub entity: XbrlEntity,
    /// The instant of that context, as written.
    pub instant: String,
    /// The facts by concept name (without namespace), values as written
    /// (trimmed).
    pub facts: BTreeMap<String, String>,
}

struct Context {
    entity: XbrlEntity,
    instant: Option<String>,
}

fn parse_context(node: &Node) -> AuditResult<Context> {
    let entity = node
        .child(XBRLI_NAMESPACE, "entity")
        .and_then(|e| e.child(XBRLI_NAMESPACE, "identifier"))
        .ok_or_else(|| invalid("context without an entity identifier"))?;
    let scheme = entity
        .attr(None, "scheme")
        .ok_or_else(|| invalid("entity identifier without a scheme"))?;
    let entity = XbrlEntity::new(scheme, entity.text.trim()).map_err(invalid)?;
    let period = node
        .child(XBRLI_NAMESPACE, "period")
        .ok_or_else(|| invalid("context without a period"))?;
    let instant = match period.child(XBRLI_NAMESPACE, "instant") {
        Some(i) => {
            let text = i.text.trim();
            let ok = chrono::DateTime::parse_from_rfc3339(text).is_ok()
                || chrono::NaiveDate::parse_from_str(text, "%Y-%m-%d").is_ok();
            if !ok {
                return Err(invalid(format!(
                    "instant {text:?} is not a date or date-time"
                )));
            }
            Some(text.to_string())
        }
        None => {
            let start = period.child(XBRLI_NAMESPACE, "startDate");
            let end = period.child(XBRLI_NAMESPACE, "endDate");
            let forever = period.child(XBRLI_NAMESPACE, "forever");
            if !(start.is_some() && end.is_some() || forever.is_some()) {
                return Err(invalid("period is neither an instant nor a duration"));
            }
            None
        }
    };
    Ok(Context { entity, instant })
}

/// Validates an XBRL instance against the bundled taxonomy (see the module
/// documentation) and returns its facts.
///
/// # Errors
///
/// [`AuditError::InvalidRecord`] naming the first rule the instance breaks.
pub fn validate_instance(instance: &str) -> AuditResult<XbrlFacts> {
    let concepts = taxonomy_concepts()?;
    let root = parse(instance)?;
    if !root.is(XBRLI_NAMESPACE, "xbrl") {
        return Err(invalid("the root element is not xbrli:xbrl"));
    }
    let schema_refs: Vec<&Node> = root
        .children
        .iter()
        .filter(|c| c.is(LINK_NAMESPACE, "schemaRef"))
        .collect();
    match schema_refs.as_slice() {
        [r] if r.attr(Some(XLINK_NAMESPACE), "type") == Some("simple")
            && r.attr(Some(XLINK_NAMESPACE), "href") == Some(TAXONOMY_FILE_NAME) => {}
        [] => return Err(invalid("no link:schemaRef")),
        _ => {
            return Err(invalid(format!(
                "expected one simple link:schemaRef to {TAXONOMY_FILE_NAME}"
            )));
        }
    }

    let mut contexts: BTreeMap<String, Context> = BTreeMap::new();
    let mut units: BTreeMap<String, ()> = BTreeMap::new();
    for child in &root.children {
        if child.is(XBRLI_NAMESPACE, "context") {
            let id = child
                .attr(None, "id")
                .ok_or_else(|| invalid("context without an id"))?;
            if contexts
                .insert(id.to_string(), parse_context(child)?)
                .is_some()
            {
                return Err(invalid(format!("duplicate context id {id}")));
            }
        } else if child.is(XBRLI_NAMESPACE, "unit") {
            let id = child
                .attr(None, "id")
                .ok_or_else(|| invalid("unit without an id"))?;
            let measure = child
                .child(XBRLI_NAMESPACE, "measure")
                .ok_or_else(|| invalid(format!("unit {id} without a measure")))?;
            if measure.resolve_qname(&measure.text).is_none() {
                return Err(invalid(format!(
                    "unit {id}: measure is not a resolvable QName"
                )));
            }
            if units.insert(id.to_string(), ()).is_some() {
                return Err(invalid(format!("duplicate unit id {id}")));
            }
        }
    }

    let mut facts = BTreeMap::new();
    let mut fact_context: Option<&str> = None;
    for child in &root.children {
        if child.is(LINK_NAMESPACE, "schemaRef")
            || child.is(XBRLI_NAMESPACE, "context")
            || child.is(XBRLI_NAMESPACE, "unit")
        {
            continue;
        }
        if child.ns.as_deref() != Some(TAXONOMY_NAMESPACE) {
            return Err(invalid(format!(
                "element {} is not part of the taxonomy",
                child.local
            )));
        }
        let (item, period) = concepts
            .get(&child.local)
            .copied()
            .ok_or_else(|| invalid(format!("concept {} is not declared", child.local)))?;
        let context_ref = child
            .attr(None, "contextRef")
            .ok_or_else(|| invalid(format!("fact {} without contextRef", child.local)))?;
        let context = contexts.get(context_ref).ok_or_else(|| {
            invalid(format!(
                "fact {}: unknown context {context_ref}",
                child.local
            ))
        })?;
        if period == PeriodType::Instant && context.instant.is_none() {
            return Err(invalid(format!(
                "fact {} needs an instant context",
                child.local
            )));
        }
        let value = child.text.trim();
        match item {
            ItemType::NonNegativeInteger => {
                let unit = child.attr(None, "unitRef").ok_or_else(|| {
                    invalid(format!("numeric fact {} without unitRef", child.local))
                })?;
                if !units.contains_key(unit) {
                    return Err(invalid(format!(
                        "fact {}: unknown unit {unit}",
                        child.local
                    )));
                }
                let decimals = child.attr(None, "decimals");
                let precision = child.attr(None, "precision");
                let lexical_ok = |v: &str| v == "INF" || v.parse::<i64>().is_ok();
                match (decimals, precision) {
                    (Some(d), None) if lexical_ok(d) => {}
                    (None, Some(p)) if p == "INF" || p.parse::<u64>().is_ok() => {}
                    _ => {
                        return Err(invalid(format!(
                            "numeric fact {} needs exactly one valid decimals or precision",
                            child.local
                        )));
                    }
                }
                let digits = value.strip_prefix('+').unwrap_or(value);
                if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(invalid(format!(
                        "fact {}: {value:?} is not a non-negative integer",
                        child.local
                    )));
                }
            }
            ItemType::Boolean => {
                if child.attr(None, "unitRef").is_some() {
                    return Err(invalid(format!("boolean fact {} has a unit", child.local)));
                }
                if !matches!(value, "true" | "false" | "1" | "0") {
                    return Err(invalid(format!(
                        "fact {}: {value:?} is not a boolean",
                        child.local
                    )));
                }
            }
        }
        if facts
            .insert(child.local.clone(), value.to_string())
            .is_some()
        {
            return Err(invalid(format!("fact {} appears twice", child.local)));
        }
        match fact_context {
            None => fact_context = Some(context_ref),
            Some(c) if c == context_ref => {}
            Some(_) => {
                return Err(invalid("facts refer to more than one context"));
            }
        }
    }
    let context_id = fact_context.ok_or_else(|| invalid("the instance has no facts"))?;
    let context = contexts
        .remove(context_id)
        .ok_or_else(|| invalid("the facts' context is missing"))?;
    Ok(XbrlFacts {
        entity: context.entity,
        instant: context.instant.unwrap_or_default(),
        facts,
    })
}
