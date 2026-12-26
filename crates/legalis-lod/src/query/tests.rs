use super::*;
use crate::rdf_io::Quad;

const DATA: &str = r#"
@prefix : <https://example.org/> .
@prefix eli: <http://data.europa.eu/eli/ontology#> .
@prefix legalis: <https://legalis.dev/ontology#> .
@prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
:a a legalis:Statute ; eli:title "Alpha" ; eli:version 3 ; eli:jurisdiction "JP" ;
   legalis:references :b ; eli:date_document "2020-01-01"^^xsd:date .
:b a legalis:Statute ; eli:title "Beta"@en ; eli:version 1.5 ; eli:jurisdiction "JP" ;
   legalis:references :c .
:c a legalis:Statute ; eli:title "Gamma" ; eli:version 2e0 ; eli:jurisdiction "FR" ;
   legalis:references :a .
:d a legalis:Draft ; eli:title "Delta" ; legalis:note [ eli:title "inner" ] .
"#;

fn dataset(text: &str) -> Dataset {
    let quads = crate::rdf_io::parse_quads(crate::RdfFormat::TriG, text, None).expect("data");
    Dataset::from_quads(&quads, &Namespaces::default()).expect("dataset")
}

fn options() -> QueryOptions {
    QueryOptions::new()
        .with_prefix("", "https://example.org/")
        .with_now(DateTime::from_timestamp(1_700_000_000, 0).expect("time"))
        .with_seed(7)
}

fn show(value: &Option<RdfValue>) -> String {
    match value {
        None => "-".to_string(),
        Some(RdfValue::Uri(iri)) => iri
            .strip_prefix("https://example.org/")
            .unwrap_or(iri)
            .to_string(),
        Some(RdfValue::Literal(text, None)) => text.clone(),
        Some(RdfValue::Literal(text, Some(language))) => format!("{text}@{language}"),
        Some(RdfValue::TypedLiteral(text, _)) => text.clone(),
        Some(RdfValue::BlankNode(_)) => "_:".to_string(),
    }
}

fn rows_of(dataset: &Dataset, query: &str) -> Vec<String> {
    match dataset.query_with(query, &options()) {
        Ok(QueryResults::Solutions(s)) => s
            .rows
            .iter()
            .map(|row| row.iter().map(show).collect::<Vec<_>>().join(" "))
            .collect(),
        other => panic!("{query}: {other:?}"),
    }
}

fn rows(query: &str) -> Vec<String> {
    rows_of(&dataset(DATA), query)
}

fn sorted(query: &str) -> Vec<String> {
    let mut rows = rows(query);
    rows.sort();
    rows
}

/// The value of one expression; `-` for an error.
fn value(expression: &str) -> String {
    let rows = rows(&format!("SELECT ({expression} AS ?x) {{}}"));
    assert_eq!(rows.len(), 1, "{expression}");
    rows[0].clone()
}

#[test]
fn patterns() {
    let q = "SELECT ?s WHERE { ?s a legalis:Statute ; eli:jurisdiction \"JP\" }";
    assert_eq!(sorted(q), ["a", "b"]);
    assert_eq!(rows("SELECT ?t { :zzz eli:title ?t }").len(), 0);
    assert_eq!(rows("SELECT ?p { :a ?p ?p }").len(), 0);
    assert_eq!(rows("SELECT * {}"), [""]);
    assert_eq!(rows("SELECT ?t { [] eli:title ?t }").len(), 5);
}

#[test]
fn optional_union_minus() {
    assert_eq!(
        sorted(
            "SELECT ?s ?r { ?s eli:title ?t OPTIONAL { ?s legalis:references ?r } FILTER isIRI(?s) }"
        ),
        ["a b", "b c", "c a", "d -"]
    );
    // The condition of an OPTIONAL sees both sides.
    assert_eq!(
        sorted(
            "SELECT ?s ?v { ?s eli:jurisdiction ?j OPTIONAL { ?s eli:version ?v FILTER(?v > 1.6 && ?j = 'JP') } }"
        ),
        ["a 3", "b -", "c -"]
    );
    assert_eq!(
        sorted("SELECT ?s { { ?s eli:jurisdiction 'FR' } UNION { ?s a legalis:Draft } }"),
        ["c", "d"]
    );
    assert_eq!(
        sorted("SELECT ?s { ?s a legalis:Statute MINUS { ?s eli:jurisdiction 'JP' } }"),
        ["c"]
    );
    // MINUS without a common variable removes nothing.
    assert_eq!(
        rows("SELECT ?s { ?s a legalis:Draft MINUS { ?x eli:jurisdiction 'JP' } }"),
        ["d"]
    );
}

