//! The functions of SPARQL 1.1, the XSD casts and those of GeoSPARQL.

use super::QueryError;
use super::budget::length;
use super::eval::{Evaluation, NoValue};
use super::expr::{Value, boolean, effective};
use super::value::{Arithmetic, Number, Rounding, compare, equal};
use crate::geometry::Shape;
use crate::geosparql::SpatialRelation;
use oxixml_model::{Literal, NamedNode, NamedNodeRef, Term, vocab::xsd};
use oxixml_xsd::{Date, DateTime, Decimal, Double, Float, Integer};
use std::cmp::Ordering;
use std::rc::Rc;
use std::str::FromStr;

const BUILT_IN: &str = "http://www.w3.org/ns/sparql#";
const XSD: &str = "http://www.w3.org/2001/XMLSchema#";
const GEOF: &str = "http://www.opengis.net/def/function/geosparql/";
const WKT: &str = "http://www.opengis.net/ont/geosparql#wktLiteral";
const METRE: &str = "http://www.opengis.net/def/uom/OGC/1.0/metre";

/// The size that a compiled pattern may have.
const REGEX_BYTES: usize = 1 << 20;
/// What compiling one costs.
const REGEX_STEPS: u64 = 100;

fn simple(text: impl Into<String>) -> Term {
    Literal::new_simple_literal(text.into()).into()
}

fn typed(text: impl ToString, datatype: NamedNodeRef<'_>) -> Term {
    Literal::new_typed_literal(text.to_string(), datatype).into()
}

fn integer(value: usize) -> Term {
    typed(value, xsd::INTEGER)
}

fn literal(term: &Term) -> Result<&Literal, NoValue> {
    match term {
        Term::Literal(literal) => Ok(literal),
        _ => Err(NoValue::Error),
    }
}

/// A string argument: a plain or a language-tagged string.
fn text(term: &Term) -> Result<&Literal, NoValue> {
    let literal = literal(term)?;
    if literal.datatype() == xsd::STRING || literal.language().is_some() {
        Ok(literal)
    } else {
        Err(NoValue::Error)
    }
}

/// An argument that has to be a string without a language.
fn plain(term: &Term) -> Result<&str, NoValue> {
    let literal = literal(term)?;
    if literal.datatype() == xsd::STRING {
        Ok(literal.value())
    } else {
        Err(NoValue::Error)
    }
}

/// Two strings the string functions may take together.
fn compatible<'t>(a: &'t Term, b: &'t Term) -> Result<(&'t Literal, &'t str), NoValue> {
    let (a, b) = (text(a)?, text(b)?);
    if b.language().is_none() || a.language() == b.language() {
        Ok((a, b.value()))
    } else {
        Err(NoValue::Error)
    }
}

/// A string with the language of the argument it was made from.
fn like(origin: &Literal, value: impl Into<String>) -> Value {
    match origin.language() {
        None => Ok(simple(value)),
        Some(language) => Literal::new_language_tagged_literal(value.into(), language)
            .map(Into::into)
            .map_err(|_| NoValue::Error),
    }
}

fn number(term: &Term) -> Result<Number, NoValue> {
    Number::of_term(term).ok_or(NoValue::Error)
}

fn date_time(term: &Term) -> Result<DateTime, NoValue> {
    let literal = literal(term)?;
    if literal.datatype() == xsd::DATE_TIME {
        DateTime::from_str(literal.value()).map_err(|_| NoValue::Error)
    } else if literal.datatype() == xsd::DATE {
        let date = Date::from_str(literal.value()).map_err(|_| NoValue::Error)?;
        DateTime::try_from(date).map_err(|_| NoValue::Error)
    } else {
        Err(NoValue::Error)
    }
}

fn ordering(a: &Term, b: &Term, wanted: &[Ordering]) -> Value {
    let ordering = compare(a, b).ok_or(NoValue::Error)?;
    Ok(boolean(ordering.is_some_and(|o| wanted.contains(&o))))
}

fn arithmetic(a: &Term, operation: Arithmetic, b: &Term) -> Value {
    number(a)?
        .arithmetic(operation, number(b)?)
        .map(Number::to_term)
        .ok_or(NoValue::Error)
}

fn rounded(term: &Term, how: Rounding) -> Value {
    number(term)?
        .round(how)
        .map(Number::to_term)
        .ok_or(NoValue::Error)
}

