//! Creative Commons license format import/export.
//!
//! Read are the address of a license, which gives one statute, and a
//! `cc:License` in RDF/XML (CC REL): each of its `permits`, `requires` and
//! `prohibits` gives one. Written is such a `cc:License`. The other properties
//! of CC REL (`legalcode`, `jurisdiction`, `deprecatedOn`, and the statements
//! about a work) are named in the report and not read.

use crate::condition_expr::excerpt;
use crate::xml_tree::{self, Element};
use crate::{
    ConversionReport, FormatExporter, FormatImporter, InteropError, InteropResult, LegalFormat,
};
use legalis_core::{Effect, EffectType, Statute};
use quick_xml::escape::escape;

/// Creative Commons license types.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum CcLicenseType {
    /// CC0 - Public Domain
    CC0,
    /// CC BY - Attribution
    BY,
    /// CC BY-SA - Attribution-ShareAlike
    BYSA,
    /// CC BY-ND - Attribution-NoDerivs
    BYND,
    /// CC BY-NC - Attribution-NonCommercial
    BYNC,
    /// CC BY-NC-SA - Attribution-NonCommercial-ShareAlike
    BYNCSA,
    /// CC BY-NC-ND - Attribution-NonCommercial-NoDerivs
    BYNCND,
}

impl CcLicenseType {
    fn from_url(url: &str) -> Option<Self> {
        if url.contains("publicdomain/zero") {
            Some(CcLicenseType::CC0)
        } else if url.contains("by-nc-nd") {
            Some(CcLicenseType::BYNCND)
        } else if url.contains("by-nc-sa") {
            Some(CcLicenseType::BYNCSA)
        } else if url.contains("by-nc") {
            Some(CcLicenseType::BYNC)
        } else if url.contains("by-nd") {
            Some(CcLicenseType::BYND)
        } else if url.contains("by-sa") {
            Some(CcLicenseType::BYSA)
        } else if url.contains("by/") {
            Some(CcLicenseType::BY)
        } else {
            None
        }
    }

    fn to_url(self) -> &'static str {
        match self {
            CcLicenseType::CC0 => "https://creativecommons.org/publicdomain/zero/1.0/",
            CcLicenseType::BY => "https://creativecommons.org/licenses/by/4.0/",
            CcLicenseType::BYSA => "https://creativecommons.org/licenses/by-sa/4.0/",
            CcLicenseType::BYND => "https://creativecommons.org/licenses/by-nd/4.0/",
            CcLicenseType::BYNC => "https://creativecommons.org/licenses/by-nc/4.0/",
            CcLicenseType::BYNCSA => "https://creativecommons.org/licenses/by-nc-sa/4.0/",
            CcLicenseType::BYNCND => "https://creativecommons.org/licenses/by-nc-nd/4.0/",
        }
    }

    fn to_name(self) -> &'static str {
        match self {
            CcLicenseType::CC0 => "CC0 1.0 Universal",
            CcLicenseType::BY => "CC BY 4.0",
            CcLicenseType::BYSA => "CC BY-SA 4.0",
            CcLicenseType::BYND => "CC BY-ND 4.0",
            CcLicenseType::BYNC => "CC BY-NC 4.0",
            CcLicenseType::BYNCSA => "CC BY-NC-SA 4.0",
            CcLicenseType::BYNCND => "CC BY-NC-ND 4.0",
        }
    }
}

/// The namespace of CC REL.
const NAMESPACE: &str = "http://creativecommons.org/ns#";

/// The effect parameter with the address of the license.
const LICENSE_URL: &str = "license_url";

/// The terms of CC REL, by property.
const TERMS: [(&str, EffectType, &[&str]); 3] = [
    (
        "permits",
        EffectType::Grant,
        &["Reproduction", "Distribution", "DerivativeWorks", "Sharing"],
    ),
    (
        "requires",
        EffectType::Obligation,
        &[
            "Notice",
            "Attribution",
            "ShareAlike",
            "SourceCode",
            "Copyleft",
            "LesserCopyleft",
        ],
    ),
    (
        "prohibits",
        EffectType::Prohibition,
        &["CommercialUse", "HighIncomeNationUse"],
    ),
];