#[test]
fn exists_substitutes_the_solution() {
    let q = "SELECT ?s { ?s a legalis:Statute FILTER NOT EXISTS { ?o legalis:references ?s . ?o eli:jurisdiction 'JP' } }";
    assert_eq!(rows(q), ["a"]);
    // A filter inside of EXISTS sees the variable outside of it.
    let q = "SELECT ?s { ?s eli:version ?v FILTER EXISTS { ?x eli:version ?w FILTER(?w > ?v) } }";
    assert_eq!(sorted(q), ["b", "c"]);
    // So does one behind a MINUS, whose substituted variable is not shared.
    let q = "SELECT ?s { ?s a legalis:Draft FILTER EXISTS { ?s eli:title ?t MINUS { ?s a legalis:Draft } } }";
    assert_eq!(rows(q), ["d"]);
}

#[test]
fn paths() {
    assert_eq!(
        sorted("SELECT ?x { :a legalis:references+ ?x }"),
        ["a", "b", "c"]
    );
    assert_eq!(
        sorted("SELECT ?x { ?x legalis:references/legalis:references :a }"),
        ["b"]
    );
    assert_eq!(sorted("SELECT ?x { :a ^legalis:references ?x }"), ["c"]);
    assert_eq!(
        sorted("SELECT ?x { :a legalis:references? ?x }"),
        ["a", "b"]
    );
    assert_eq!(
        sorted("SELECT ?x { ?x legalis:references* :a }"),
        ["a", "b", "c"]
    );
    assert_eq!(
        rows("SELECT ?x { :unknown legalis:references* ?x }"),
        ["unknown"]
    );
    assert_eq!(rows("SELECT ?x { ?x legalis:references+ ?x }").len(), 3);
    assert_eq!(
        sorted(
            "SELECT ?x { :a !(rdf:type|eli:title|eli:version|eli:jurisdiction|eli:date_document) ?x }"
        ),
        ["b"]
    );
    assert_eq!(
        sorted("SELECT ?x { :d legalis:note/eli:title ?x }"),
        ["inner"]
    );
    assert_eq!(
        sorted("SELECT ?t { :a (eli:title|eli:jurisdiction) ?t }"),
        ["Alpha", "JP"]
    );
}

#[test]
fn modifiers_and_aggregates() {
    assert_eq!(
        rows("SELECT ?s { ?s eli:version ?v } ORDER BY DESC(?v)"),
        ["a", "c", "b"]
    );
    assert_eq!(
        rows("SELECT ?s { ?s eli:version ?v } ORDER BY ?v LIMIT 1 OFFSET 1"),
        ["c"]
    );
    assert_eq!(
        rows("SELECT DISTINCT ?j { ?s eli:jurisdiction ?j } ORDER BY ?j"),
        ["FR", "JP"]
    );
    assert_eq!(
        rows(
            "SELECT ?j (COUNT(?s) AS ?n) (SUM(?v) AS ?t) { ?s eli:jurisdiction ?j ; eli:version ?v } GROUP BY ?j ORDER BY DESC(?n)"
        ),
        ["JP 2 4.5", "FR 1 2.0E0"]
    );
    assert_eq!(
        rows("SELECT ?j { ?s eli:jurisdiction ?j } GROUP BY ?j HAVING(COUNT(*) > 1)"),
        ["JP"]
    );
    assert_eq!(
        rows("SELECT (COUNT(*) AS ?n) (SUM(?x) AS ?s) (MIN(?x) AS ?m) { ?x a :None }"),
        ["0 0 -"]
    );
    assert_eq!(
        rows("SELECT ?x (COUNT(*) AS ?n) { ?x a :None } GROUP BY ?x").len(),
        0
    );
    assert_eq!(
        rows("SELECT (AVG(?v) AS ?a) { VALUES ?v { 1 2 4 } }")[0][..5],
        *"2.333"
    );
    // A string among the numbers makes the sum an error, not a guess.
    assert_eq!(
        rows("SELECT (SUM(?v) AS ?a) { VALUES ?v { 1 'x' } }"),
        ["-"]
    );
    assert_eq!(
        rows(
            "SELECT (GROUP_CONCAT(DISTINCT ?j; separator=',') AS ?g) { { SELECT ?j { ?s eli:jurisdiction ?j } ORDER BY ?j } }"
        ),
        ["FR,JP"]
    );
}