/// RFC 4647 basic filtering.
fn language_matches(tag: &str, range: &str) -> bool {
    if range == "*" {
        return !tag.is_empty();
    }
    let (tag, range) = (tag.to_ascii_lowercase(), range.to_ascii_lowercase());
    tag == range
        || (!range.is_empty()
            && tag
                .strip_prefix(&range)
                .is_some_and(|rest| rest.starts_with('-')))
}

/// `SUBSTR`: positions count from 1 and are rounded, as in XPath.
fn substring(origin: &Literal, start: &Term, length: Option<&Term>) -> Value {
    let double = |term: &Term| -> Result<f64, NoValue> {
        match cast_double(literal(term)?) {
            Some(value) => Ok(f64::from(value)),
            None => Err(NoValue::Error),
        }
    };
    let round = |value: f64| (value + 0.5).floor();
    let first = round(double(start)?);
    let end = match length {
        None => f64::INFINITY,
        Some(length) => first + round(double(length)?),
    };
    let mut position = 0.0;
    let part: String = origin
        .value()
        .chars()
        .filter(|_| {
            position += 1.0;
            position >= first && position < end
        })
        .collect();
    like(origin, part)
}

fn cast_double(literal: &Literal) -> Option<Double> {
    let datatype = literal.datatype();
    if datatype == xsd::STRING || Number::of(literal).is_some() {
        Double::from_str(literal.value()).ok()
    } else if datatype == xsd::BOOLEAN {
        truth_value(literal).map(|b| Double::from(f64::from(u8::from(b))))
    } else {
        None
    }
}

fn truth_value(literal: &Literal) -> Option<bool> {
    match literal.value() {
        "true" | "1" => Some(true),
        "false" | "0" => Some(false),
        _ => None,
    }
}

fn cast(target: &str, term: &Term) -> Option<Term> {
    let source = match term {
        Term::NamedNode(node) if target == "string" => return Some(simple(node.as_str())),
        Term::Literal(literal) => literal,
        _ => return None,
    };
    let text = source.value().trim();
    let from_text = source.datatype() == xsd::STRING;
    let from_boolean = source.datatype() == xsd::BOOLEAN;
    let number = Number::of(source);
    if from_boolean && truth_value(source).is_none() {
        return None;
    }
    let truth = if from_boolean {
        truth_value(source)
    } else {
        None
    };
    match target {
        "string" if source.language().is_none() => Some(simple(source.value())),
        "boolean" => {
            let value = if let Some(number) = number {
                number.is_true()
            } else if from_text || from_boolean {
                truth_value(source)?
            } else {
                return None;
            };
            Some(boolean(value))
        }
        "integer" => {
            let value = match (number, truth) {
                (Some(Number::Integer(v)), _) => v,
                (Some(Number::Decimal(v)), _) => truncated(v)?,
                (Some(Number::Float(v)), _) => truncated(Decimal::try_from(v).ok()?)?,
                (Some(Number::Double(v)), _) => truncated(Decimal::try_from(v).ok()?)?,
                (None, Some(truth)) => Integer::from(truth),
                (None, None) if from_text => Integer::from_str(text).ok()?,
                (None, None) => return None,
            };
            Some(typed(value, xsd::INTEGER))
        }
        "decimal" => {
            let value = match (number, truth) {
                (Some(Number::Integer(v)), _) => Decimal::from(v),
                (Some(Number::Decimal(v)), _) => v,
                (Some(Number::Float(v)), _) => Decimal::try_from(v).ok()?,
                (Some(Number::Double(v)), _) => Decimal::try_from(v).ok()?,
                (None, Some(truth)) => Decimal::from(truth),
                (None, None) if from_text => Decimal::from_str(text).ok()?,
                (None, None) => return None,
            };
            Some(typed(value, xsd::DECIMAL))
        }
        "double" => cast_double(source).map(|v| typed(v, xsd::DOUBLE)),
        "float" => {
            let value = if let Some(Number::Float(v)) = number {
                v
            } else {
                Float::from(cast_double(source)?)
            };
            Some(typed(value, xsd::FLOAT))
        }
        "dateTime" if from_text => Some(typed(DateTime::from_str(text).ok()?, xsd::DATE_TIME)),
        "dateTime" => Some(typed(date_time(term).ok()?, xsd::DATE_TIME)),
        "date" if from_text => Some(typed(Date::from_str(text).ok()?, xsd::DATE)),
        "date" => Some(typed(
            Date::try_from(date_time(term).ok()?).ok()?,
            xsd::DATE,
        )),
        _ => None,
    }
}

