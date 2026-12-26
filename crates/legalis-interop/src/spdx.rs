//! SPDX (Software Package Data Exchange) license expression format import/export.
//!
//! SPDX is an open standard (ISO/IEC 5962:2021) for communicating software
//! bill of material information, including components, licenses, copyrights,
//! and security references.

use crate::{
    ConversionReport, FormatExporter, FormatImporter, InteropError, InteropResult, LegalFormat,
};
use legalis_core::{Effect, EffectType, Statute};
use std::fmt;

/// SPDX license identifier.
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct SpdxLicense {
    /// License identifier (e.g., "MIT", "Apache-2.0")
    id: String,
    /// License exception (e.g., "Classpath-exception-2.0")
    exception: Option<String>,
}

impl SpdxLicense {
    fn parse(expr: &str) -> Result<Self, String> {
        let expr = expr.trim();

        if let Some((id, exception)) = expr.split_once(" WITH ") {
            Ok(SpdxLicense {
                id: id.trim().to_string(),
                exception: Some(exception.trim().to_string()),
            })
        } else {
            Ok(SpdxLicense {
                id: expr.to_string(),
                exception: None,
            })
        }
    }
}

impl fmt::Display for SpdxLicense {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(exception) = &self.exception {
            write!(f, "{} WITH {}", self.id, exception)
        } else {
            write!(f, "{}", self.id)
        }
    }
}

/// SPDX license expression (supporting AND, OR, WITH).
#[derive(Debug, Clone)]
pub enum SpdxExpression {
    /// Single license
    License(SpdxLicense),
    /// AND combination
    And(Box<SpdxExpression>, Box<SpdxExpression>),
    /// OR combination
    Or(Box<SpdxExpression>, Box<SpdxExpression>),
}

impl SpdxExpression {
    /// Parses an SPDX license expression: OR binds loosest, then AND, then
    /// WITH.
    fn parse(expr: &str) -> Result<Self, String> {
        const MAX_LICENSES: usize = 256;
        const MAX_DEPTH: usize = 64;
        let spaced = expr.replace('(', " ( ").replace(')', " ) ");
        let words: Vec<&str> = spaced.split_whitespace().collect();
        if words.iter().filter(|w| matches!(**w, "AND" | "OR")).count() >= MAX_LICENSES {
            return Err(format!("more than {MAX_LICENSES} licenses"));
        }

        fn or(words: &[&str], at: &mut usize, depth: usize) -> Result<SpdxExpression, String> {
            let mut left = and(words, at, depth)?;
            while words.get(*at) == Some(&"OR") {
                *at += 1;
                left = SpdxExpression::Or(Box::new(left), Box::new(and(words, at, depth)?));
            }
            Ok(left)
        }
        fn and(words: &[&str], at: &mut usize, depth: usize) -> Result<SpdxExpression, String> {
            let mut left = one(words, at, depth)?;
            while words.get(*at) == Some(&"AND") {
                *at += 1;
                left = SpdxExpression::And(Box::new(left), Box::new(one(words, at, depth)?));
            }
            Ok(left)
        }
        fn one(words: &[&str], at: &mut usize, depth: usize) -> Result<SpdxExpression, String> {
            if words.get(*at) == Some(&"(") {
                if depth >= MAX_DEPTH {
                    return Err(format!("more than {MAX_DEPTH} nested parentheses"));
                }
                *at += 1;
                let inner = or(words, at, depth + 1)?;
                if words.get(*at) != Some(&")") {
                    return Err("a parenthesis is not closed".to_string());
                }
                *at += 1;
                return Ok(inner);
            }
            let start = *at;
            while words
                .get(*at)
                .is_some_and(|w| !matches!(*w, "AND" | "OR" | "(" | ")"))
            {
                *at += 1;
            }
            match words.get(start..*at).unwrap_or_default() {
                [_] | [_, "WITH", _] => {
                    let text = words.get(start..*at).unwrap_or_default().join(" ");
                    Ok(SpdxExpression::License(SpdxLicense::parse(&text)?))
                }
                [] => Err("a license identifier is missing".to_string()),
                other => Err(format!("'{}' is not a license", other.join(" "))),
            }
        }

        let mut at = 0;
        let parsed = or(&words, &mut at, 0)?;
        match words.get(at) {
            Some(word) => Err(format!("unexpected '{word}'")),
            None => Ok(parsed),
        }
    }

