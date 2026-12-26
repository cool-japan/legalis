//! ShEx (Shape Expressions) schema generation.
//!
//! This module provides utilities to generate ShEx schemas for validating
//! legal statute RDF data. ShEx is an alternative to SHACL for describing
//! RDF graph structures.

use crate::Namespaces;

const OPERATOR_SHAPE: &str = "legalis:operator [ legalis:Equal legalis:NotEqual legalis:GreaterThan legalis:GreaterOrEqual legalis:LessThan legalis:LessOrEqual ]";

/// The kinds of conditions with their properties; `OPERATOR` stands for
/// [`OPERATOR_SHAPE`].
const CONDITION_SHAPES: &[(&str, &[&str])] = &[
    (
        "Age",
        &["OPERATOR", "legalis:value xsd:integer MinInclusive 0"],
    ),
    (
        "Income",
        &["OPERATOR", "legalis:value xsd:integer MinInclusive 0"],
    ),
    ("Attribute", &["legalis:attributeKey xsd:string"]),
    (
        "AttributeEquals",
        &[
            "legalis:attributeKey xsd:string",
            "legalis:attributeValue xsd:string",
        ],
    ),
    (
        "DateRange",
        &["legalis:startDate xsd:date ?", "legalis:endDate xsd:date ?"],
    ),
    (
        "Geographic",
        &[
            "legalis:regionType xsd:string",
            "legalis:regionId xsd:string",
        ],
    ),
    (
        "EntityRelationship",
        &[
            "legalis:relationshipType xsd:string",
            "legalis:targetEntityId xsd:string ?",
        ],
    ),
    (
        "ResidencyDuration",
        &["OPERATOR", "legalis:months xsd:integer MinInclusive 0"],
    ),
    (
        "Duration",
        &[
            "OPERATOR",
            "legalis:value xsd:integer MinInclusive 0",
            "legalis:unit xsd:string",
        ],
    ),
    (
        "Percentage",
        &[
            "OPERATOR",
            "legalis:value xsd:integer MinInclusive 0",
            "legalis:context xsd:string",
        ],
    ),
    (
        "SetMembership",
        &[
            "legalis:attributeKey xsd:string",
            "legalis:negated xsd:boolean",
            "legalis:hasMember { legalis:index xsd:integer ; legalis:memberValue xsd:string } *",
        ],
    ),
    (
        "Pattern",
        &[
            "legalis:attributeKey xsd:string",
            "legalis:pattern xsd:string",
            "legalis:negated xsd:boolean",
        ],
    ),
    (
        "Calculation",
        &[
            "legalis:formula xsd:string",
            "OPERATOR",
            "legalis:value xsd:double",
        ],
    ),
    (
        "Composite",
        &[
            "legalis:threshold xsd:double",
            "legalis:hasComponent { legalis:index xsd:integer ; legalis:weight xsd:double ; legalis:hasCondition @<ConditionShape> } *",
        ],
    ),
    (
        "Threshold",
        &[
            "OPERATOR",
            "legalis:value xsd:double",
            "legalis:hasSummand { legalis:index xsd:integer ; legalis:attributeKey xsd:string ; legalis:multiplier xsd:double } *",
        ],
    ),
    (
        "Fuzzy",
        &[
            "legalis:attributeKey xsd:string",
            "legalis:minMembership xsd:double",
            "legalis:hasPoint { legalis:index xsd:integer ; legalis:x xsd:double ; legalis:degree xsd:double } *",
        ],
    ),
    (
        "Probabilistic",
        &[
            "legalis:probability xsd:double",
            "legalis:threshold xsd:double",
            "legalis:operand @<ConditionShape>",
        ],
    ),
    (
        "Temporal",
        &[
            "legalis:baseValue xsd:double",
            "legalis:referenceTime xsd:integer",
            "legalis:rate xsd:double",
            "OPERATOR",
            "legalis:targetValue xsd:double",
        ],
    ),
    (
        "And",
        &[
            "legalis:leftOperand @<ConditionShape>",
            "legalis:rightOperand @<ConditionShape>",
        ],
    ),
    (
        "Or",
        &[
            "legalis:leftOperand @<ConditionShape>",
            "legalis:rightOperand @<ConditionShape>",
        ],
    ),
    ("Not", &["legalis:operand @<ConditionShape>"]),
    (
        "Custom",
        &["dcterms:description xsd:string", "rdfs:label xsd:string"],
    ),
];