/// The license whose terms are `terms`, as (property, term); `None` when they
/// are those of none.
fn license_of(terms: &[(&str, &str)]) -> Option<CcLicenseType> {
    let mut left: Vec<(&str, &str)> = terms.to_vec();
    left.sort_unstable();
    left.dedup();
    let mut take = |property, term| {
        let at = left.iter().position(|own| *own == (property, term));
        at.map(|at| left.remove(at)).is_some()
    };
    let shared = take("permits", "Reproduction") & take("permits", "Distribution");
    let derived = take("permits", "DerivativeWorks");
    let notice = take("requires", "Notice");
    let named = take("requires", "Attribution");
    let alike = take("requires", "ShareAlike");
    let noncommercial = take("prohibits", "CommercialUse");
    if !left.is_empty() || !shared {
        return None;
    }
    match (notice && named, derived, alike, noncommercial) {
        (true, true, false, false) => Some(CcLicenseType::BY),
        (true, true, true, false) => Some(CcLicenseType::BYSA),
        (true, false, false, false) => Some(CcLicenseType::BYND),
        (true, true, false, true) => Some(CcLicenseType::BYNC),
        (true, true, true, true) => Some(CcLicenseType::BYNCSA),
        (true, false, false, true) => Some(CcLicenseType::BYNCND),
        (false, true, false, false) if !notice && !named => Some(CcLicenseType::CC0),
        _ => None,
    }
}

/// Importer for Creative Commons licenses.
pub struct CreativeCommonsImporter;

impl CreativeCommonsImporter {
    /// Creates a new Creative Commons importer.
    pub fn new() -> Self {
        Self
    }

    /// The statutes of a `cc:License`, or of the `<License>` that 0.1.6 wrote.
    fn parse_license(license: &Element, report: &mut ConversionReport) -> Vec<Statute> {
        let about = license.attribute("about").filter(|url| !url.is_empty());
        let kind = about.and_then(CcLicenseType::from_url);
        let name = match (kind, about) {
            (Some(kind), _) => kind.to_name(),
            (None, Some(url)) => {
                report.add_warning(format!(
                    "'{}' is not the address of a known Creative Commons license",
                    excerpt(url)
                ));
                "License"
            }
            (None, None) => "License",
        };
        let mut statutes = Vec::new();
        let mut counts = [0_usize; TERMS.len()];
        for element in license.elements() {
            let property = TERMS.iter().position(|(name, ..)| *name == element.name);
            let Some((n, (property, effect, _))) =
                property.and_then(|n| TERMS.get(n).map(|term| (n, term)))
            else {
                report.add_unsupported(format!(
                    "the property '{}' of the license",
                    excerpt(&element.name)
                ));
                continue;
            };
            let term = match element.attribute("resource") {
                Some(uri) => uri.strip_prefix(NAMESPACE).unwrap_or(uri).to_string(),
                None => element.text(),
            };
            let Some(count) = counts.get_mut(n) else {
                continue;
            };
            let id = format!("cc_{}_{count}", property.trim_end_matches('s'));
            *count += 1;
            let label = match *property {
                "permits" => "Permits",
                "requires" => "Requires",
                _ => "Prohibits",
            };
            let mut effect = Effect::new(effect.clone(), &term);
            if let Some(url) = about {
                effect = effect.with_parameter(LICENSE_URL, url);
            }
            statutes.push(Statute::new(
                &id,
                format!("{name} - {label}: {term}"),
                effect,
            ));
        }
        statutes
    }
}

impl Default for CreativeCommonsImporter {
    fn default() -> Self {
        Self::new()
    }
}