    /// Flattens expression to list of licenses.
    fn flatten(&self) -> Vec<SpdxLicense> {
        match self {
            SpdxExpression::License(lic) => vec![lic.clone()],
            SpdxExpression::And(left, right) | SpdxExpression::Or(left, right) => {
                let mut result = left.flatten();
                result.extend(right.flatten());
                result
            }
        }
    }
}

impl fmt::Display for SpdxExpression {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SpdxExpression::License(lic) => write!(f, "{}", lic),
            SpdxExpression::And(left, right) => {
                write!(f, "({} AND {})", left, right)
            }
            SpdxExpression::Or(left, right) => {
                write!(f, "({} OR {})", left, right)
            }
        }
    }
}

/// Importer for SPDX license expressions.
pub struct SpdxImporter;

impl SpdxImporter {
    /// Creates a new SPDX importer.
    pub fn new() -> Self {
        Self
    }
}

impl Default for SpdxImporter {
    fn default() -> Self {
        Self::new()
    }
}

impl FormatImporter for SpdxImporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::Spdx
    }

    fn import(&self, source: &str) -> InteropResult<(Vec<Statute>, ConversionReport)> {
        let mut report = ConversionReport::new(LegalFormat::Spdx, LegalFormat::Legalis);

        // Parse SPDX expression
        let expr = SpdxExpression::parse(source).map_err(|e| {
            InteropError::ParseError(format!("Failed to parse SPDX expression: {}", e))
        })?;

        // Convert to statutes
        let licenses = expr.flatten();
        if licenses.len() > 1 {
            // One statute a license: whether all of them have to be observed
            // or one may be chosen is not in the statutes.
            report.add_unsupported(format!("the SPDX combination {expr}"));
        }
        let mut statutes = Vec::new();

        for license in licenses {
            let id = license.id.to_lowercase().replace(['-', '.'], "_");
            let title = format!("License: {}", license.id);
            let mut effect = Effect::new(EffectType::Grant, "use under license");

            if matches!(license.id.as_str(), "NOASSERTION" | "NONE") {
                // Nobody grants anything with these.
                effect = Effect::new(EffectType::Custom, "no license is stated");
                report.add_unsupported(format!("'{}' names no license", license.id));
            }

            // Store SPDX ID in effect parameters
            effect
                .parameters
                .insert("spdx_id".to_string(), license.id.clone());

            if let Some(exception) = &license.exception {
                effect
                    .parameters
                    .insert("exception".to_string(), exception.clone());
            }

            let statute = Statute::new(&id, &title, effect);
            statutes.push(statute);
        }

        report.statutes_converted = statutes.len();
        Ok((statutes, report))
    }

    fn validate(&self, source: &str) -> bool {
        // Any single word is an identifier, so one has to be known; the
        // letters of one inside another text are none.
        let Ok(expression) = SpdxExpression::parse(source) else {
            return false;
        };
        let common_licenses = [
            "MIT",
            "Apache-2.0",
            "GPL-3.0",
            "BSD-3-Clause",
            "ISC",
            "LGPL-3.0",
            "GPL-2.0",
            "BSD-2-Clause",
            "MPL-2.0",
            "AGPL-3.0",
            "Unlicense",
            "CC0-1.0",
            "Apache-1.1",
            "LGPL-2.1",
        ];

        if !matches!(expression, SpdxExpression::License(_)) {
            return true;
        }
        expression.flatten().iter().any(|license| {
            license.exception.is_some()
                || license.id.starts_with("LicenseRef-")
                || common_licenses.iter().any(|known| {
                    let rest = license.id.strip_prefix(known);
                    rest.is_some_and(|rest| matches!(rest, "" | "+" | "-only" | "-or-later"))
                })
        })
    }
}

/// Exporter for SPDX license expressions.
pub struct SpdxExporter;

impl SpdxExporter {
    /// Creates a new SPDX exporter.
    pub fn new() -> Self {
        Self
    }
}

impl Default for SpdxExporter {
    fn default() -> Self {
        Self::new()
    }
}