/// ShEx schema generator.
#[derive(Debug)]
pub struct ShexSchemaGenerator {
    namespaces: Namespaces,
}

impl Default for ShexSchemaGenerator {
    fn default() -> Self {
        Self::new()
    }
}

impl ShexSchemaGenerator {
    /// Creates a new ShEx schema generator.
    pub fn new() -> Self {
        Self {
            namespaces: Namespaces::default(),
        }
    }

    /// Creates a new ShEx schema generator with custom namespaces.
    pub fn with_namespaces(namespaces: Namespaces) -> Self {
        Self { namespaces }
    }

    /// Generates ShEx schema for Legalis statute validation.
    pub fn generate_statute_schema(&self) -> String {
        let mut schema = String::new();

        // Prefixes
        for (prefix, uri) in Namespaces::standard_prefixes() {
            schema.push_str(&crate::iri::prefix_declaration(prefix, uri));
        }
        schema.push_str(&format!(
            "BASE {}\n\n",
            crate::iri::iri_ref(&self.namespaces.base)
        ));

        // Statute shape
        schema.push_str(&self.create_statute_shape());
        schema.push('\n');

        // Effect shape
        schema.push_str(&self.create_effect_shape());
        schema.push('\n');

        // Condition shapes
        schema.push_str(&self.create_condition_shapes());

        schema
    }

    /// Creates the Statute shape in ShEx.
    fn create_statute_shape(&self) -> String {
        let mut shape = String::new();

        shape.push_str("<StatuteShape> {\n");
        shape.push_str("  a [ eli:LegalResource legalis:Statute ] + ;\n");
        shape.push_str("  eli:title xsd:string ;\n");
        shape.push_str("  dcterms:title xsd:string ? ;\n");
        shape.push_str("  dcterms:identifier xsd:string ;\n");
        shape.push_str("  legalis:hasEffect @<EffectShape> ;\n");
        shape.push_str("  legalis:hasPrecondition @<ConditionShape> * ;\n");
        shape.push_str("  legalis:hasException @<ExceptionShape> * ;\n");
        shape.push_str("  eli:jurisdiction xsd:string ? ;\n");
        shape.push_str("  eli:version xsd:integer ? ;\n");
        shape.push_str("  eli:date_document xsd:date ? ;\n");
        shape.push_str("  legalis:expiryDate xsd:date ? ;\n");
        shape.push_str("  legalis:hasDiscretion xsd:boolean ? ;\n");
        shape.push_str("  prov:wasAttributedTo IRI ? ;\n");
        shape.push_str("  prov:wasGeneratedBy IRI ? ;\n");
        shape.push_str("  prov:generatedAtTime xsd:dateTime ? ;\n");
        shape.push_str("  dcterms:license IRI ? ;\n");
        shape.push_str("  dcterms:subject IRI *\n");
        shape.push_str("}\n");

        shape
    }

    /// Creates the Effect shape in ShEx.
    fn create_effect_shape(&self) -> String {
        let mut shape = String::new();

        shape.push_str("<EffectShape> {\n");
        shape.push_str("  a [ legalis:Effect ] ;\n");
        shape.push_str("  legalis:effectType [\n");
        for name in crate::statute_rdf::EFFECT_TYPE_NAMES {
            shape.push_str(&format!("    legalis:{name}\n"));
        }
        shape.push_str("  ] ;\n");
        shape.push_str("  rdfs:label xsd:string\n");
        shape.push_str("}\n");

        shape
    }