#[test]
fn sub_queries_and_values() {
    assert_eq!(
        rows(
            "SELECT ?s ?t { { SELECT ?s { ?s eli:version ?v } ORDER BY DESC(?v) LIMIT 1 } ?s eli:title ?t }"
        ),
        ["a Alpha"]
    );
    // ?v inside of the sub-query is another variable.
    assert_eq!(
        rows("SELECT ?s ?v { VALUES ?v { 9 } { SELECT ?s { ?s eli:version ?v FILTER(?v = 3) } } }"),
        ["a 9"]
    );
    assert_eq!(
        sorted(
            "SELECT ?s ?j { ?s eli:jurisdiction ?j VALUES (?s ?j) { (:a UNDEF) (UNDEF 'FR') } }"
        ),
        ["a JP", "c FR"]
    );
}

#[test]
fn values_are_compared_not_their_text() {
    for (expression, expected) in [
        ("1 = 1.0", "true"),
        ("'01'^^xsd:integer = 1", "true"),
        ("'1' = 1", "-"),
        ("'a' < 'b'", "true"),
        (
            "'2020-01-01T00:00:00Z'^^xsd:dateTime = '2020-01-01T01:00:00+01:00'^^xsd:dateTime",
            "true",
        ),
        ("'2020-01-02'^^xsd:date > '2020-01-01'^^xsd:date", "true"),
        ("'NaN'^^xsd:double = 'NaN'^^xsd:double", "false"),
        ("<https://example.org/a> = :a", "true"),
        ("'x'@en = 'x'@fr", "false"),
        ("'x'@en = 'x'", "-"),
        ("1/0", "-"),
        ("1/2", "0.5"),
        ("2 + 3 * 4", "14"),
        ("9223372036854775807 + 1", "-"),
        ("-(3)", "-3"),
        ("1 IN (2, 1/0, 1)", "true"),
        ("1 IN (2, 1/0)", "-"),
        ("1 NOT IN (2, 3)", "true"),
        ("(1/0 = 1) || true", "true"),
        ("(1/0 = 1) && true", "-"),
        ("!('')", "true"),
        ("COALESCE(?unbound, 5)", "5"),
        ("IF(1 > 2, 'a', 'b')", "b"),
        ("BOUND(?unbound)", "false"),
    ] {
        assert_eq!(value(expression), expected, "{expression}");
    }
}