impl SpdxExporter {
    /// Writes the document. Its report does not name every loss.
    fn render(&self, statutes: &[Statute]) -> InteropResult<(String, ConversionReport)> {
        let mut report = ConversionReport::new(LegalFormat::Legalis, LegalFormat::Spdx);

        if statutes.is_empty() {
            return Ok(("NOASSERTION".to_string(), report));
        }

        report.add_unsupported("Only license identifiers supported");

        let mut license_ids = Vec::new();

        for statute in statutes {
            if let Some(spdx_id) = statute.effect.parameters.get("spdx_id") {
                let mut expr = spdx_id.clone();
                if let Some(exception) = statute.effect.parameters.get("exception") {
                    expr = format!("{} WITH {}", expr, exception);
                }
                license_ids.push(expr);
            } else {
                // Try to infer from title
                if statute.title.contains("License:") {
                    let id = statute.title.replace("License:", "").trim().to_string();
                    license_ids.push(id);
                }
            }
        }

        if license_ids.is_empty() {
            report.add_warning("No SPDX license identifiers found, using NOASSERTION");
            return Ok(("NOASSERTION".to_string(), report));
        }

        // Combine with AND operator
        let output = if license_ids.len() == 1 {
            license_ids[0].clone()
        } else {
            license_ids.join(" AND ")
        };

        report.statutes_converted = statutes.len();
        report.add_warning(
            "SPDX expressions are license identifiers only, semantic details are lost",
        );

        Ok((output, report))
    }
}

impl FormatExporter for SpdxExporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::Spdx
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

    #[test]
    fn test_spdx_parse_simple() {
        let expr = SpdxExpression::parse("MIT").unwrap();
        assert_eq!(expr.to_string(), "MIT");
    }

    #[test]
    fn test_spdx_parse_and() {
        let expr = SpdxExpression::parse("MIT AND Apache-2.0").unwrap();
        let licenses = expr.flatten();
        assert_eq!(licenses.len(), 2);
    }

    #[test]
    fn test_spdx_parse_or() {
        let expr = SpdxExpression::parse("GPL-2.0 OR GPL-3.0").unwrap();
        let licenses = expr.flatten();
        assert_eq!(licenses.len(), 2);
    }

    #[test]
    fn test_spdx_parse_with() {
        let license = SpdxLicense::parse("GPL-2.0 WITH Classpath-exception-2.0").unwrap();
        assert_eq!(license.id, "GPL-2.0");
        assert_eq!(
            license.exception,
            Some("Classpath-exception-2.0".to_string())
        );
    }

    #[test]
    fn test_spdx_import() {
        let importer = SpdxImporter::new();
        let (statutes, report) = importer.import("MIT AND Apache-2.0").unwrap();

        assert_eq!(statutes.len(), 2);
        assert_eq!(report.statutes_converted, 2);
    }

    #[test]
    fn test_spdx_export() {
        let exporter = SpdxExporter::new();
        let mut effect = Effect::new(EffectType::Grant, "use");
        effect
            .parameters
            .insert("spdx_id".to_string(), "MIT".to_string());
        let statute = Statute::new("mit_license", "License: MIT", effect);

        let (output, report) = exporter.export(&[statute]).unwrap();

        assert_eq!(output, "MIT");
        assert_eq!(report.statutes_converted, 1);
    }

    #[test]
    fn test_spdx_validate() {
        let importer = SpdxImporter::new();
        assert!(importer.validate("MIT"));
        assert!(importer.validate("Apache-2.0"));
        assert!(importer.validate("GPL-3.0 OR MIT"));
        assert!(!importer.validate("not spdx"));
    }

    #[test]
    fn test_spdx_roundtrip() {
        let exporter = SpdxExporter::new();
        let importer = SpdxImporter::new();

        let mut effect = Effect::new(EffectType::Grant, "use");
        effect
            .parameters
            .insert("spdx_id".to_string(), "Apache-2.0".to_string());
        let original = Statute::new("apache", "License: Apache-2.0", effect);

        let (exported, _) = exporter.export(std::slice::from_ref(&original)).unwrap();
        let (imported, _) = importer.import(&exported).unwrap();

        assert_eq!(imported.len(), 1);
        assert_eq!(
            imported[0].effect.parameters.get("spdx_id"),
            Some(&"Apache-2.0".to_string())
        );
    }

    #[test]
    fn no_assertion_is_no_grant() {
        for text in ["NOASSERTION", "NONE"] {
            let (read, report) = SpdxImporter::new().import(text).unwrap();
            assert_eq!(read[0].effect.effect_type, EffectType::Custom);
            assert!(!report.is_lossless());
            let (again, _) = SpdxExporter::new().export(&read).unwrap();
            assert_eq!(again, text);
        }
    }
}
