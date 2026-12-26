//! LKIF (Legal Knowledge Interchange Format) import/export.
//!
//! LKIF is an XML-based standard for representing legal knowledge developed
//! as part of the ESTRELLA project. It supports:
//! - Legal rules and norms
//! - Legal cases and arguments
//! - Ontologies and domain models
//!
//! Reference: <http://www.estrellaproject.org/lkif-core/>

use crate::{
    ConversionReport, FormatExporter, FormatImporter, InteropError, InteropResult, LegalFormat,
    condition_expr, prose,
    xml_tree::{self, Element},
};
use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute};
use quick_xml::Writer;
use quick_xml::events::{BytesEnd, BytesStart, BytesText, Event};
use std::io::Cursor;

/// The predicate of a condition that LKIF has no predicate for; its argument
/// is the condition as an expression.
const EXPRESSION: &str = "legalis_expression";

/// LKIF importer.
pub struct LkifImporter;

impl LkifImporter {
    /// Creates a new LKIF importer.
    pub fn new() -> Self {
        Self
    }

    fn parse_rule(rule: &Element, n: usize, report: &mut ConversionReport) -> Statute {
        let id = rule
            .attribute("id")
            .map_or_else(|| format!("lkif_rule_{n}"), str::to_string);
        let title = ["label", "name", "title"]
            .iter()
            .find_map(|name| rule.text_of(name))
            .filter(|title| !title.is_empty())
            .unwrap_or_else(|| format!("LKIF Rule {n}"));

        let mut conditions = Vec::new();
        for body in rule.elements().filter(|e| e.is(&["body"])) {
            for element in body.elements() {
                match element.name.as_str() {
                    // Several elements of a body, or of one `and`, are the
                    // several preconditions of a statute.
                    "and" => conditions.extend(
                        element
                            .elements()
                            .map(|e| Self::parse_condition(e, 1, report)),
                    ),
                    _ => conditions.push(Self::parse_condition(element, 0, report)),
                }
            }
            let own = body.text_without(&["atom", "and", "or", "not"]);
            if !own.is_empty() {
                conditions.push(Self::kept(own, report));
            }
        }

        let head = rule.elements().find(|e| e.is(&["head"]));
        let atoms = head.map(|h| h.find_all(&["atom"])).unwrap_or_default();
        if atoms.len() > 1 {
            report.add_unsupported(format!(
                "rule '{id}' has {} conclusions; only the first is imported",
                atoms.len()
            ));
        }
        let effect_desc = match atoms.first().and_then(|a| a.attribute("pred")) {
            Some(pred) => pred.to_string(),
            None => {
                report.add_unsupported(format!("rule '{id}' has no conclusion"));
                "Legal effect".to_string()
            }
        };
        let words = effect_desc.replace('_', " ");
        let effect_type = if words.starts_with("revoke") {
            EffectType::Revoke
        } else {
            prose::modality(&words, &format!("the conclusion of '{id}'"), report)
        };

        let mut statute = Statute::new(&id, &title, Effect::new(effect_type, &effect_desc));
        statute.preconditions = conditions;
        statute
    }

    fn kept(text: String, report: &mut ConversionReport) -> Condition {
        report.add_unsupported(format!(
            "LKIF condition kept as text, no program can decide it: {text}"
        ));
        Condition::custom(text)
    }