#[test]
fn functions() {
    for (expression, expected) in [
        ("STRLEN('民法')", "2"),
        ("SUBSTR('foobar', 4)", "bar"),
        ("SUBSTR('foobar', 0, 3)", "fo"),
        ("UCASE('a'@en)", "A@en"),
        ("STRBEFORE('abc', 'b')", "a"),
        ("STRAFTER('abc', 'z')", ""),
        ("CONTAINS('abc'@en, 'b'@fr)", "-"),
        ("CONCAT('a'@en, 'b'@en)", "ab@en"),
        ("CONCAT('a'@en, 'b')", "ab"),
        ("REPLACE('abcb', '(b)', '[$1]')", "a[b]c[b]"),
        ("REPLACE('a.b', '.', '-', 'q')", "a-b"),
        ("REPLACE('abc', 'x*', '-')", "-"),
        ("REGEX('Alpha', '^al', 'i')", "true"),
        ("REGEX('a', '(')", "-"),
        ("ENCODE_FOR_URI('a/b ü')", "a%2Fb%20%C3%BC"),
        ("LANGMATCHES(LANG('x'@de-CH), 'de')", "true"),
        ("DATATYPE(1.5)", "http://www.w3.org/2001/XMLSchema#decimal"),
        ("STR(:a)", "https://example.org/a"),
        ("STRDT('7', xsd:integer) + 1", "8"),
        ("STRLANG('a', 'ja')", "a@ja"),
        ("ROUND(2.5)", "3"),
        ("FLOOR(-1.5)", "-2"),
        ("ABS(-1)", "1"),
        ("YEAR('2020-05-06T07:08:09Z'^^xsd:dateTime)", "2020"),
        ("TZ('2020-05-06T07:08:09+09:00'^^xsd:dateTime)", "+09:00"),
        ("NOW()", "2023-11-14T22:13:20Z"),
        ("xsd:integer('12')", "12"),
        ("xsd:integer(-1.9)", "-1"),
        ("xsd:integer('x')", "-"),
        ("xsd:boolean(0)", "false"),
        (
            "xsd:date('2020-05-06T07:08:09Z'^^xsd:dateTime)",
            "2020-05-06Z",
        ),
        ("MD5('abc')", "900150983cd24fb0d6963f7d28e17f72"),
        ("SHA1('abc')", "a9993e364706816aba3e25717850c26c9cd0d89d"),
        ("ISNUMERIC('abc'^^xsd:integer)", "false"),
    ] {
        assert_eq!(value(expression), expected, "{expression}");
    }
    assert!(value("SHA256('abc')").starts_with("ba7816bf"));
    assert_eq!(value("RAND()"), value("RAND()"));
    assert_ne!(value("STRUUID()"), "-");
}

#[test]
fn what_is_missing_is_named() {
    let dataset = dataset(DATA);
    let error = |query: &str| dataset.query(query).expect_err(query);
    for query in [
        "SELECT * { SERVICE <https://example.org/sparql> { ?s ?p ?o } }",
        "SELECT * { SERVICE SILENT <https://example.org/sparql> { ?s ?p ?o } }",
        "SELECT (<https://example.org/f>(1) AS ?x) {}",
        "SELECT (BNODE('x') AS ?x) {}",
    ] {
        assert!(
            matches!(error(query), QueryError::Unsupported(_)),
            "{query}"
        );
    }
    for query in ["SELECT (NOW() AS ?x) {}", "SELECT * { FILTER(RAND() < 2) }"] {
        assert!(
            matches!(error(query), QueryError::NotConfigured(_)),
            "{query}"
        );
    }
    assert!(matches!(
        error("SELECT * FROM <urn:x:y> {}"),
        QueryError::UnknownGraph(_)
    ));
    for query in [
        "",
        "SELECT",
        "SELECT * { ?s ?p }",
        "INSERT DATA { <a:b> <a:c> 1 }",
        "SELECT * { ?s nope:x ?o }",
    ] {
        assert!(matches!(error(query), QueryError::Syntax(_)), "{query}");
    }
}

#[test]
fn named_graphs() {
    let data = dataset(
        "@prefix : <https://example.org/> . { :x :in :default } :g1 { :x :in 1 } :g2 { :x :in 2 . :y :in 2 }",
    );
    assert_eq!(rows_of(&data, "SELECT ?v { :x :in ?v }"), ["default"]);
    assert_eq!(
        rows_of(&data, "SELECT ?g ?v { GRAPH ?g { :x :in ?v } }"),
        ["g1 1", "g2 2"]
    );
    assert_eq!(
        rows_of(&data, "SELECT ?v { GRAPH :g2 { ?x :in ?v } }"),
        ["2", "2"]
    );
    assert_eq!(
        rows_of(&data, "SELECT ?v { GRAPH :none { ?x :in ?v } }").len(),
        0
    );
    assert_eq!(
        rows_of(
            &data,
            "SELECT ?v FROM :g1 FROM :g2 { :x :in ?v } ORDER BY ?v"
        ),
        ["1", "2"]
    );
    assert_eq!(
        rows_of(&data, "SELECT ?g FROM NAMED :g1 { GRAPH ?g { ?s ?p ?o } }"),
        ["g1"]
    );
    assert_eq!(
        rows_of(&data, "SELECT ?v FROM NAMED :g1 { ?s ?p ?v }").len(),
        0
    );
}