/// Rounds towards zero.
fn truncated(value: Decimal) -> Option<Integer> {
    let whole = if value < Decimal::from(0) {
        value.checked_ceil()?
    } else {
        value.checked_floor()?
    };
    Integer::try_from(whole).ok()
}

/// A part of the replacement string of XPath.
enum Piece {
    Text(String),
    Group(usize),
}

/// The parts of a replacement string (`$1`, `\$`, `\\`).
fn replacement(text: &str) -> Option<Vec<Piece>> {
    let mut pieces = Vec::new();
    let mut plain = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => plain.push(chars.next_if(|c| matches!(c, '$' | '\\'))?),
            '$' => {
                let group = chars.next()?.to_digit(10)?;
                pieces.push(Piece::Text(std::mem::take(&mut plain)));
                pieces.push(Piece::Group(usize::try_from(group).ok()?));
            }
            c => plain.push(c),
        }
    }
    pieces.push(Piece::Text(plain));
    Some(pieces)
}

/// At most the bytes that a function makes of its arguments. `REPLACE`
/// counts its own.
fn output_bound(name: &str, arguments: &[Term]) -> usize {
    let changed_case = |c: char, upper: bool| -> usize {
        if upper {
            c.to_uppercase().map(char::len_utf8).sum()
        } else {
            c.to_lowercase().map(char::len_utf8).sum()
        }
    };
    let made = match (name.strip_prefix(BUILT_IN), arguments) {
        (Some("replace"), _) => 0,
        (Some(name @ ("ucase" | "lcase")), [Term::Literal(a)]) => a
            .value()
            .chars()
            .map(|c| changed_case(c, name == "ucase"))
            .sum(),
        (Some("encodeForUri"), [a]) => length(a).saturating_mul(3),
        _ => arguments.iter().map(length).sum(),
    };
    // Digests, numbers and dates are longer than what they are made of.
    made.saturating_add(128)
}

fn unsupported(what: impl std::fmt::Display) -> NoValue {
    NoValue::Fatal(QueryError::Unsupported(what.to_string()))
}