    fn parse_condition(
        element: &Element,
        depth: usize,
        report: &mut ConversionReport,
    ) -> Condition {
        let operands: Vec<&Element> = element.elements().collect();
        let known = match element.name.as_str() {
            "and" | "or" => !operands.is_empty(),
            "not" => operands.len() == 1,
            _ => false,
        };
        if known && depth < legalis_core::MAX_CONDITION_DEPTH {
            let mut parsed = operands
                .into_iter()
                .map(|e| Self::parse_condition(e, depth + 1, report))
                .collect::<Vec<_>>()
                .into_iter()
                .rev();
            let join = |right: Condition, left: Condition| {
                if element.name == "or" {
                    Condition::Or(Box::new(left), Box::new(right))
                } else {
                    Condition::And(Box::new(left), Box::new(right))
                }
            };
            if let Some(last) = parsed.next() {
                return if element.name == "not" {
                    Condition::Not(Box::new(last))
                } else {
                    parsed.fold(last, join)
                };
            }
        }
        if element.name != "atom" {
            return Self::kept(format!("{} {}", element.name, element.text()), report);
        }
        let pred = element.attribute("pred").unwrap_or_default();
        let arguments: Vec<&str> = element
            .elements()
            .filter_map(|e| e.attribute("value"))
            .collect();
        if let (Some(operator), [value]) = (pred.strip_prefix("age_"), arguments.as_slice())
            && let Ok(value) = value.parse()
        {
            let operator = match operator {
                "gte" => Some(ComparisonOp::GreaterOrEqual),
                "gt" => Some(ComparisonOp::GreaterThan),
                "eq" => Some(ComparisonOp::Equal),
                "lt" => Some(ComparisonOp::LessThan),
                "lte" => Some(ComparisonOp::LessOrEqual),
                "neq" => Some(ComparisonOp::NotEqual),
                _ => None,
            };
            if let Some(operator) = operator {
                return Condition::Age { operator, value };
            }
        }
        if let (EXPRESSION, [expression]) = (pred, arguments.as_slice())
            && let Some(condition) = prose::expression(expression, report)
        {
            return condition;
        }
        let text = element.text();
        let mut words = vec![pred];
        words.extend(arguments);
        words.push(&text);
        words.retain(|w| !w.is_empty());
        Self::kept(words.join(" "), report)
    }

    /// Reads a part of a document, after a number of records.
    pub(crate) fn import_from(
        &self,
        source: &str,
        before: usize,
    ) -> InteropResult<(Vec<Statute>, ConversionReport)> {
        let mut report = ConversionReport::new(LegalFormat::LKIF, LegalFormat::Legalis);
        let document = xml_tree::read(source)?;
        let statutes: Vec<Statute> = document
            .find_all(&["rule"])
            .into_iter()
            .enumerate()
            .map(|(n, rule)| Self::parse_rule(rule, before + n, &mut report))
            .collect();
        report.statutes_converted = statutes.len();

        if statutes.is_empty() {
            report.add_warning("No rules found in LKIF document");
        }

        Ok((statutes, report))
    }
}

impl Default for LkifImporter {
    fn default() -> Self {
        Self::new()
    }
}

impl FormatImporter for LkifImporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::LKIF
    }

    fn import(&self, source: &str) -> InteropResult<(Vec<Statute>, ConversionReport)> {
        let (statutes, report) = self.import_from(source, 0)?;
        if statutes.is_empty() {
            crate::check_marks(self, source)?;
        }
        Ok((statutes, report))
    }

    fn validate(&self, source: &str) -> bool {
        source.contains("<lkif")
            || source.contains("<rule")
            || source.contains("http://www.estrellaproject.org")
    }
}

/// LKIF exporter.
pub struct LkifExporter;

impl LkifExporter {
    /// Creates a new LKIF exporter.
    pub fn new() -> Self {
        Self
    }

    fn write_atom(
        &self,
        writer: &mut Writer<Cursor<Vec<u8>>>,
        predicate: &str,
        args: &[&str],
    ) -> InteropResult<()> {
        let mut atom = BytesStart::new("atom");
        atom.push_attribute(("pred", predicate));
        writer
            .write_event(Event::Start(atom))
            .map_err(|e| InteropError::SerializationError(e.to_string()))?;

        for (i, arg) in args.iter().enumerate() {
            let mut var = BytesStart::new("var");
            var.push_attribute(("value", *arg));
            if i == 0 {
                var.push_attribute(("role", "subject"));
            }
            writer
                .write_event(Event::Empty(var))
                .map_err(|e| InteropError::SerializationError(e.to_string()))?;
        }

        writer
            .write_event(Event::End(BytesEnd::new("atom")))
            .map_err(|e| InteropError::SerializationError(e.to_string()))?;

        Ok(())
    }

