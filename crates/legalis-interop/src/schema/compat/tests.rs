//! Pairs of schemas with the known answer in both directions.

use super::*;
use Compatibility::{Breaking, Compatible, Undecided};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn schema(schema_type: SchemaType, content: &str) -> Schema {
    Schema {
        schema_type,
        content: content.to_string(),
        version: "1".to_string(),
    }
}

fn compare(kind: SchemaType, one: &str, other: &str) -> InteropResult<SchemaComparison> {
    SchemaCompatibilityChecker::new().compare(&schema(kind, one), &schema(kind, other))
}

fn check(kind: SchemaType, cases: &[(&str, &str, Compatibility, Compatibility)]) -> TestResult {
    for (old, new, forward, back) in cases {
        for (one, other, expected) in [(old, new, forward), (new, old, back)] {
            let found = compare(kind, one, other)?;
            assert_eq!(found.outcome(), *expected, "{one}\n-> {other}\n{found:#?}");
        }
        for same in [old, new] {
            let found = compare(kind, same, same)?;
            assert_eq!(found.outcome(), Compatible, "{same}\n{found:#?}");
        }
    }
    Ok(())
}

#[test]
fn json_schemas() -> TestResult {
    check(
        SchemaType::JsonSchema,
        &[
            (
                r#"{"type": "integer"}"#,
                r#"{"type": "number"}"#,
                Compatible,
                Breaking,
            ),
            (
                r#"{"type": "string"}"#,
                r#"{"type": "integer"}"#,
                Breaking,
                Breaking,
            ),
            (
                r#"{"enum": ["a"]}"#,
                r#"{"enum": ["a", "b"]}"#,
                Compatible,
                Breaking,
            ),
            (
                r#"{"maximum": 5}"#,
                r#"{"exclusiveMaximum": 6}"#,
                Compatible,
                Breaking,
            ),
            (
                r#"{"type": "object", "additionalProperties": false, "properties": {"a": {}}}"#,
                r#"{"type": "object", "additionalProperties": false, "properties": {"a": {}, "b": {}}}"#,
                Compatible,
                Breaking,
            ),
            (
                r##"{"$ref": "#/$defs/x", "$defs": {"x": {"minLength": 2}}}"##,
                r#"{"minLength": 1}"#,
                Compatible,
                Breaking,
            ),
            (
                r#"{"anyOf": [{"type": "null"}, {"type": "string"}]}"#,
                r#"{"type": ["string", "null"]}"#,
                Compatible,
                Compatible,
            ),
        ],
    )?;
    assert!(compare(SchemaType::JsonSchema, "{}", r#"{"type": 1}"#).is_err());
    assert!(
        compare(
            SchemaType::JsonSchema,
            "{}",
            r#"{"$ref": "http://x.example/"}"#
        )
        .is_err()
    );
    Ok(())
}

fn xsd(content: &str) -> String {
    format!(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">{content}</xs:schema>"#)
}

/// A root element with these particles and attributes.
fn root(content: &str) -> String {
    xsd(&format!(
        r#"<xs:element name="r"><xs:complexType>{content}</xs:complexType></xs:element>"#
    ))
}

fn check_xsd(cases: &[(String, String, Compatibility, Compatibility)]) -> TestResult {
    let cases: Vec<_> = cases
        .iter()
        .map(|(a, b, c, d)| (a.as_str(), b.as_str(), *c, *d))
        .collect();
    check(SchemaType::Xsd, &cases)
}

#[test]
fn xml_content_models() -> TestResult {
    let element = |name: &str, occurs: &str| {
        format!(r#"<xs:element name="{name}" type="xs:string" {occurs}/>"#)
    };
    let (a, b) = (element("a", ""), element("b", ""));
    let optional = element("b", r#"minOccurs="0""#);
    let sequence = |content: &str| root(&format!("<xs:sequence>{content}</xs:sequence>"));
    let all = |content: &str| root(&format!("<xs:all>{content}</xs:all>"));
    let choice =
        |occurs: &str, content: &str| root(&format!("<xs:choice {occurs}>{content}</xs:choice>"));
    let many =
        |min: u32, max: &str| element("a", &format!(r#"minOccurs="{min}" maxOccurs="{max}""#));
    check_xsd(&[
        (
            sequence(&a),
            sequence(&format!("{a}{optional}")),
            Compatible,
            Breaking,
        ),
        (
            sequence(&a),
            sequence(&format!("{a}{b}")),
            Breaking,
            Breaking,
        ),
        (
            sequence(&format!("{a}{b}")),
            all(&format!("{a}{b}")),
            Compatible,
            Breaking,
        ),
        (
            all(&format!("{a}{b}")),
            choice(
                "",
                &format!("<xs:sequence>{a}{b}</xs:sequence><xs:sequence>{b}{a}</xs:sequence>"),
            ),
            Compatible,
            Compatible,
        ),
        (
            sequence(&format!("{a}{b}")),
            choice(r#"maxOccurs="unbounded""#, &format!("{a}{b}")),
            Compatible,
            Breaking,
        ),
        (
            sequence(&many(2, "3")),
            sequence(&many(1, "4")),
            Compatible,
            Breaking,
        ),
        (
            sequence(&many(2, "3")),
            sequence(&many(3, "4")),
            Breaking,
            Breaking,
        ),
        (
            sequence(&many(0, "400")),
            sequence(&many(0, "unbounded")),
            Compatible,
            Breaking,
        ),
        (
            sequence(&a),
            sequence(r#"<xs:any processContents="skip"/>"#),
            Compatible,
            Undecided,
        ),
        (
            sequence(&a),
            sequence(r#"<xs:any processContents="strict"/>"#),
            Breaking,
            Undecided,
        ),
        (
            sequence(&a),
            sequence(r#"<xs:any namespace="urn:x" processContents="lax"/>"#),
            Breaking,
            Undecided,
        ),
        (root(""), sequence(&optional), Compatible, Breaking),
    ])?;
    // A repetition that the automaton does not count exactly.
    let found = compare(
        SchemaType::Xsd,
        &sequence(&many(0, "9000")),
        &sequence(&many(0, "8000")),
    )?;
    assert_eq!(found.outcome(), Undecided);
    let found = compare(
        SchemaType::Xsd,
        &sequence(&a),
        &sequence(&format!("{a}{b}")),
    )?;
    assert!(
        found.breaking[0].contains("'b' is required now after 'a'"),
        "{found:?}"
    );
    Ok(())
}

#[test]
fn xml_attributes_types_and_values() -> TestResult {
    let attribute = |rest: &str| root(&format!(r#"<xs:attribute name="x" {rest}/>"#));
    let value = |base: &str, facets: &str| {
        xsd(&format!(
            r#"<xs:element name="v"><xs:simpleType><xs:restriction base="xs:{base}">{facets}
            </xs:restriction></xs:simpleType></xs:element>"#
        ))
    };
    let plain = |name: &str| xsd(&format!(r#"<xs:element name="v" type="xs:{name}"/>"#));
    let words = |list: &[&str]| -> String {
        list.iter()
            .map(|w| format!(r#"<xs:enumeration value="{w}"/>"#))
            .collect()
    };
    check_xsd(&[
        (
            attribute(r#"type="xs:int""#),
            attribute(r#"type="xs:integer""#),
            Compatible,
            Breaking,
        ),
        (
            attribute(r#"type="xs:int" use="required""#),
            attribute(r#"type="xs:int""#),
            Compatible,
            Breaking,
        ),
        (
            attribute(r#"type="xs:int" fixed="1""#),
            attribute(r#"type="xs:int""#),
            Compatible,
            Breaking,
        ),
        (
            root(""),
            attribute(r#"type="xs:int""#),
            Compatible,
            Breaking,
        ),
        (
            attribute(r#"type="xs:int""#),
            root(r#"<xs:anyAttribute processContents="skip"/>"#),
            Compatible,
            Breaking,
        ),
        (
            attribute(r#"type="xs:ID""#),
            attribute(r#"type="xs:NCName""#),
            Undecided,
            Undecided,
        ),
        (
            value("string", &words(&["a", "b"])),
            value("string", &words(&["b", "a", "c"])),
            Compatible,
            Breaking,
        ),
        (
            value(
                "decimal",
                r#"<xs:minInclusive value="1"/><xs:maxExclusive value="5"/>"#,
            ),
            value(
                "decimal",
                r#"<xs:minExclusive value="0"/><xs:maxInclusive value="5"/>"#,
            ),
            Compatible,
            Breaking,
        ),
        (
            value("string", r#"<xs:length value="3"/>"#),
            value("string", r#"<xs:maxLength value="3"/>"#),
            Compatible,
            Breaking,
        ),
        (
            value("token", r#"<xs:pattern value="[a-c]"/>"#),
            plain("token"),
            Compatible,
            Breaking,
        ),
        (
            value("token", r#"<xs:pattern value="[a-c]"/>"#),
            value("token", r#"<xs:pattern value="[a-c]|dd"/>"#),
            Undecided,
            Undecided,
        ),
        (plain("date"), plain("dateTime"), Breaking, Breaking),
        (value("int", ""), plain("string"), Compatible, Breaking),
        (
            xsd(
                r#"<xs:element name="v"><xs:simpleType><xs:list itemType="xs:int"/></xs:simpleType></xs:element>"#,
            ),
            xsd(
                r#"<xs:element name="v"><xs:simpleType><xs:list itemType="xs:integer"/></xs:simpleType></xs:element>"#,
            ),
            Compatible,
            Breaking,
        ),
        (
            plain("int"),
            xsd(
                r#"<xs:element name="v"><xs:simpleType><xs:union memberTypes="xs:date xs:int"/></xs:simpleType></xs:element>"#,
            ),
            // xsi:type can name what derives from the member as well.
            Compatible,
            Breaking,
        ),
        (
            plain("int"),
            xsd(r#"<xs:element name="v" type="xs:int" nillable="true"/>"#),
            Compatible,
            Breaking,
        ),
        (
            plain("int"),
            xsd(r#"<xs:element name="w" type="xs:int"/>"#),
            Breaking,
            Breaking,
        ),
    ])
}

#[test]
fn recursion_substitution_and_selected_types() -> TestResult {
    let tree = |extra: &str| {
        xsd(&format!(
            r#"<xs:element name="n" type="node"/><xs:complexType name="node"><xs:sequence>
            <xs:element name="n" type="node" minOccurs="0" maxOccurs="unbounded"/>{extra}
            </xs:sequence></xs:complexType>"#
        ))
    };
    let optional = r#"<xs:element name="note" type="xs:string" minOccurs="0"/>"#;
    let group = |member: &str| {
        xsd(&format!(
            r#"<xs:element name="head" type="xs:string" abstract="true"/>
            <xs:element name="one" type="xs:string" substitutionGroup="head"/>{member}
            <xs:element name="r"><xs:complexType><xs:sequence><xs:element ref="head"/>
            </xs:sequence></xs:complexType></xs:element>"#
        ))
    };
    let two = r#"<xs:element name="two" type="xs:string" substitutionGroup="head"/>"#;
    let base = |derived: &str| {
        xsd(&format!(
            r#"<xs:complexType name="base"><xs:sequence/></xs:complexType>
            <xs:element name="r" type="base"/>{derived}"#
        ))
    };
    let derived = r#"<xs:complexType name="more"><xs:complexContent><xs:extension base="base">
        <xs:attribute name="x"/></xs:extension></xs:complexContent></xs:complexType>"#;
    check_xsd(&[
        (tree(""), tree(optional), Compatible, Breaking),
        (group(""), group(two), Compatible, Breaking),
        (base(""), base(derived), Compatible, Breaking),
    ])
}

#[test]
fn a_declaration_beside_a_wildcard_and_an_abstract_one() -> TestResult {
    let any = r#"<xs:any processContents="skip" minOccurs="0" maxOccurs="unbounded"/>"#;
    let many = r#"<xs:choice minOccurs="0" maxOccurs="unbounded">
        <xs:element name="a" type="xs:int"/><xs:any processContents="skip"/></xs:choice>"#;
    // Only XML Schema 1.1 allows the second one.
    check_xsd(&[(
        root(&format!("<xs:sequence>{any}</xs:sequence>")),
        root(many),
        Undecided,
        Compatible,
    )])?;
    let head = r#"<xs:element name="head" type="xs:string"/>"#;
    let local = root(&format!("<xs:sequence>{head}</xs:sequence>"));
    let referring = xsd(
        r#"<xs:element name="head" type="xs:string" abstract="true"/>
        <xs:element name="r"><xs:complexType><xs:sequence><xs:element ref="head"/>
        </xs:sequence></xs:complexType></xs:element>"#,
    );
    let found = compare(SchemaType::Xsd, &local, &referring)?;
    assert_eq!(found.outcome(), Breaking, "{found:?}");
    Ok(())
}

#[test]
fn new_constraints_are_not_overlooked() -> TestResult {
    let element = |constraint: &str| {
        xsd(&format!(
            r#"<xs:element name="r"><xs:complexType><xs:sequence>
            <xs:element name="a" maxOccurs="unbounded" type="xs:string"/></xs:sequence>
            </xs:complexType>{constraint}</xs:element>"#
        ))
    };
    let unique = r#"<xs:unique name="u"><xs:selector xpath="a"/><xs:field xpath="."/></xs:unique>"#;
    let assertion = r#"<xs:complexType><xs:sequence>
            <xs:element name="a" maxOccurs="unbounded" type="xs:string"/></xs:sequence>
            <xs:assert test="count(a) lt 3"/></xs:complexType>"#;
    let asserted = xsd(&format!(r#"<xs:element name="r">{assertion}</xs:element>"#));
    check_xsd(&[
        (element(""), element(unique), Undecided, Compatible),
        (element(""), asserted, Undecided, Compatible),
    ])
}

#[test]
fn the_result_is_valid_only_when_it_is_shown() -> TestResult {
    let checker = SchemaCompatibilityChecker::new();
    let mut old = schema(SchemaType::JsonSchema, "{}");
    let new = schema(SchemaType::JsonSchema, "{}");
    old.version = "0".to_string();
    let result = checker.check_compatibility(&old, &new)?;
    assert!(result.valid && result.warnings[0].contains("versions differ"));

    let custom = |text| schema(SchemaType::Custom, text);
    assert!(
        checker
            .check_compatibility(&custom("a"), &custom("a"))?
            .valid
    );
    let result = checker.check_compatibility(&custom("a"), &custom("b"))?;
    assert!(!result.valid && result.errors[0].starts_with("undecided: "));
    assert!(!checker.check_compatibility(&custom("a"), &new)?.valid);
    // What is not a schema is compatible with nothing.
    let text = schema(SchemaType::Xsd, "schema1");
    assert!(checker.check_compatibility(&text, &text).is_err());
    Ok(())
}