impl FormatImporter for CreativeCommonsImporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::CreativeCommons
    }

    fn import(&self, source: &str) -> InteropResult<(Vec<Statute>, ConversionReport)> {
        let mut report = ConversionReport::new(LegalFormat::CreativeCommons, LegalFormat::Legalis);

        if source.trim_start().starts_with('<') {
            let document = xml_tree::read(source)?;
            let licenses = document.find_all(&["License"]);
            if licenses.is_empty() {
                return Err(InteropError::ParseError(
                    "the document has no cc:License".to_string(),
                ));
            }
            let mut statutes: Vec<Statute> = Vec::new();
            for (n, license) in licenses.iter().enumerate() {
                let own = Self::parse_license(license, &mut report);
                statutes.extend(own.into_iter().map(|mut statute| {
                    if n > 0 {
                        statute.id = format!("{}_license_{}", statute.id, n + 1);
                    }
                    statute
                }));
            }
            if statutes.is_empty() {
                report.add_warning("The license permits, requires and prohibits nothing");
            }
            report.statutes_converted = statutes.len();
            return Ok((statutes, report));
        }

        // The address of a license.
        let mut statutes = Vec::new();
        if let Some(license_type) = CcLicenseType::from_url(source) {
            let effect = Effect::new(EffectType::Grant, "use under CC license")
                .with_parameter(LICENSE_URL, license_type.to_url());
            let statute = Statute::new("cc_license", license_type.to_name(), effect);
            statutes.push(statute);
            report.statutes_converted = 1;
            return Ok((statutes, report));
        }

        Err(InteropError::ParseError(
            "Could not parse Creative Commons license".to_string(),
        ))
    }

    fn validate(&self, source: &str) -> bool {
        source.contains("creativecommons.org")
            || source.contains("cc:License")
            || (source.contains("<License>") && source.contains("<RDF>"))
    }
}

/// Exporter for Creative Commons licenses.
pub struct CreativeCommonsExporter;

impl CreativeCommonsExporter {
    /// Creates a new Creative Commons exporter.
    pub fn new() -> Self {
        Self
    }
}

impl Default for CreativeCommonsExporter {
    fn default() -> Self {
        Self::new()
    }
}

impl CreativeCommonsExporter {
    /// Writes the document. Its report does not name every loss.
    fn render(&self, statutes: &[Statute]) -> InteropResult<(String, ConversionReport)> {
        let mut report = ConversionReport::new(LegalFormat::Legalis, LegalFormat::CreativeCommons);

        let mut properties = String::new();
        let mut terms = Vec::new();
        let mut urls = Vec::new();
        for statute in statutes {
            let effect = &statute.effect;
            let property = TERMS
                .iter()
                .find(|(_, kind, _)| *kind == effect.effect_type);
            let Some((property, _, known)) = property else {
                report.add_unsupported(format!(
                    "the effect {:?} of statute '{}' is neither a permission, a requirement nor a prohibition",
                    effect.effect_type, statute.id
                ));
                continue;
            };
            let term = effect.description.as_str();
            if known.contains(&term) {
                properties.push_str(&format!(
                    "    <cc:{property} rdf:resource=\"{NAMESPACE}{term}\"/>\n"
                ));
            } else {
                report.add_warning(format!(
                    "'{}' is no term of CC REL and is written as text",
                    excerpt(term)
                ));
                properties.push_str(&format!(
                    "    <cc:{property}>{}</cc:{property}>\n",
                    escape(term)
                ));
            }
            terms.push((*property, term));
            urls.extend(effect.parameters.get(LICENSE_URL).map(String::as_str));
        }
        urls.dedup();
        let url = match urls.as_slice() {
            [url] => Some(*url),
            [] => license_of(&terms).map(CcLicenseType::to_url),
            _ => {
                return Err(InteropError::ValidationError(format!(
                    "the statutes are of several licenses: {}",
                    excerpt(&urls.join(", "))
                )));
            }
        };
        let about = match url {
            Some(url) => format!(" rdf:about=\"{}\"", escape(url)),
            None => {
                report.add_warning(
                    "These are the terms of no Creative Commons license; the document names none",
                );
                String::new()
            }
        };
        report.statutes_converted = statutes.len();
        let output = format!(
            "<rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\" xmlns:cc=\"{NAMESPACE}\">\n  <cc:License{about}>\n{properties}  </cc:License>\n</rdf:RDF>\n"
        );
        Ok((output, report))
    }
}