    fn write_condition(
        &self,
        writer: &mut Writer<Cursor<Vec<u8>>>,
        condition: &Condition,
    ) -> InteropResult<()> {
        match condition {
            Condition::Age { operator, value } => {
                let op_str = match operator {
                    ComparisonOp::GreaterOrEqual => "gte",
                    ComparisonOp::GreaterThan => "gt",
                    ComparisonOp::Equal => "eq",
                    ComparisonOp::LessThan => "lt",
                    ComparisonOp::LessOrEqual => "lte",
                    ComparisonOp::NotEqual => "neq",
                };
                self.write_atom(writer, &format!("age_{}", op_str), &[&value.to_string()])?;
            }
            Condition::Geographic {
                region_type: _,
                region_id,
            } => {
                self.write_atom(writer, "resides_in", &[region_id])?;
            }
            Condition::Custom { description } => {
                self.write_atom(writer, description, &[])?;
            }
            Condition::And(left, right) => {
                writer
                    .write_event(Event::Start(BytesStart::new("and")))
                    .map_err(|e| InteropError::SerializationError(e.to_string()))?;
                self.write_condition(writer, left)?;
                self.write_condition(writer, right)?;
                writer
                    .write_event(Event::End(BytesEnd::new("and")))
                    .map_err(|e| InteropError::SerializationError(e.to_string()))?;
            }
            Condition::Or(left, right) => {
                writer
                    .write_event(Event::Start(BytesStart::new("or")))
                    .map_err(|e| InteropError::SerializationError(e.to_string()))?;
                self.write_condition(writer, left)?;
                self.write_condition(writer, right)?;
                writer
                    .write_event(Event::End(BytesEnd::new("or")))
                    .map_err(|e| InteropError::SerializationError(e.to_string()))?;
            }
            Condition::Not(cond) => {
                writer
                    .write_event(Event::Start(BytesStart::new("not")))
                    .map_err(|e| InteropError::SerializationError(e.to_string()))?;
                self.write_condition(writer, cond)?;
                writer
                    .write_event(Event::End(BytesEnd::new("not")))
                    .map_err(|e| InteropError::SerializationError(e.to_string()))?;
            }
            _ => {
                let written = condition_expr::write(condition)?;
                self.write_atom(writer, EXPRESSION, &[&written.text])?;
            }
        }
        Ok(())
    }
}

impl Default for LkifExporter {
    fn default() -> Self {
        Self::new()
    }
}

