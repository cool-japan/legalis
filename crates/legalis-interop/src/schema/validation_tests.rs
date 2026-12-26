//! Validation against XML Schema, RELAX NG and JSON Schema.

use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const F: LegalFormat = LegalFormat::LKIF;

fn schema(schema_type: SchemaType, content: &str) -> Schema {
    Schema {
        schema_type,
        content: content.to_string(),
        version: "1".to_string(),
    }
}

fn xml(schema_type: SchemaType, content: &str) -> XmlSchemaValidator {
    let mut validator = XmlSchemaValidator::new();
    validator.register_schema(F, schema(schema_type, content));
    validator
}

const ACT: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
    targetNamespace="urn:act" xmlns="urn:act" elementFormDefault="qualified">
  <xs:element name="act"><xs:complexType>
    <xs:sequence>
      <xs:element name="title" type="xs:string"/>
      <xs:element name="article" maxOccurs="unbounded"><xs:complexType>
        <xs:simpleContent><xs:extension base="xs:string">
          <xs:attribute name="number" type="xs:positiveInteger" use="required"/>
        </xs:extension></xs:simpleContent></xs:complexType></xs:element>
    </xs:sequence>
    <xs:attribute name="status"><xs:simpleType><xs:restriction base="xs:string">
      <xs:enumeration value="draft"/><xs:enumeration value="enacted"/>
    </xs:restriction></xs:simpleType></xs:attribute>
  </xs:complexType>
  <xs:unique name="numbers"><xs:selector xpath="*"/><xs:field xpath="@number"/></xs:unique>
  </xs:element>
</xs:schema>"#;

#[test]
fn xml_errors_have_their_place() -> TestResult {
    let validator = xml(SchemaType::Xsd, ACT);
    let act = |attributes: &str, content: &str| {
        format!("<act xmlns='urn:act'{attributes}>\n<title>T</title>\n{content}</act>")
    };
    let one = "<article number='1'>a</article>\n";
    assert!(validator.validate(F, &act(" status='draft'", one))?.valid);
    let cases = [
        (act(" status='old'", one), "line 1", "status"),
        (act("", &one.replace("'1'", "'0'")), "line 3", "@number"),
        (act("", "<article>a</article>"), "line 3", "number"),
        (act("", &format!("{one}{one}")), "line 4", "article[2]"),
        (act("", &format!("{one}<note/>")), "line 4", "note"),
        (act("", ""), "line 1", "article"),
        (act("", "<article>"), "line 3", "not well-formed"),
        (one.to_string(), "line 1", "article"),
        (String::new(), "", ""),
    ];
    for (document, line, what) in cases {
        let result = validator.validate(F, &document)?;
        assert!(!result.valid && !result.errors.is_empty(), "{document}");
        let found = result
            .errors
            .iter()
            .any(|e| e.contains(line) && e.contains(what));
        assert!(found, "{document}\n{:?}", result.errors);
    }
    Ok(())
}

#[test]
fn schema_documents_are_given_and_never_fetched() -> TestResult {
    let including = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:include schemaLocation="./types.xsd"/><xs:element name="a" type="small"/>
        </xs:schema>"#;
    let types = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:simpleType name="small"><xs:restriction base="xs:int">
        <xs:maxInclusive value="9"/></xs:restriction></xs:simpleType></xs:schema>"#;
    // The file exists; it is not looked for.
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("types.xsd");
    std::fs::write(&path, types)?;
    let absolute = including.replace("./types.xsd", &path.to_string_lossy());
    for content in [including, &absolute] {
        let error = xml(SchemaType::Xsd, content).validate(F, "<a>1</a>");
        assert!(matches!(&error, Err(InteropError::ValidationError(m)) if m.contains("types.xsd")));
    }
    let mut validator = xml(SchemaType::Xsd, including);
    validator.add_schema_document("types.xsd", types);
    assert!(validator.validate(F, "<a>9</a>")?.valid);
    assert!(!validator.validate(F, "<a>10</a>")?.valid);
    // Nor what the document names.
    let hint = format!(
        "<b xmlns:x='http://www.w3.org/2001/XMLSchema-instance' \
         x:noNamespaceSchemaLocation='{}'/>",
        path.display()
    );
    assert!(!validator.validate(F, &hint)?.valid);

    let including = r#"<element name="a" xmlns="http://relaxng.org/ns/structure/1.0">
        <externalRef href="b.rng"/></element>"#;
    let mut validator = xml(SchemaType::Custom, including);
    assert!(validator.validate(F, "<a><b/></a>").is_err());
    let b = r#"<element name="b" xmlns="http://relaxng.org/ns/structure/1.0"><empty/></element>"#;
    validator.add_schema_document("b.rng", b);
    assert!(validator.validate(F, "<a><b/></a>")?.valid);
    assert!(!validator.validate(F, "<a/>")?.valid);
    Ok(())
}

