//! Import/export support for Akoma Ntoso format.
//!
//! Akoma Ntoso is an XML standard for parliamentary,
//! legislative and judiciary documents.

use super::*;

/// Akoma Ntoso document wrapper.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename = "akomaNtoso")]
pub struct AkomaNtoso {
    #[serde(rename = "act")]
    pub act: Act,
}

/// Akoma Ntoso act element.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Act {
    #[serde(rename = "meta")]
    pub meta: Meta,
    #[serde(rename = "body")]
    pub body: Body,
}

/// Akoma Ntoso metadata.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Meta {
    #[serde(rename = "identification")]
    pub identification: Identification,
    #[serde(rename = "publication")]
    pub publication: Option<Publication>,
}

/// Akoma Ntoso identification.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Identification {
    #[serde(rename = "FRBRWork")]
    pub work: FRBRLevel,
    #[serde(rename = "FRBRExpression")]
    pub expression: FRBRLevel,
}

/// Akoma Ntoso FRBR level.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FRBRLevel {
    #[serde(rename = "FRBRthis")]
    pub this: FRBRElement,
    #[serde(rename = "FRBRuri")]
    pub uri: FRBRElement,
    #[serde(rename = "FRBRdate")]
    pub date: FRBRDate,
    #[serde(rename = "FRBRauthor")]
    pub author: FRBRElement,
    #[serde(rename = "FRBRcountry")]
    pub country: FRBRElement,
}

/// Akoma Ntoso FRBR element.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FRBRElement {
    #[serde(rename = "@value")]
    pub value: String,
}

/// Akoma Ntoso FRBR date.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FRBRDate {
    #[serde(rename = "@date")]
    pub date: String,
    #[serde(rename = "@name")]
    pub name: String,
}

/// Akoma Ntoso publication.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Publication {
    #[serde(rename = "@date")]
    pub date: String,
    #[serde(rename = "@name")]
    pub name: String,
    #[serde(rename = "@showAs")]
    pub show_as: String,
}

/// Akoma Ntoso body.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Body {
    #[serde(rename = "section", default)]
    pub sections: Vec<Section>,
}

/// Akoma Ntoso section.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Section {
    #[serde(rename = "@eId")]
    pub id: String,
    #[serde(rename = "num")]
    pub num: Option<String>,
    #[serde(rename = "heading")]
    pub heading: Option<String>,
    #[serde(rename = "content")]
    pub content: Option<String>,
}

/// Exports a statute as an Akoma Ntoso 3.0 act.
///
/// The conditions, effect, exceptions, discretion and validity are sections of
/// readable text, and the exact entry is carried in `<proprietary>`, so
/// [`import_statute`] restores it (apart from the registry's own id, version,
/// ETag and timestamps). The serde types of this module describe the layout
/// 0.1.6 wrote, not this one.
///
/// # Errors
///
/// An entry without id or jurisdiction, or a statute whose conditions exceed
/// the nesting limit.
pub fn export_statute(entry: &StatuteEntry) -> Result<String, quick_xml::SeError> {
    crate::akn_doc::write(entry).map_err(quick_xml::SeError::Custom)
}

/// Imports an act or bill of an Akoma Ntoso document for `jurisdiction`.
///
/// A document written by [`export_statute`] gives back the entry it was made
/// of. Any other one (including the output of 0.1.6) gives its title and the
/// text of its body as the effect; its conditions are not formalised, which
/// the statute's discretion logic says
/// ([`NOT_FORMALISED`](crate::government_import::NOT_FORMALISED)).
///
/// # Errors
///
/// A document that is not a well-formed Akoma Ntoso act or bill with a work
/// URI, a title and a body, or whose visible text differs from the entry it
/// carries.
pub fn import_statute(xml: &str, jurisdiction: &str) -> Result<StatuteEntry, quick_xml::DeError> {
    crate::akn_doc::read(xml, jurisdiction).map_err(quick_xml::DeError::Custom)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The layout 0.1.6 wrote: the serde types of this module, with the
    /// statute dumped as text.
    #[test]
    fn a_document_of_0_1_6_still_imports_as_text() {
        let element = |value: &str| FRBRElement {
            value: value.to_string(),
        };
        let level = |uri: &str| FRBRLevel {
            this: element(uri),
            uri: element(uri),
            date: FRBRDate {
                date: "2025-01-01".into(),
                name: "enactment".into(),
            },
            author: element("#US"),
            country: element("US"),
        };
        let old = AkomaNtoso {
            act: Act {
                meta: Meta {
                    identification: Identification {
                        work: level("/akn/US/act/s-1"),
                        expression: level("/akn/US/act/s-1/eng@"),
                    },
                    publication: None,
                },
                body: Body {
                    sections: vec![Section {
                        id: "main".into(),
                        num: Some("1".into()),
                        heading: Some("Old Act".into()),
                        content: Some("Statute { id: \"s-1\" }".into()),
                    }],
                },
            },
        };
        let xml = quick_xml::se::to_string(&old).expect("0.1.6 layout");
        let entry = import_statute(&xml, "US").expect("import");
        assert_eq!(entry.statute.id, "s-1");
        assert_eq!(entry.statute.title, "Old Act");
        assert_eq!(entry.jurisdiction, "US");
        assert!(entry.statute.effect.description.contains("Statute {"));
    }
}