impl LkifExporter {
    /// Writes the document. Its report does not name every loss.
    fn render(&self, statutes: &[Statute]) -> InteropResult<(String, ConversionReport)> {
        let mut report = ConversionReport::new(LegalFormat::Legalis, LegalFormat::LKIF);
        let mut writer = Writer::new_with_indent(Cursor::new(Vec::new()), b' ', 2);

        // Write XML declaration
        writer
            .write_event(Event::Decl(quick_xml::events::BytesDecl::new(
                "1.0",
                Some("UTF-8"),
                None,
            )))
            .map_err(|e| InteropError::SerializationError(e.to_string()))?;

        // Write LKIF root element
        let mut lkif = BytesStart::new("lkif");
        lkif.push_attribute(("xmlns", "http://www.estrellaproject.org/lkif"));
        writer
            .write_event(Event::Start(lkif))
            .map_err(|e| InteropError::SerializationError(e.to_string()))?;

        // Write theory element
        writer
            .write_event(Event::Start(BytesStart::new("theory")))
            .map_err(|e| InteropError::SerializationError(e.to_string()))?;

        // Write each statute as a rule
        for statute in statutes {
            let mut rule = BytesStart::new("rule");
            rule.push_attribute(("id", statute.id.as_str()));
            writer
                .write_event(Event::Start(rule))
                .map_err(|e| InteropError::SerializationError(e.to_string()))?;

            // Write rule name
            writer
                .write_event(Event::Start(BytesStart::new("label")))
                .map_err(|e| InteropError::SerializationError(e.to_string()))?;
            writer
                .write_event(Event::Text(BytesText::new(&statute.title)))
                .map_err(|e| InteropError::SerializationError(e.to_string()))?;
            writer
                .write_event(Event::End(BytesEnd::new("label")))
                .map_err(|e| InteropError::SerializationError(e.to_string()))?;

            // Write body (conditions)
            if !statute.preconditions.is_empty() {
                writer
                    .write_event(Event::Start(BytesStart::new("body")))
                    .map_err(|e| InteropError::SerializationError(e.to_string()))?;

                if statute.preconditions.len() == 1 {
                    self.write_condition(&mut writer, &statute.preconditions[0])?;
                } else {
                    writer
                        .write_event(Event::Start(BytesStart::new("and")))
                        .map_err(|e| InteropError::SerializationError(e.to_string()))?;
                    for condition in &statute.preconditions {
                        self.write_condition(&mut writer, condition)?;
                    }
                    writer
                        .write_event(Event::End(BytesEnd::new("and")))
                        .map_err(|e| InteropError::SerializationError(e.to_string()))?;
                }

                writer
                    .write_event(Event::End(BytesEnd::new("body")))
                    .map_err(|e| InteropError::SerializationError(e.to_string()))?;
            }

            // Write head (effect)
            writer
                .write_event(Event::Start(BytesStart::new("head")))
                .map_err(|e| InteropError::SerializationError(e.to_string()))?;

            let effect_pred = match statute.effect.effect_type {
                EffectType::Grant => {
                    format!("may_{}", statute.effect.description.replace(' ', "_"))
                }
                EffectType::Obligation => {
                    format!("must_{}", statute.effect.description.replace(' ', "_"))
                }
                EffectType::Prohibition => format!(
                    "prohibited_{}",
                    statute.effect.description.replace(' ', "_")
                ),
                EffectType::Revoke => {
                    format!("revoke_{}", statute.effect.description.replace(' ', "_"))
                }
                _ => statute.effect.description.replace(' ', "_"),
            };

            self.write_atom(&mut writer, &effect_pred, &["Person"])?;

            writer
                .write_event(Event::End(BytesEnd::new("head")))
                .map_err(|e| InteropError::SerializationError(e.to_string()))?;

            // Close rule
            writer
                .write_event(Event::End(BytesEnd::new("rule")))
                .map_err(|e| InteropError::SerializationError(e.to_string()))?;

            report.statutes_converted += 1;
        }

        // Close theory and lkif
        writer
            .write_event(Event::End(BytesEnd::new("theory")))
            .map_err(|e| InteropError::SerializationError(e.to_string()))?;
        writer
            .write_event(Event::End(BytesEnd::new("lkif")))
            .map_err(|e| InteropError::SerializationError(e.to_string()))?;

        let result = writer.into_inner().into_inner();
        let output = String::from_utf8(result)
            .map_err(|e| InteropError::SerializationError(e.to_string()))?;

        Ok((output, report))
    }
}