    /// Creates the shapes of exceptions and of every kind of condition in
    /// ShEx, as [`crate::statute_rdf`] writes them.
    fn create_condition_shapes(&self) -> String {
        let mut shapes = String::from(
            "<ExceptionShape> {
  a [ legalis:Exception ] ;
  legalis:index xsd:integer ;
  dcterms:identifier xsd:string ;
  dcterms:description xsd:string ;
  legalis:hasCondition @<ConditionShape>
}

",
        );
        let kinds: Vec<_> = CONDITION_SHAPES
            .iter()
            .map(|(kind, _)| format!("@<{kind}ConditionShape>"))
            .collect();
        shapes.push_str(&format!("<ConditionShape> {}\n\n", kinds.join("\n  OR ")));
        for (kind, properties) in CONDITION_SHAPES {
            shapes.push_str(&format!(
                "<{kind}ConditionShape> {{\n  a [ legalis:Condition ] ;\n  a [ legalis:{kind}Condition ]"
            ));
            for property in *properties {
                let property = if *property == "OPERATOR" {
                    OPERATOR_SHAPE
                } else {
                    property
                };
                shapes.push_str(" ;\n  ");
                shapes.push_str(property);
            }
            shapes.push_str("\n}\n\n");
        }
        shapes
    }

    /// Generates ShEx schema for SKOS concepts.
    pub fn generate_skos_schema(&self) -> String {
        let mut schema = String::new();

        schema.push_str("<ConceptSchemeShape> {\n");
        schema.push_str("  a [ skos:ConceptScheme ] ;\n");
        schema.push_str("  skos:prefLabel rdf:langString + ;\n");
        schema.push_str("  dcterms:title rdf:langString + ;\n");
        schema.push_str("  skos:hasTopConcept @<ConceptShape> *\n");
        schema.push_str("}\n\n");

        schema.push_str("<ConceptShape> {\n");
        schema.push_str("  a [ skos:Concept ] ;\n");
        schema.push_str("  skos:prefLabel rdf:langString + ;\n");
        schema.push_str("  skos:altLabel rdf:langString * ;\n");
        schema.push_str("  skos:definition rdf:langString ? ;\n");
        schema.push_str("  skos:inScheme IRI ;\n");
        schema.push_str("  skos:broader @<ConceptShape> * ;\n");
        schema.push_str("  skos:narrower @<ConceptShape> * ;\n");
        schema.push_str("  skos:related @<ConceptShape> *\n");
        schema.push_str("}\n");

        schema
    }

    /// Exports the complete ShEx schema with both statute and SKOS schemas.
    pub fn export_complete_schema(&self) -> String {
        let mut schema = String::new();

        // Prefixes
        for (prefix, uri) in Namespaces::standard_prefixes() {
            schema.push_str(&crate::iri::prefix_declaration(prefix, uri));
        }
        schema.push_str(&format!(
            "BASE {}\n\n",
            crate::iri::iri_ref(&self.namespaces.base)
        ));

        // Statute schema
        schema.push_str("# Statute Shapes\n");
        schema.push_str(&self.create_statute_shape());
        schema.push('\n');
        schema.push_str(&self.create_effect_shape());
        schema.push('\n');
        schema.push_str(&self.create_condition_shapes());

        // SKOS schema
        schema.push_str("\n# SKOS Shapes\n");
        schema.push_str(&self.generate_skos_schema());

        // Provenance schema
        schema.push_str("\n# Provenance Shapes\n");
        schema.push_str(&self.create_provenance_shapes());

        // License schema
        schema.push_str("\n# License Shapes\n");
        schema.push_str(&self.create_license_shapes());

        schema
    }

    /// Creates provenance validation shapes.
    fn create_provenance_shapes(&self) -> String {
        let mut shapes = String::new();

        shapes.push_str("<ProvenanceShape> {\n");
        shapes.push_str("  prov:wasGeneratedBy IRI ? ;\n");
        shapes.push_str("  prov:wasAttributedTo IRI ? ;\n");
        shapes.push_str("  prov:generatedAtTime xsd:dateTime ? ;\n");
        shapes.push_str("  prov:wasDerivedFrom IRI ? ;\n");
        shapes.push_str("  dcterms:creator xsd:string ?\n");
        shapes.push_str("}\n\n");

        shapes.push_str("<ActivityShape> {\n");
        shapes.push_str("  a [ prov:Activity ] ;\n");
        shapes.push_str("  rdfs:label xsd:string ;\n");
        shapes.push_str("  prov:startedAtTime xsd:dateTime ? ;\n");
        shapes.push_str("  prov:endedAtTime xsd:dateTime ?\n");
        shapes.push_str("}\n\n");

        shapes.push_str("<AgentShape> {\n");
        shapes.push_str("  a [ prov:Agent prov:Person prov:Organization ] ;\n");
        shapes.push_str("  rdfs:label xsd:string\n");
        shapes.push_str("}\n");

        shapes
    }

    /// Creates license validation shapes.
    fn create_license_shapes(&self) -> String {
        let mut shapes = String::new();

        shapes.push_str("<LicenseShape> {\n");
        shapes.push_str("  a [ cc:License dcterms:LicenseDocument ] ;\n");
        shapes.push_str("  rdfs:label xsd:string ? ;\n");
        shapes.push_str("  dcterms:title rdf:langString *\n");
        shapes.push_str("}\n\n");

        shapes.push_str("<LicensedResourceShape> {\n");
        shapes.push_str("  dcterms:license IRI ;\n");
        shapes.push_str("  cc:license IRI ? ;\n");
        shapes.push_str("  dcterms:rightsHolder xsd:string ?\n");
        shapes.push_str("}\n");

        shapes
    }

    /// Generates temporal validation shape.
    pub fn generate_temporal_shape(&self) -> String {
        let mut shape = String::new();

        shape.push_str("<TemporalValidityShape> {\n");
        shape.push_str("  eli:date_document xsd:date ;\n");
        shape.push_str("  legalis:expiryDate xsd:date ? ;\n");
        shape.push_str("  eli:in_force [\n");
        shape.push_str("    eli:InForce-inForce eli:InForce-partiallyInForce\n");
        shape.push_str("    eli:InForce-notInForce\n");
        shape.push_str("  ] ?\n");
        shape.push_str("}\n");

        shape
    }

    /// Generates jurisdiction validation shape.
    pub fn generate_jurisdiction_shape(&self) -> String {
        let mut shape = String::new();

        shape.push_str("<JurisdictionShape> {\n");
        shape.push_str("  eli:jurisdiction xsd:string ;\n");
        shape.push_str("  eli:jurisdiction_level [\n");
        shape.push_str("    \"national\" \"regional\" \"local\" \"international\"\n");
        shape.push_str("  ] ?\n");
        shape.push_str("}\n");

        shape
    }

    /// Generates versioning validation shape.
    pub fn generate_versioning_shape(&self) -> String {
        let mut shape = String::new();

        shape.push_str("<VersionShape> {\n");
        shape.push_str("  eli:version xsd:integer MinInclusive 0 ;\n");
        shape.push_str("  dcterms:hasVersion IRI * ;\n");
        shape.push_str("  dcterms:isVersionOf IRI ? ;\n");
        shape.push_str("  prov:wasRevisionOf IRI ?\n");
        shape.push_str("}\n");

        shape
    }

    /// Generates shape for linked data relationships.
    pub fn generate_linked_data_shape(&self) -> String {
        let mut shape = String::new();

        shape.push_str("<LinkedDataShape> {\n");
        shape.push_str("  owl:sameAs IRI * ;\n");
        shape.push_str("  rdfs:seeAlso IRI * ;\n");
        shape.push_str("  dcterms:relation IRI * ;\n");
        shape.push_str("  dcterms:references IRI * ;\n");
        shape.push_str("  dcterms:isReferencedBy IRI *\n");
        shape.push_str("}\n");

        shape
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_generate_statute_schema() {
        let generator = ShexSchemaGenerator::new();
        let schema = generator.generate_statute_schema();

        assert!(schema.contains("PREFIX eli:"));
        assert!(schema.contains("<StatuteShape>"));
        assert!(schema.contains("<EffectShape>"));
    }

    #[test]
    fn test_statute_shape() {
        let generator = ShexSchemaGenerator::new();
        let shape = generator.create_statute_shape();

        assert!(shape.contains("eli:title"));
        assert!(shape.contains("dcterms:identifier"));
        assert!(shape.contains("legalis:hasEffect"));
    }

    #[test]
    fn test_effect_shape() {
        let generator = ShexSchemaGenerator::new();
        let shape = generator.create_effect_shape();

        assert!(shape.contains("<EffectShape>"));
        assert!(shape.contains("legalis:effectType"));
        assert!(shape.contains("legalis:GrantEffect"));
    }

    #[test]
    fn test_condition_shapes() {
        let generator = ShexSchemaGenerator::new();
        let shapes = generator.create_condition_shapes();

        assert!(shapes.contains("<AgeConditionShape>"));
        assert!(shapes.contains("<IncomeConditionShape>"));
        assert!(shapes.contains("<AndConditionShape>"));
        assert!(shapes.contains("MinInclusive 0"));
    }

    #[test]
    fn test_skos_schema() {
        let generator = ShexSchemaGenerator::new();
        let schema = generator.generate_skos_schema();

        assert!(schema.contains("<ConceptSchemeShape>"));
        assert!(schema.contains("<ConceptShape>"));
        assert!(schema.contains("skos:prefLabel"));
    }

    #[test]
    fn test_complete_schema() {
        let generator = ShexSchemaGenerator::new();
        let schema = generator.export_complete_schema();

        assert!(schema.contains("PREFIX"));
        assert!(schema.contains("<StatuteShape>"));
        assert!(schema.contains("<ConceptShape>"));
        assert!(schema.contains("<ProvenanceShape>"));
        assert!(schema.contains("<LicenseShape>"));
    }

    #[test]
    fn test_provenance_shapes() {
        let generator = ShexSchemaGenerator::new();
        let shapes = generator.create_provenance_shapes();

        assert!(shapes.contains("<ProvenanceShape>"));
        assert!(shapes.contains("<ActivityShape>"));
        assert!(shapes.contains("<AgentShape>"));
        assert!(shapes.contains("prov:wasGeneratedBy"));
        assert!(shapes.contains("prov:wasAttributedTo"));
    }

    #[test]
    fn test_license_shapes() {
        let generator = ShexSchemaGenerator::new();
        let shapes = generator.create_license_shapes();

        assert!(shapes.contains("<LicenseShape>"));
        assert!(shapes.contains("<LicensedResourceShape>"));
        assert!(shapes.contains("dcterms:license"));
        assert!(shapes.contains("cc:license"));
    }

    #[test]
    fn test_temporal_shape() {
        let generator = ShexSchemaGenerator::new();
        let shape = generator.generate_temporal_shape();

        assert!(shape.contains("<TemporalValidityShape>"));
        assert!(shape.contains("eli:date_document"));
        assert!(shape.contains("legalis:expiryDate"));
        assert!(shape.contains("eli:in_force"));
    }

    #[test]
    fn test_jurisdiction_shape() {
        let generator = ShexSchemaGenerator::new();
        let shape = generator.generate_jurisdiction_shape();

        assert!(shape.contains("<JurisdictionShape>"));
        assert!(shape.contains("eli:jurisdiction"));
        assert!(shape.contains("national"));
        assert!(shape.contains("regional"));
    }

    #[test]
    fn test_versioning_shape() {
        let generator = ShexSchemaGenerator::new();
        let shape = generator.generate_versioning_shape();

        assert!(shape.contains("<VersionShape>"));
        assert!(shape.contains("eli:version"));
        assert!(shape.contains("dcterms:hasVersion"));
        assert!(shape.contains("prov:wasRevisionOf"));
        assert!(shape.contains("MinInclusive 0"));
    }

    #[test]
    fn test_linked_data_shape() {
        let generator = ShexSchemaGenerator::new();
        let shape = generator.generate_linked_data_shape();

        assert!(shape.contains("<LinkedDataShape>"));
        assert!(shape.contains("owl:sameAs"));
        assert!(shape.contains("rdfs:seeAlso"));
        assert!(shape.contains("dcterms:relation"));
    }
}