#[test]
fn construct_and_describe() {
    let data = dataset(DATA);
    let graph = |query: &str| match data.query_with(query, &options()) {
        Ok(QueryResults::Graph(triples)) => triples,
        other => panic!("{other:?}"),
    };
    let triples =
        graph("CONSTRUCT { ?s :about [ :title ?t ] } { ?s eli:title ?t FILTER(isIRI(?s)) }");
    assert_eq!(triples.len(), 8);
    let blanks: std::collections::HashSet<_> = triples
        .iter()
        .filter(|t| t.subject.starts_with("_:"))
        .map(|t| t.subject.clone())
        .collect();
    assert_eq!(blanks.len(), 4);
    // A literal cannot be a subject; that statement is left out.
    assert!(graph("CONSTRUCT { ?t :of ?s } { ?s eli:title ?t }").is_empty());
    let described = graph("DESCRIBE :d");
    assert_eq!(described.len(), 4);
    assert!(
        described
            .iter()
            .any(|t| t.object == RdfValue::string("inner"))
    );
    assert_eq!(
        data.query("ASK { ?s ?p 'nothing' }"),
        Ok(QueryResults::Boolean(false))
    );
}

#[test]
fn geometry_functions() {
    let data = dataset(
        r#"@prefix geo: <http://www.opengis.net/ont/geosparql#> . @prefix : <https://example.org/> .
        :big geo:asWKT "POLYGON ((0 0, 9 0, 9 9, 0 9, 0 0))"^^geo:wktLiteral .
        :small geo:asWKT "POLYGON ((1 1, 2 1, 2 2, 1 2, 1 1))"^^geo:wktLiteral .
        :bad geo:asWKT "nonsense"^^geo:wktLiteral ."#,
    );
    let q = |filter: &str| {
        rows_of(
            &data,
            &format!(
                "PREFIX geo: <http://www.opengis.net/ont/geosparql#> PREFIX geof: <http://www.opengis.net/def/function/geosparql/> SELECT ?s {{ ?s geo:asWKT ?w FILTER({filter}) }} ORDER BY ?s"
            ),
        )
    };
    assert_eq!(
        q("geof:sfContains(?w, 'POINT (5 5)'^^geo:wktLiteral)"),
        ["big"]
    );
    assert_eq!(
        q("geof:sfContains(?w, 'POINT (1.5 1.5)'^^geo:wktLiteral)"),
        ["big", "small"]
    );
    let metre = "<http://www.opengis.net/def/uom/OGC/1.0/metre>";
    assert_eq!(
        q(&format!(
            "geof:distance(?w, 'POINT (5 5)'^^geo:wktLiteral, {metre}) > 1000"
        )),
        ["small"]
    );
    assert_eq!(q("geof:metricArea(?w) > 1e11"), ["big"]);
}

#[test]
fn work_is_limited() {
    let mut text = String::new();
    for i in 0..200 {
        text.push_str(&format!(
            "<https://example.org/{i}> <https://example.org/p> {i} .\n"
        ));
    }
    let data = dataset(&text);
    let cross = "SELECT * { ?a ?p ?b . ?c ?q ?d . ?e ?r ?f . ?g ?s ?h }";
    assert!(matches!(data.query(cross), Err(QueryError::Limit(_))));
    let mut limits = QueryLimits::default();
    limits.max_steps = 100;
    let few = QueryOptions::new().with_limits(limits);
    assert!(matches!(
        data.query_with("SELECT * { ?s ?p ?o }", &few),
        Err(QueryError::Limit(_))
    ));
    assert!(matches!(
        data.query(&" ".repeat(70_000)),
        Err(QueryError::Limit(_))
    ));
}