impl FormatExporter for CreativeCommonsExporter {
    fn format(&self) -> LegalFormat {
        LegalFormat::CreativeCommons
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
    fn test_cc_export() {
        let exporter = CreativeCommonsExporter::new();
        let statute = Statute::new(
            "cc-permit",
            "Permit Reproduction",
            Effect::new(EffectType::Grant, "Reproduction"),
        );

        let (output, report) = exporter.export(&[statute]).unwrap();

        assert!(output.contains("rdf:RDF") || output.contains("License"));
        assert!(output.contains("Reproduction"));
        assert_eq!(report.statutes_converted, 1);
    }

    #[test]
    fn test_cc_import_url() {
        let importer = CreativeCommonsImporter::new();
        let source = "https://creativecommons.org/licenses/by/4.0/";

        let (statutes, report) = importer.import(source).unwrap();

        assert_eq!(statutes.len(), 1);
        assert_eq!(statutes[0].title, "CC BY 4.0");
        assert_eq!(report.statutes_converted, 1);
    }

    #[test]
    fn test_cc_validate() {
        let importer = CreativeCommonsImporter::new();
        assert!(importer.validate("https://creativecommons.org/licenses/by/4.0/"));
        assert!(importer.validate("<cc:License></cc:License>"));
        assert!(!importer.validate("not creative commons"));
    }

    #[test]
    fn test_cc_license_type_detection() {
        assert_eq!(
            CcLicenseType::from_url("https://creativecommons.org/licenses/by/4.0/"),
            Some(CcLicenseType::BY)
        );
        assert_eq!(
            CcLicenseType::from_url("https://creativecommons.org/licenses/by-sa/4.0/"),
            Some(CcLicenseType::BYSA)
        );
        assert_eq!(
            CcLicenseType::from_url("https://creativecommons.org/publicdomain/zero/1.0/"),
            Some(CcLicenseType::CC0)
        );
    }

    fn statutes(terms: &[(EffectType, &str)]) -> Vec<Statute> {
        let terms = terms.iter().enumerate();
        terms
            .map(|(n, (kind, term))| {
                Statute::new(format!("s{n}"), *term, Effect::new(kind.clone(), *term))
            })
            .collect()
    }

    #[test]
    fn a_license_comes_back_with_its_terms() {
        use EffectType::{Grant, Obligation, Prohibition};
        let own = statutes(&[
            (Grant, "Reproduction"),
            (Grant, "Distribution"),
            (Obligation, "Notice"),
            (Obligation, "Attribution"),
            (Prohibition, "CommercialUse"),
        ]);
        let (text, _) = CreativeCommonsExporter::new().export(&own).unwrap();
        // The license is the one with these terms, not always CC BY.
        assert!(text.contains("licenses/by-nc-nd/4.0/"), "{text}");
        let (read, report) = CreativeCommonsImporter::new().import(&text).unwrap();
        let effects = |statutes: &[Statute]| -> Vec<_> {
            let effects = statutes.iter().map(|s| &s.effect);
            effects
                .map(|e| (e.effect_type.clone(), e.description.clone()))
                .collect()
        };
        assert_eq!(effects(&read), effects(&own));
        assert!(report.is_lossless(), "{report:?}");
        assert_eq!(read[4].title, "CC BY-NC-ND 4.0 - Prohibits: CommercialUse");
    }

    #[test]
    fn other_terms_are_not_called_cc_by() {
        let own = statutes(&[(EffectType::Prohibition, "sublet <the> flat")]);
        let (text, report) = CreativeCommonsExporter::new().export(&own).unwrap();
        assert!(!text.contains("licenses/by"), "{text}");
        assert!(report.warnings.iter().any(|w| w.contains("names none")));
        let (read, _) = CreativeCommonsImporter::new().import(&text).unwrap();
        assert_eq!(read[0].effect.effect_type, EffectType::Prohibition);
        assert_eq!(read[0].effect.description, "sublet <the> flat");
    }

    #[test]
    fn a_document_of_0_1_6_is_read() {
        let text = include_str!("review_tests/v016/CreativeCommons.txt");
        let (read, _) = CreativeCommonsImporter::new().import(text).unwrap();
        assert_eq!(read.len(), 3);
        assert_eq!(read[2].effect.effect_type, EffectType::Prohibition);
    }
}