#[test]
fn relax_ng_has_positions_too() -> TestResult {
    let compact = "# an act\nact = element act { attribute id { text }, element title { text }+ }\nstart = act";
    let validator = xml(SchemaType::Custom, compact);
    assert!(
        validator
            .validate(F, "<act id='1'><title>T</title></act>")?
            .valid
    );
    let result = validator.validate(F, "<act id='1'>\n<title>T</title>\n<x/></act>")?;
    assert!(
        result.errors[0].starts_with("line 3, column 1"),
        "{:?}",
        result.errors
    );
    Ok(())
}

#[test]
fn what_is_not_a_schema_is_an_error() {
    let broken = ACT.replace("xs:positiveInteger", "xs:positive");
    for (schema_type, content) in [
        (SchemaType::Xsd, "schema1"),
        (SchemaType::Xsd, "<a/>"),
        (SchemaType::Xsd, broken.as_str()),
        (SchemaType::JsonSchema, "{}"),
        (SchemaType::Custom, "element a { b }"),
    ] {
        let answer = xml(schema_type, content).validate(F, "<a/>");
        assert!(
            matches!(answer, Err(InteropError::ValidationError(_))),
            "{answer:?}"
        );
    }
    let schematron = "<schema xmlns='http://purl.oclc.org/dsdl/schematron'/>";
    let answer = xml(SchemaType::Custom, schematron).validate(F, "<a/>");
    assert!(
        matches!(answer, Err(InteropError::UnsupportedFeature(_))),
        "{answer:?}"
    );
}

/// XML Schema 1.1 is used for a schema that needs it.
#[test]
fn assertions_of_version_1_1_are_checked() -> TestResult {
    let content = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:element name="range"><xs:complexType>
        <xs:attribute name="min" type="xs:int"/><xs:attribute name="max" type="xs:int"/>
        <xs:assert test="@min le @max"/></xs:complexType></xs:element></xs:schema>"#;
    let validator = xml(SchemaType::Xsd, content);
    assert!(validator.validate(F, "<range min='1' max='2'/>")?.valid);
    assert!(!validator.validate(F, "<range min='3' max='2'/>")?.valid);
    Ok(())
}

fn json(content: &str) -> JsonSchemaValidator {
    let mut validator = JsonSchemaValidator::new();
    validator.register_schema(F, schema(SchemaType::JsonSchema, content));
    validator
}