#[test]
fn nesting_is_limited_before_the_parser_runs() {
    let data = dataset(DATA);
    let nested = |open: &str, middle: &str, close: &str, n: usize| {
        format!(
            "SELECT * {{ {}{middle}{} }}",
            open.repeat(n),
            close.repeat(n)
        )
    };
    // The deepest allowed is evaluated, here on the small stack of a test.
    let n = scan::MAX_NESTING - 1;
    for query in [
        nested("{", "?s ?p ?o", "}", n),
        nested("OPTIONAL {", "?s ?p ?o", "}", n),
        nested("FILTER EXISTS {", "?s ?p ?o", "}", n),
        format!(
            "SELECT * {{ FILTER({}true{}) }}",
            "(".repeat(n - 1),
            ")".repeat(n - 1)
        ),
        format!(
            "ASK {{ ?s {}rdf:type{} ?o }}",
            "(".repeat(n),
            ")*".repeat(n)
        ),
        format!("SELECT * {{ FILTER(true{}) }}", " && true".repeat(190)),
        format!("SELECT * {{ FILTER({}true) }}", "!".repeat(380)),
        format!("SELECT * {{ ?s rdf:type{} ?o }}", "/rdf:type".repeat(380)),
        format!("SELECT * {{ {{}}{} }}", " UNION {}".repeat(380)),
        format!("SELECT * {{ {} }}", "BIND(1 AS ?x)".repeat(0)),
    ] {
        let result = data.query(&query);
        assert!(
            !matches!(&result, Err(QueryError::Limit(e)) if e.contains("brackets")),
            "{}",
            &query[..60.min(query.len())]
        );
    }
    for query in [
        nested("{", "", "}", 50_000 / 2),
        format!("SELECT * {{ FILTER({}1", "(".repeat(50_000)),
        format!("SELECT * {{ FILTER({}1)}}", "!".repeat(50_000)),
        format!("SELECT * {{ FILTER(1{})}}", "-1".repeat(25_000)),
        format!("SELECT * {{ FILTER(?a{})}}", "-?a".repeat(15_000)),
        format!("SELECT * {{ ?s <a:b>{} ?o }}", "/<a:b>".repeat(9_000)),
        // Brackets in strings, comments and IRIs do not close anything.
        format!(
            "SELECT * {{ {}",
            "{ # }\n \"}\" '''}''' <a:b> ".repeat(2_000)
        ),
    ] {
        assert!(
            matches!(data.query(&query), Err(QueryError::Limit(_))),
            "{}",
            &query[..60]
        );
    }
    assert!(
        data.query(
            "SELECT * { FILTER('((((((((((((((((((((((((((((((((((((((((((' != \"\\\"((\") }"
        )
        .is_ok()
    );
}

#[test]
fn the_order_is_total() {
    let terms: Vec<oxixml_model::Term> = [
        "_:b",
        "<a:b>",
        "\"x\"",
        "\"x\"@en",
        "\"NaN\"^^<http://www.w3.org/2001/XMLSchema#double>",
        "\"1\"^^<http://www.w3.org/2001/XMLSchema#integer>",
        "\"1.0\"^^<http://www.w3.org/2001/XMLSchema#decimal>",
        "\"1\"^^<http://www.w3.org/2001/XMLSchema#double>",
        "\"0.1\"^^<http://www.w3.org/2001/XMLSchema#decimal>",
        "\"0.1\"^^<http://www.w3.org/2001/XMLSchema#float>",
        "\"9007199254740993\"^^<http://www.w3.org/2001/XMLSchema#integer>",
        "\"9007199254740992\"^^<http://www.w3.org/2001/XMLSchema#double>",
        "\"9007199254740992\"^^<http://www.w3.org/2001/XMLSchema#integer>",
        "\"true\"^^<http://www.w3.org/2001/XMLSchema#boolean>",
        "\"2020-01-01\"^^<http://www.w3.org/2001/XMLSchema#date>",
        "\"2020-01-01T00:00:00\"^^<http://www.w3.org/2001/XMLSchema#dateTime>",
        "\"z\"^^<a:b>",
    ]
    .iter()
    .map(|t| t.parse().expect("term"))
    .collect();
    let order =
        |a: &oxixml_model::Term, b: &oxixml_model::Term| value::total_order(Some(a), Some(b));
    for a in &terms {
        for b in &terms {
            assert_eq!(order(a, b), order(b, a).reverse(), "{a} {b}");
            for c in &terms {
                if order(a, b).is_le() && order(b, c).is_le() {
                    assert!(order(a, c).is_le(), "{a} {b} {c}");
                }
            }
        }
    }
}