impl Evaluation<'_> {
    #[inline(never)]
    pub(super) fn call(&self, name: &str, arguments: &[Term]) -> Value {
        self.budget.make(output_bound(name, arguments))?;
        if let Some(local) = name.strip_prefix(BUILT_IN) {
            return self.built_in(local, arguments);
        }
        if let Some(target) = name.strip_prefix(XSD)
            && matches!(
                target,
                "string"
                    | "boolean"
                    | "integer"
                    | "decimal"
                    | "float"
                    | "double"
                    | "dateTime"
                    | "date"
            )
        {
            return match arguments {
                [term] => cast(target, term).ok_or(NoValue::Error),
                _ => Err(NoValue::Error),
            };
        }
        if let Some(local) = name.strip_prefix(GEOF) {
            return self.geometric(local, arguments);
        }
        Err(unsupported(format!("the function <{name}>")))
    }

    fn built_in(&self, name: &str, arguments: &[Term]) -> Value {
        match (name, arguments) {
            ("equals", [a, b]) => equal(a, b).map(boolean).ok_or(NoValue::Error),
            ("not-equals", [a, b]) => equal(a, b).map(|e| boolean(!e)).ok_or(NoValue::Error),
            ("sameTerm", [a, b]) => Ok(boolean(a == b)),
            ("less-than", [a, b]) => ordering(a, b, &[Ordering::Less]),
            ("greater-than", [a, b]) => ordering(a, b, &[Ordering::Greater]),
            ("less-than-or-equal", [a, b]) => ordering(a, b, &[Ordering::Less, Ordering::Equal]),
            ("greater-than-or-equal", [a, b]) => {
                ordering(a, b, &[Ordering::Greater, Ordering::Equal])
            }
            ("add", [a, b]) => arithmetic(a, Arithmetic::Add, b),
            ("subtract", [a, b]) => arithmetic(a, Arithmetic::Subtract, b),
            ("multiply", [a, b]) => arithmetic(a, Arithmetic::Multiply, b),
            ("divide", [a, b]) => arithmetic(a, Arithmetic::Divide, b),
            ("unary-plus", [a]) => number(a).map(Number::to_term),
            ("unary-minus", [a]) => number(a)?
                .negate()
                .map(Number::to_term)
                .ok_or(NoValue::Error),
            ("logical-not", [a]) => Ok(boolean(!effective(a)?)),
            ("abs", [a]) => rounded(a, Rounding::Absolute),
            ("round", [a]) => rounded(a, Rounding::Nearest),
            ("ceil", [a]) => rounded(a, Rounding::Up),
            ("floor", [a]) => rounded(a, Rounding::Down),
            ("isIRI" | "isURI", [a]) => Ok(boolean(matches!(a, Term::NamedNode(_)))),
            ("isBlank", [a]) => Ok(boolean(matches!(a, Term::BlankNode(_)))),
            ("isLiteral", [a]) => Ok(boolean(matches!(a, Term::Literal(_)))),
            ("isNumeric", [a]) => Ok(boolean(Number::of_term(a).is_some())),
            ("str", [Term::NamedNode(node)]) => Ok(simple(node.as_str())),
            ("str", [a]) => Ok(simple(literal(a)?.value())),
            ("lang", [a]) => Ok(simple(literal(a)?.language().unwrap_or(""))),
            ("langMatches", [a, b]) => Ok(boolean(language_matches(plain(a)?, plain(b)?))),
            ("datatype", [a]) => Ok(literal(a)?.datatype().into_owned().into()),
            ("iri" | "uri", [Term::NamedNode(node)]) => Ok(node.clone().into()),
            ("iri" | "uri", [a]) => self.iri(plain(a)?),
            ("bnode", []) => Ok(self.fresh_blank()?),
            ("bnode", _) => Err(unsupported("BNODE with an argument")),
            ("strdt", [a, Term::NamedNode(datatype)]) => Ok(typed(plain(a)?, datatype.as_ref())),
            ("strlang", [a, b]) => Literal::new_language_tagged_literal(plain(a)?, plain(b)?)
                .map(Into::into)
                .map_err(|_| NoValue::Error),
            ("strlen", [a]) => Ok(integer(text(a)?.value().chars().count())),
            ("substr", [a, start]) => substring(text(a)?, start, None),
            ("substr", [a, start, length]) => substring(text(a)?, start, Some(length)),
            ("ucase", [a]) => like(text(a)?, text(a)?.value().to_uppercase()),
            ("lcase", [a]) => like(text(a)?, text(a)?.value().to_lowercase()),
            ("strstarts", [a, b]) => {
                compatible(a, b).map(|(a, b)| boolean(a.value().starts_with(b)))
            }
            ("strends", [a, b]) => compatible(a, b).map(|(a, b)| boolean(a.value().ends_with(b))),
            ("contains", [a, b]) => compatible(a, b).map(|(a, b)| boolean(a.value().contains(b))),
            ("strbefore", [a, b]) => {
                let (a, b) = compatible(a, b)?;
                match a.value().find(b) {
                    Some(at) => like(a, &a.value()[..at]),
                    None => Ok(simple("")),
                }
            }
            ("strafter", [a, b]) => {
                let (a, b) = compatible(a, b)?;
                match a.value().find(b) {
                    Some(at) => like(a, &a.value()[at + b.len()..]),
                    None => Ok(simple("")),
                }
            }
            ("encodeForUri", [a]) => {
                let mut out = String::new();
                for byte in text(a)?.value().bytes() {
                    if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
                        out.push(char::from(byte));
                    } else {
                        out.push_str(&format!("%{byte:02X}"));
                    }
                }
                Ok(simple(out))
            }
            ("concat", parts) => {
                let mut out = String::new();
                let mut language = parts.first().and_then(|t| literal(t).ok()?.language());
                for part in parts {
                    let part = text(part)?;
                    if part.language() != language {
                        language = None;
                    }
                    out.push_str(part.value());
                }
                match language {
                    None => Ok(simple(out)),
                    Some(language) => Literal::new_language_tagged_literal(out, language)
                        .map(Into::into)
                        .map_err(|_| NoValue::Error),
                }
            }
            ("regex", [a, pattern]) => {
                let regex = self.regex(plain(pattern)?, "")?;
                Ok(boolean(regex.is_match(text(a)?.value())))
            }
            ("regex", [a, pattern, flags]) => {
                let regex = self.regex(plain(pattern)?, plain(flags)?)?;
                Ok(boolean(regex.is_match(text(a)?.value())))
            }
            ("replace", [a, pattern, with]) => self.replace(a, pattern, with, ""),
            ("replace", [a, pattern, with, flags]) => self.replace(a, pattern, with, plain(flags)?),
            ("now", []) => {
                let now = self.options.now.ok_or_else(|| {
                    NoValue::Fatal(QueryError::NotConfigured("the time of NOW()".to_string()))
                })?;
                Ok(typed(
                    now.to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true),
                    xsd::DATE_TIME,
                ))
            }
            ("rand", []) => {
                self.random(|random| typed(Double::from(random.gen_f64()), xsd::DOUBLE))
            }
            ("uuid" | "struuid", []) => {
                let uuid = self.random(|random| {
                    let bytes = u128::from(random.next_u64()) << 64 | u128::from(random.next_u64());
                    simple(
                        uuid::Builder::from_random_bytes(bytes.to_be_bytes())
                            .into_uuid()
                            .to_string(),
                    )
                })?;
                if name == "struuid" {
                    Ok(uuid)
                } else {
                    self.iri(&format!("urn:uuid:{}", plain(&uuid)?))
                }
            }
            ("year", [a]) => Ok(typed(date_time(a)?.year(), xsd::INTEGER)),
            ("month", [a]) => Ok(typed(date_time(a)?.month(), xsd::INTEGER)),
            ("day", [a]) => Ok(typed(date_time(a)?.day(), xsd::INTEGER)),
            ("hours", [a]) => Ok(typed(date_time(a)?.hour(), xsd::INTEGER)),
            ("minutes", [a]) => Ok(typed(date_time(a)?.minute(), xsd::INTEGER)),
            ("seconds", [a]) => Ok(typed(date_time(a)?.second(), xsd::DECIMAL)),
            ("timezone", [a]) => date_time(a)?
                .timezone()
                .map(|zone| typed(zone, xsd::DAY_TIME_DURATION))
                .ok_or(NoValue::Error),
            ("tz", [a]) => Ok(simple(
                date_time(a)?
                    .timezone_offset()
                    .map(|offset| offset.to_string())
                    .unwrap_or_default(),
            )),
            // Prescribed by SPARQL; nothing here relies on MD5 or SHA-1.
            ("md5", [a]) => Ok(simple(
                legalis_crypto::hash::legacy::legacy_md5(bytes(a)?).to_hex(),
            )),
            ("sha1", [a]) => Ok(simple(
                legalis_crypto::hash::legacy::legacy_sha1(bytes(a)?).to_hex(),
            )),
            ("sha256", [a]) => Ok(simple(legalis_crypto::hash::sha256(bytes(a)?).to_hex())),
            ("sha384", [a]) => Ok(simple(legalis_crypto::hash::sha384(bytes(a)?).to_hex())),
            ("sha512", [a]) => Ok(simple(legalis_crypto::hash::sha512(bytes(a)?).to_hex())),
            (name, arguments) => Err(unsupported(format!(
                "the function {name} with {} arguments",
                arguments.len()
            ))),
        }
    }

    fn iri(&self, text: &str) -> Value {
        if let Ok(node) = NamedNode::new(text) {
            return Ok(node.into());
        }
        let base = self.base.as_ref().ok_or(NoValue::Error)?;
        let reference = oxixml_iri::IriRef::parse(text).map_err(|_| NoValue::Error)?;
        let resolved = base.resolve(&reference).map_err(|_| NoValue::Error)?;
        NamedNode::new(resolved.as_str())
            .map(Into::into)
            .map_err(|_| NoValue::Error)
    }

    fn random(&self, make: impl FnOnce(&mut legalis_core::sim_rng::SimRng) -> Term) -> Value {
        match self.random.borrow_mut().as_mut() {
            Some(random) => Ok(make(random)),
            None => Err(NoValue::Fatal(QueryError::NotConfigured(
                "a seed for RAND(), UUID() and STRUUID()".to_string(),
            ))),
        }
    }

    fn regex(&self, pattern: &str, flags: &str) -> Result<Rc<regex::Regex>, NoValue> {
        let key = (pattern.to_string(), flags.to_string());
        if let Some(known) = self.regexes.borrow().get(&key) {
            return known.ok_or(NoValue::Error);
        }
        self.budget.steps(REGEX_STEPS)?;
        let literal = flags.contains('q');
        let source = if literal {
            regex::escape(pattern)
        } else {
            pattern.to_string()
        };
        let compiled = if flags.chars().all(|c| "ismxq".contains(c)) {
            regex::RegexBuilder::new(&source)
                .case_insensitive(flags.contains('i'))
                .dot_matches_new_line(flags.contains('s'))
                .multi_line(flags.contains('m'))
                .ignore_whitespace(flags.contains('x') && !literal)
                .size_limit(REGEX_BYTES)
                .build()
                .ok()
                .map(Rc::new)
        } else {
            None
        };
        let size = REGEX_BYTES + pattern.len();
        self.regexes
            .borrow_mut()
            .insert(key, compiled.clone(), size);
        compiled.ok_or(NoValue::Error)
    }

    fn replace(&self, term: &Term, pattern: &Term, with: &Term, flags: &str) -> Value {
        let origin = text(term)?;
        let regex = self.regex(plain(pattern)?, flags)?;
        // XPath forbids a pattern that matches the empty string.
        if regex.is_match("") {
            return Err(NoValue::Error);
        }
        let with = if flags.contains('q') {
            vec![Piece::Text(plain(with)?.to_string())]
        } else {
            replacement(plain(with)?).ok_or(NoValue::Error)?
        };
        let source = origin.value();
        let mut out = String::new();
        // Each part is allowed for before it is added.
        let mut add = |part: &str| -> Result<(), QueryError> {
            self.budget.make(part.len())?;
            out.push_str(part);
            Ok(())
        };
        let mut done = 0;
        for found in regex.captures_iter(source) {
            let Some(whole) = found.get(0) else {
                continue;
            };
            add(&source[done..whole.start()])?;
            done = whole.end();
            for piece in &with {
                match piece {
                    Piece::Text(text) => add(text)?,
                    Piece::Group(group) => {
                        add(found.get(*group).map_or("", |part| part.as_str()))?;
                    }
                }
            }
        }
        add(&source[done..])?;
        like(origin, out)
    }

    fn shape(&self, term: &Term) -> Result<Rc<Shape>, NoValue> {
        let literal = literal(term)?;
        if literal.datatype().as_str() != WKT {
            return Err(NoValue::Error);
        }
        if let Some(known) = self.shapes.borrow().get(literal.value()) {
            return known.ok_or(NoValue::Error);
        }
        let shape = Shape::parse(literal.value()).ok().map(Rc::new);
        // A coordinate takes 8 bytes and may be written with 2.
        let size = literal.value().len().saturating_mul(5);
        self.shapes
            .borrow_mut()
            .insert(literal.value().to_string(), shape.clone(), size);
        shape.ok_or(NoValue::Error)
    }

    fn geometric(&self, name: &str, arguments: &[Term]) -> Value {
        let relation = match name {
            "sfEquals" => Some(SpatialRelation::Equals),
            "sfDisjoint" => Some(SpatialRelation::Disjoint),
            "sfIntersects" => Some(SpatialRelation::Intersects),
            "sfTouches" => Some(SpatialRelation::Touches),
            "sfWithin" => Some(SpatialRelation::Within),
            "sfContains" => Some(SpatialRelation::Contains),
            "sfOverlaps" => Some(SpatialRelation::Overlaps),
            "sfCrosses" => Some(SpatialRelation::Crosses),
            _ => None,
        };
        // A literal that is no geometry is an error of the one solution;
        // something this engine cannot compute is one of the query.
        let failed = |e: crate::types::LodError| {
            if e.is_unsupported() {
                NoValue::Fatal(e.into_query_error())
            } else {
                NoValue::Error
            }
        };
        match (relation, name, arguments) {
            (Some(relation), _, [a, b]) => self
                .shape(a)?
                .relates(relation, self.shape(b)?.as_ref())
                .map(boolean)
                .map_err(failed),
            (None, "distance", [a, b, Term::NamedNode(unit)]) if unit.as_str() == METRE => self
                .shape(a)?
                .distance_metres(self.shape(b)?.as_ref())
                .map(|metres| typed(Double::from(metres), xsd::DOUBLE))
                .map_err(failed),
            (None, "distance", _) => Err(unsupported(format!(
                "geof:distance in other than <{METRE}>"
            ))),
            (None, "metricArea", [a]) => self
                .shape(a)?
                .area_square_metres()
                .map(|area| typed(Double::from(area), xsd::DOUBLE))
                .map_err(failed),
            _ => Err(unsupported(format!(
                "the function geof:{name} with {} arguments",
                arguments.len()
            ))),
        }
    }
}

impl crate::types::LodError {
    fn into_query_error(self) -> QueryError {
        QueryError::Unsupported(self.to_string())
    }
}

fn bytes(term: &Term) -> Result<&[u8], NoValue> {
    plain(term).map(str::as_bytes)
}