/// Vectors in the form of the official test suite: a schema, and documents
/// with whether they are valid.
#[test]
fn json_schema_2020_12_keywords() -> TestResult {
    let vectors: &[(&str, &[&str], &[&str])] = &[
        ("true", &["1", "{}"], &[]),
        ("false", &[], &["1", "{}"]),
        (
            r#"{"type": "integer"}"#,
            &["1", "1.0"],
            &["1.1", r#""1""#, "null", "true"],
        ),
        (r#"{"type": ["null", "array"]}"#, &["null", "[]"], &["{}"]),
        (
            r#"{"const": {"a": 1, "b": [2]}}"#,
            &[r#"{"b": [2], "a": 1.0}"#],
            &[r#"{"a": 1}"#],
        ),
        (
            r#"{"enum": [6, "foo", [], true]}"#,
            &["true", "[]"],
            &["4", "[0]"],
        ),
        (
            r#"{"multipleOf": 0.01}"#,
            &["0.0075e2", "4.35"],
            &["0.00751"],
        ),
        (
            r#"{"exclusiveMinimum": 1, "maximum": 3}"#,
            &["3", "1.1"],
            &["1", "3.5"],
        ),
        (
            r#"{"minLength": 2, "maxLength": 2}"#,
            &[r#""éé""#, "7"],
            &[r#""a""#, r#""abc""#],
        ),
        (
            r#"{"pattern": "^\\d+$"}"#,
            &[r#""12""#, "true"],
            &[r#""x1""#],
        ),
        (
            r#"{"prefixItems": [{"type": "integer"}, {"type": "string"}], "items": false}"#,
            &["[1, \"a\"]", "[1]", "[]"],
            &["[1, \"a\", 2]", "[\"a\"]"],
        ),
        (
            r#"{"contains": {"minimum": 5}, "minContains": 2, "maxContains": 2}"#,
            &["[5, 1, 6]"],
            &["[5]", "[5, 6, 7]"],
        ),
        (
            r#"{"uniqueItems": true}"#,
            &["[1, 2]", "[1, true]"],
            &["[1, 1.0]", "[{}, {}]"],
        ),
        (
            r#"{"properties": {"a": {"type": "string"}}, "patternProperties": {"^x": {}},
                "additionalProperties": false}"#,
            &[r#"{"a": "b", "x1": 1}"#, "[]"],
            &[r#"{"b": 1}"#, r#"{"a": 1}"#],
        ),
        (
            r#"{"dependentRequired": {"a": ["b"]}, "propertyNames": {"maxLength": 1}}"#,
            &[r#"{"a": 1, "b": 2}"#, "{}"],
            &[r#"{"a": 1}"#, r#"{"bb": 1}"#],
        ),
        (
            r#"{"if": {"exclusiveMaximum": 0}, "then": {"minimum": -10}, "else": {"multipleOf": 2}}"#,
            &["-1", "4"],
            &["-100", "3"],
        ),
        (
            r#"{"oneOf": [{"type": "integer"}, {"minimum": 2}], "not": {"const": 0}}"#,
            &["1", "2.5"],
            &["3", "1.5", "0"],
        ),
        (
            r##"{"$defs": {"node": {"properties": {"next": {"$ref": "#/$defs/node"}},
                "required": ["v"]}}, "$ref": "#/$defs/node"}"##,
            &[r#"{"v": 1, "next": {"v": 2}}"#],
            &[r#"{"v": 1, "next": {}}"#],
        ),
        (
            r#"{"allOf": [{"properties": {"a": true}}], "unevaluatedProperties": false}"#,
            &[r#"{"a": 1}"#],
            &[r#"{"b": 1}"#],
        ),
    ];
    for (content, valid, invalid) in vectors {
        let validator = json(content);
        for document in *valid {
            let result = validator.validate(F, document)?;
            assert!(result.valid, "{content} {document} {:?}", result.errors);
        }
        for document in *invalid {
            let result = validator.validate(F, document)?;
            assert!(
                !result.valid && !result.errors.is_empty(),
                "{content} {document}"
            );
        }
    }
    Ok(())
}

#[test]
fn json_errors_name_the_value_and_the_keyword() -> TestResult {
    let validator =
        json(r#"{"properties": {"a": {"items": {"type": "integer"}}}, "required": ["b"]}"#);
    let result = validator.validate(F, r#"{"a": [1, "x"]}"#)?;
    let errors = result.errors.join("\n");
    assert_eq!(result.errors.len(), 2);
    assert!(
        errors.contains("/a/1: ") && errors.contains("/properties/a/items/type"),
        "{errors}"
    );
    assert!(
        errors.contains("/: ") && errors.contains("\"b\""),
        "{errors}"
    );
    let result = validator.validate(F, "{key: 1}")?;
    assert!(result.errors[0].contains("line 1"), "{:?}", result.errors);
    Ok(())
}

#[test]
fn json_references_are_given_and_never_fetched() -> TestResult {
    let content = r#"{"$ref": "https://schemas.example/id.json#/$defs/id"}"#;
    let error = json(content).validate(F, "1");
    assert!(matches!(&error, Err(InteropError::ValidationError(m)) if m.contains("example")));
    let mut validator = json(content);
    validator.add_schema_document(
        "https://schemas.example/id.json",
        r#"{"$defs": {"id": {"type": "string"}}}"#,
    );
    assert!(validator.validate(F, r#""a""#)?.valid);
    assert!(!validator.validate(F, "1")?.valid);
    let mut validator = json(r#"{"$ref": "id.json"}"#);
    validator.add_schema_document("id.json", r#"{"type": "string"}"#);
    assert!(!validator.validate(F, "1")?.valid);
    for broken in [
        "schema1",
        "[]",
        r#"{"type": "integr"}"#,
        r#"{"$ref": "file:///etc/hosts"}"#,
    ] {
        let answer = json(broken).validate(F, "1");
        assert!(
            matches!(answer, Err(InteropError::ValidationError(_))),
            "{broken} {answer:?}"
        );
    }
    let xsd = {
        let mut validator = JsonSchemaValidator::new();
        validator.register_schema(F, schema(SchemaType::Xsd, "{}"));
        validator.validate(F, "1")
    };
    assert!(xsd.is_err());
    Ok(())
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(64))]
    #[test]
    fn mutated_schemas_and_documents_do_not_panic(
        cut in 0..ACT.len(), length in 0_usize..40, insert in "[<>/a-z\"= ]{0,6}",
    ) {
        if let (Some(before), Some(after)) = (ACT.get(..cut), ACT.get((cut + length).min(ACT.len())..)) {
            let changed = format!("{before}{insert}{after}");
            let _ = xml(SchemaType::Xsd, &changed).validate(F, "<act xmlns='urn:act'/>");
            let _ = xml(SchemaType::Xsd, ACT).validate(F, &changed);
            let one = schema(SchemaType::Xsd, ACT);
            let other = schema(SchemaType::Xsd, &changed);
            let _ = SchemaCompatibilityChecker::new().compare(&one, &other);
            let _ = SchemaCompatibilityChecker::new().compare(&other, &one);
        }
    }
}