proptest::proptest! {
    #[test]
    fn damaged_queries_never_panic(at in proptest::prelude::any::<proptest::sample::Index>(), c in proptest::prelude::any::<char>()) {
        let data = Dataset::from_quads(&[Quad::new(Triple {
            subject: "a:b".into(), predicate: "a:c".into(), object: RdfValue::integer(1),
        })], &Namespaces::default()).expect("data");
        let query = "SELECT ?s (COUNT(*) AS ?n) { ?s a:c+ ?o . OPTIONAL { ?s ?p 'x\\n' } FILTER(?o - 1 < 2 && REGEX(STR(?s), '^a')) } GROUP BY ?s ORDER BY DESC(?n) LIMIT 5";
        let mut chars: Vec<char> = query.chars().collect();
        let at = at.index(chars.len());
        chars[at] = c;
        let _ = data.query_with(&chars.iter().collect::<String>(), &QueryOptions::new().with_prefix("a", "a:"));
        let _ = data.query(&chars[at..].iter().collect::<String>());
    }
}

/// Limits under which only text can be too much.
fn little_text(bytes: usize) -> QueryOptions {
    let mut limits = QueryLimits::default();
    limits.max_text_bytes = bytes;
    QueryOptions::new().with_limits(limits)
}

#[test]
fn text_made_by_a_query_is_limited() {
    let mut text = String::new();
    for i in 0..100 {
        text.push_str(&format!(
            "<https://example.org/{i}> <https://example.org/p> \"{}{i}\" .\n",
            "x".repeat(100)
        ));
    }
    let data = dataset(&text);
    // The values themselves are 10 KB.
    let options = little_text(6000);
    for (query, fits) in [
        ("SELECT (COUNT(?o) AS ?n) { ?s ?p ?o }", true),
        ("SELECT (COUNT(DISTINCT ?o) AS ?n) { ?s ?p ?o }", true),
        ("SELECT (MAX(?o) AS ?n) { ?s ?p ?o }", true),
        ("SELECT ?s { ?s ?p ?o } ORDER BY ?o", true),
        ("SELECT ?s { ?s ?p ?o FILTER(STRLEN(UCASE(?o)) > 5) }", true),
        ("SELECT (GROUP_CONCAT(?o) AS ?n) { ?s ?p ?o }", false),
        ("SELECT ?s { ?s ?p ?o } ORDER BY UCASE(?o)", false),
        (
            "SELECT (COUNT(DISTINCT UCASE(?o)) AS ?n) { ?s ?p ?o }",
            false,
        ),
        ("SELECT ?u { ?s ?p ?o BIND(UCASE(?o) AS ?u) }", false),
        (
            "SELECT ?s { ?s ?p ?o FILTER(EXISTS { BIND(UCASE(?o) AS ?u) }) }",
            false,
        ),
        (
            "CONSTRUCT { ?s ?p ?u } { ?s ?p ?o BIND(UCASE(?o) AS ?u) }",
            false,
        ),
    ] {
        match data.query_with(query, &options) {
            Ok(_) => assert!(fits, "{query}"),
            Err(QueryError::Limit(e)) => assert!(!fits && e.contains("text"), "{query}: {e}"),
            Err(e) => panic!("{query}: {e}"),
        }
        assert!(data.query(query).is_ok(), "{query}");
    }
    // A separator is text as well.
    let query = format!(
        "SELECT (GROUP_CONCAT(\"\"; separator=\"{}\") AS ?n) {{ ?s ?p ?o }}",
        "-".repeat(100)
    );
    assert!(matches!(
        data.query_with(&query, &options),
        Err(QueryError::Limit(_))
    ));
}

#[test]
fn every_function_that_lengthens_is_limited() {
    let data = dataset("");
    let x = "x".repeat(400);
    for (expression, bytes) in [
        (format!("CONCAT('{x}', '{x}')"), 1600),
        (format!("ENCODE_FOR_URI('{}')", "\u{e9}".repeat(200)), 1500),
        (format!("UCASE('{}')", "\u{390}".repeat(200)), 1500),
        (format!("REPLACE('{x}', '(x)', '$1$1$1')"), 1500),
        (format!("REPLACE('{x}', 'x', '$$$', 'q')"), 1500),
    ] {
        let query = format!("SELECT (STRLEN({expression}) AS ?n) {{}}");
        assert!(data.query(&query).is_ok());
        let refused = data.query_with(&query, &little_text(bytes));
        assert!(matches!(refused, Err(QueryError::Limit(_))), "{expression}");
        let enough = little_text(5000);
        assert!(data.query_with(&query, &enough).is_ok(), "{expression}");
    }
}