impl FormatExporter for LkifExporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::LKIF
    }

    fn export(&self, statutes: &[Statute]) -> InteropResult<(String, ConversionReport)> {
        crate::loss::with_report(statutes, self.format(), |s| self.render(s))
    }

    fn can_represent(&self, statute: &Statute) -> Vec<String> {
        crate::loss::unrepresented(statute, self.format(), |s| self.render(s))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use legalis_core::{ComparisonOp, Condition, Effect, EffectType};

    #[test]
    fn test_lkif_exporter_basic() {
        let exporter = LkifExporter::new();

        let statute = Statute::new(
            "voting-rule",
            "Voting Rights Rule",
            Effect::new(EffectType::Grant, "vote"),
        )
        .with_precondition(Condition::Age {
            operator: ComparisonOp::GreaterOrEqual,
            value: 18,
        });

        let (output, report) = exporter.export(&[statute]).unwrap();

        assert_eq!(report.statutes_converted, 1);
        assert!(output.contains("<lkif"));
        assert!(output.contains("<rule"));
        assert!(output.contains("voting-rule"));
        assert!(output.contains("Voting Rights Rule"));
        assert!(output.contains("<body>"));
        assert!(output.contains("<head>"));
    }

    #[test]
    fn test_lkif_importer_validate() {
        let importer = LkifImporter::new();

        assert!(importer.validate("<lkif><theory></theory></lkif>"));
        assert!(importer.validate("<rule id=\"test\"></rule>"));
        assert!(!importer.validate("not lkif"));
    }

    #[test]
    fn test_lkif_import_basic() {
        let importer = LkifImporter::new();

        let lkif_source = r#"
        <lkif xmlns="http://www.estrellaproject.org/lkif">
            <theory>
                <rule id="voting-rule">
                    <label>Voting Rights</label>
                    <body>
                        <atom pred="age_gte">
                            <var value="18" role="subject"/>
                        </atom>
                    </body>
                    <head>
                        <atom pred="may_vote">
                            <var value="Person" role="subject"/>
                        </atom>
                    </head>
                </rule>
            </theory>
        </lkif>
        "#;

        let (statutes, report) = importer.import(lkif_source).unwrap();

        assert_eq!(report.statutes_converted, 1);
        assert_eq!(statutes.len(), 1);
        assert_eq!(statutes[0].id, "voting-rule");
        assert_eq!(
            statutes[0].preconditions,
            [Condition::age(ComparisonOp::GreaterOrEqual, 18)]
        );
        assert!(report.is_lossless());
    }

    #[test]
    fn test_lkif_roundtrip() {
        let exporter = LkifExporter::new();
        let importer = LkifImporter::new();

        let statute = Statute::new(
            "contract-rule",
            "Contract Capacity",
            Effect::new(EffectType::Grant, "enter_contract"),
        )
        .with_precondition(Condition::Age {
            operator: ComparisonOp::GreaterOrEqual,
            value: 21,
        });

        let (lkif_output, _) = exporter.export(&[statute]).unwrap();
        let (imported, import_report) = importer.import(&lkif_output).unwrap();

        assert_eq!(import_report.statutes_converted, 1);
        assert_eq!(imported.len(), 1);
        assert_eq!(
            imported[0].preconditions,
            [Condition::age(ComparisonOp::GreaterOrEqual, 21)]
        );
    }

    #[test]
    fn test_lkif_multiple_conditions() {
        let exporter = LkifExporter::new();
        use legalis_core::RegionType;

        let statute = Statute::new(
            "complex-rule",
            "Complex Rule",
            Effect::new(EffectType::Obligation, "comply"),
        )
        .with_precondition(Condition::Age {
            operator: ComparisonOp::GreaterOrEqual,
            value: 18,
        })
        .with_precondition(Condition::Geographic {
            region_type: RegionType::Country,
            region_id: "US".to_string(),
        });

        let (output, report) = exporter.export(&[statute]).unwrap();

        assert_eq!(report.statutes_converted, 1);
        assert!(output.contains("<and>"));
        assert!(output.contains("<body>"));
    }

    #[test]
    fn test_lkif_effect_types() {
        let exporter = LkifExporter::new();

        let grant_statute = Statute::new(
            "grant-rule",
            "Grant Rule",
            Effect::new(EffectType::Grant, "benefit"),
        );

        let prohibit_statute = Statute::new(
            "prohibit-rule",
            "Prohibit Rule",
            Effect::new(EffectType::Prohibition, "action"),
        );

        let (grant_output, _) = exporter.export(&[grant_statute]).unwrap();
        let (prohibit_output, _) = exporter.export(&[prohibit_statute]).unwrap();

        assert!(grant_output.contains("may_benefit"));
        assert!(prohibit_output.contains("prohibited_action"));
    }

    #[test]
    fn a_condition_without_a_predicate_is_written_as_expression() {
        let condition = Condition::Or(
            Box::new(Condition::income(ComparisonOp::LessThan, 5000)),
            Box::new(Condition::has_attribute("student")),
        );
        let statute = Statute::new("s", "S", Effect::new(EffectType::Grant, "aid"))
            .with_precondition(condition.clone());
        let (text, _) = LkifExporter::new().export(&[statute]).unwrap();
        assert!(!text.contains("custom_condition"), "{text}");
        let (read, _) = LkifImporter::new().import(&text).unwrap();
        assert_eq!(read[0].preconditions, [condition]);
    }
}