#[test]
fn replace_reads_groups_and_escapes() {
    let data = dataset("");
    for (arguments, expected) in [
        ("'abcabc', '(b)(x)?', '[$1$2$0]'", "a[bb]ca[bb]c"),
        (r"'abc', 'b', '\\$1\\\\'", r"a$1\c"),
        ("'a.b', '.', '$1', 'q'", "a$1b"),
        (
            "'\u{65e5}\u{672c}\u{6cd5}', '\u{672c}', 'x'",
            "\u{65e5}x\u{6cd5}",
        ),
        ("'none', 'z', 'x'", "none"),
    ] {
        let query = format!("SELECT (REPLACE({arguments}) AS ?r) {{}}");
        let Ok(QueryResults::Solutions(answer)) = data.query(&query) else {
            panic!("{arguments}");
        };
        let expected = Some(RdfValue::string(expected));
        assert_eq!(answer.rows, [[expected]], "{arguments}");
    }
}

#[test]
fn copying_text_is_work() {
    let data = dataset("");
    let query = format!("SELECT (STRLEN('{}') AS ?n) {{}}", "x".repeat(50_000));
    let mut limits = QueryLimits::default();
    limits.max_steps = 40;
    let refused = data.query_with(&query, &QueryOptions::new().with_limits(limits));
    assert!(matches!(refused, Err(QueryError::Limit(_))));
}

#[test]
fn the_answer_is_limited() {
    let value = "x".repeat(1000);
    let data = dataset(&format!(
        "<urn:a> <urn:p> \"{value}\" . <urn:b> <urn:p> 1, 2, 3, 4, 5, 6, 7, 8, 9 ."
    ));
    let mut limits = QueryLimits::default();
    limits.max_result_bytes = 5000;
    let options = QueryOptions::new().with_limits(limits);
    // One text of the data, nine times in the answer.
    for query in [
        "SELECT ?t { <urn:a> ?p ?t . <urn:b> ?p ?n }",
        "CONSTRUCT { [] ?p ?t } { <urn:a> ?p ?t . <urn:b> ?p ?n }",
    ] {
        assert_eq!(data.query(query).unwrap().count(), Some(9));
        let refused = data.query_with(query, &options);
        assert!(matches!(refused, Err(QueryError::Limit(e)) if e.contains("answer")));
    }
    assert!(data.query_with("DESCRIBE <urn:a>", &options).is_ok());
}

#[test]
fn aggregates_of_nothing_and_of_errors() {
    let data = dataset("<urn:a> <urn:p> 1, 2, 'x' . <urn:b> <urn:p> 3, 4 .");
    let on = |aggregate: &str, subject: &str| {
        let query = format!("SELECT ({aggregate} AS ?r) {{ <{subject}> <urn:p> ?v }}");
        match data.query(&query) {
            Ok(QueryResults::Solutions(s)) => s.rows[0][0].as_ref().map(|value| match value {
                RdfValue::Literal(text, _) | RdfValue::TypedLiteral(text, _) => text.clone(),
                other => panic!("{other:?}"),
            }),
            other => panic!("{query}: {other:?}"),
        }
    };
    for (aggregate, nothing, mixed, numbers) in [
        ("COUNT(?v)", Some("0"), Some("3"), Some("2")),
        ("COUNT(?v + 1)", Some("0"), Some("2"), Some("2")),
        ("SUM(?v)", Some("0"), None, Some("7")),
        ("AVG(?v)", Some("0"), None, Some("3.5")),
        ("MIN(?v)", None, Some("1"), Some("3")),
        ("SAMPLE(?v / ?v)", None, Some("1"), Some("1")),
        ("GROUP_CONCAT(?v / 0)", Some(""), None, None),
        ("GROUP_CONCAT(DISTINCT ?v * 0)", Some(""), None, Some("0")),
    ] {
        let found = ["urn:none", "urn:a", "urn:b"].map(|subject| on(aggregate, subject));
        let expected = [nothing, mixed, numbers].map(|v| v.map(str::to_string));
        assert_eq!(found, expected, "{aggregate}");
    }
}
