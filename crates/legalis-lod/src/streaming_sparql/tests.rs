use super::*;
use chrono::{DateTime, TimeZone, Utc};
use proptest::prelude::*;

/// `seconds` after 2026-01-01T00:00:00Z.
fn at(seconds: i64) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap() + chrono::Duration::seconds(seconds)
}

fn link(s: &str, p: &str, o: &str) -> Triple {
    Triple {
        subject: s.to_string(),
        predicate: p.to_string(),
        object: RdfValue::Uri(o.to_string()),
    }
}

fn element(seconds: i64, triple: Triple) -> StreamElement {
    StreamElement::with_timestamp(triple, at(seconds))
}

fn sample_triple() -> Triple {
    Triple {
        subject: "ex:s1".to_string(),
        predicate: "ex:p1".to_string(),
        object: RdfValue::string("o1"),
    }
}

#[test]
fn test_time_window() {
    let sliding = TimeWindow::sliding(60);
    assert_eq!(sliding.size(), 60);

    let tumbling = TimeWindow::tumbling(30);
    assert_eq!(tumbling.size(), 30);

    let session = TimeWindow::session(10);
    assert_eq!(session.size(), 10);
}

#[test]
fn test_stream_element() {
    let triple = sample_triple();
    let element = StreamElement::new(triple.clone());

    assert_eq!(element.triple.subject, "ex:s1");
    assert!(element.window_id.is_none());
}

#[test]
fn test_stream_element_with_window() {
    let triple = sample_triple();
    let element = StreamElement::new(triple).with_window_id("window-1");

    assert_eq!(element.window_id, Some("window-1".to_string()));
}

#[test]
fn test_streaming_processor() {
    let window = TimeWindow::sliding(60);
    let mut processor = StreamingSparqlProcessor::new(window);

    let triple = sample_triple();
    let element = element(0, triple);

    let _results = processor.process(element).unwrap();
    assert_eq!(processor.buffer_size(), 1);
}

#[test]
fn test_processor_max_buffer() {
    let window = TimeWindow::sliding(60);
    let mut processor = StreamingSparqlProcessor::new(window).with_max_buffer_size(5);

    for i in 0..10 {
        let mut triple = sample_triple();
        triple.subject = format!("ex:s{}", i);
        let element = element(0, triple);
        processor.process(element).unwrap();
    }

    assert_eq!(processor.buffer_size(), 5);
}

#[test]
fn test_stream_aggregator_sum() {
    let mut agg = StreamAggregator::new(AggregateFunction::Sum);
    agg.process(10.0);
    agg.process(20.0);
    agg.process(30.0);

    assert_eq!(agg.get_value(), 60.0);
}

#[test]
fn test_stream_aggregator_count() {
    let mut agg = StreamAggregator::new(AggregateFunction::Count);
    agg.process(1.0);
    agg.process(2.0);
    agg.process(3.0);

    assert_eq!(agg.get_value(), 3.0);
}

#[test]
fn test_stream_aggregator_average() {
    let mut agg = StreamAggregator::new(AggregateFunction::Average);
    agg.process(10.0);
    agg.process(20.0);
    agg.process(30.0);

    assert_eq!(agg.get_value(), 20.0);
}

#[test]
fn test_stream_aggregator_min() {
    let mut agg = StreamAggregator::new(AggregateFunction::Min);
    agg.process(30.0);
    agg.process(10.0);
    agg.process(20.0);

    assert_eq!(agg.get_value(), 10.0);
}

#[test]
fn test_stream_aggregator_max() {
    let mut agg = StreamAggregator::new(AggregateFunction::Max);
    agg.process(10.0);
    agg.process(30.0);
    agg.process(20.0);

    assert_eq!(agg.get_value(), 30.0);
}

#[test]
fn test_aggregator_reset() {
    let mut agg = StreamAggregator::new(AggregateFunction::Sum);
    agg.process(10.0);
    agg.process(20.0);
    assert_eq!(agg.get_value(), 30.0);

    agg.reset();
    assert_eq!(agg.get_value(), 0.0);
}

#[test]
fn nothing_has_no_average() {
    let empty = |function| StreamAggregator::new(function).value();
    assert_eq!(empty(AggregateFunction::Average), None);
    assert_eq!(empty(AggregateFunction::Min), None);
    assert_eq!(empty(AggregateFunction::Count), Some(0.0));
    assert_eq!(empty(AggregateFunction::Sum), Some(0.0));
    let mut max = StreamAggregator::new(AggregateFunction::Max);
    max.process(-2.0);
    assert_eq!(max.value(), Some(-2.0));
}

#[test]
fn test_stream_join() {
    let mut join = StreamJoin::try_new("subject", TimeWindow::sliding(60)).unwrap();
    assert_eq!(join.process_left(element(0, sample_triple())).len(), 0);
    assert_eq!(join.process_right(element(1, sample_triple())).len(), 1);
}

#[test]
fn test_join_eviction() {
    let mut join = StreamJoin::try_new("subject", TimeWindow::sliding(1)).unwrap();
    join.process_left(element(0, sample_triple()));
    join.process_left(element(5, sample_triple()));
    assert_eq!(join.sizes(), (1, 0));
}

#[test]
fn both_sides_of_a_join_leave_the_window() {
    let mut join = StreamJoin::try_new("subject", TimeWindow::sliding(10)).unwrap();
    join.process_right(element(0, sample_triple()));
    assert!(join.process_left(element(11, sample_triple())).is_empty());
    assert_eq!(join.sizes(), (1, 0));
    assert_eq!(join.process_right(element(21, sample_triple())).len(), 1);
    assert!(join.process_left(element(10, sample_triple())).is_empty());
    assert_eq!(join.late_elements(), 1);

    let mut join = StreamJoin::try_new("subject", TimeWindow::tumbling(10)).unwrap();
    join.process_left(element(9, sample_triple()));
    assert!(join.process_right(element(10, sample_triple())).is_empty());
    assert_eq!(join.process_left(element(19, sample_triple())).len(), 1);
}

#[test]
fn a_join_follows_a_link() {
    let mut join = StreamJoin::try_new("?object = subject", TimeWindow::sliding(10)).unwrap();
    join.process_left(element(0, link("urn:a", "eli:amends", "legalis:b")));
    // The same resource by its full IRI.
    let full = crate::iri::legalis_term("b");
    let full = full.trim_matches(['<', '>']);
    let pairs = join.process_right(element(1, link(full, "eli:amends", "urn:c")));
    assert_eq!(pairs.len(), 1);
    assert_eq!(pairs[0].0.triple.object, RdfValue::Uri("urn:c".to_string()));
    assert_eq!(pairs[0].1.triple.subject, "urn:a");
    // A literal is not the resource whose IRI it spells.
    let mut join = StreamJoin::try_new("object", TimeWindow::sliding(10)).unwrap();
    join.process_left(element(0, link("urn:a", "urn:p", "urn:x")));
    let mut text = link("urn:b", "urn:p", "");
    text.object = RdfValue::string("urn:x");
    assert!(join.process_right(element(1, text)).is_empty());
}

#[test]
#[allow(deprecated)]
fn a_wrong_key_joins_nothing() {
    for (key, window) in [
        ("sybject", TimeWindow::sliding(10)),
        ("", TimeWindow::sliding(10)),
        ("subject=", TimeWindow::sliding(10)),
        ("subject", TimeWindow::tumbling(0)),
    ] {
        assert!(StreamJoin::try_new(key, window).is_err(), "{key:?}");
        let mut join = StreamJoin::new(key, window);
        join.process_left(element(0, sample_triple()));
        assert!(join.process_right(element(0, sample_triple())).is_empty());
    }
}

fn texts(results: &[StreamResult], name: &str) -> Vec<String> {
    let mut texts: Vec<_> = results
        .iter()
        .map(|r| r.bindings.get(name).cloned().unwrap_or_default())
        .collect();
    texts.sort();
    texts
}

#[test]
fn a_statement_leaves_a_sliding_window() {
    let mut stream = StreamingSparqlProcessor::new(TimeWindow::sliding(10));
    let mut names = |seconds, name: &str| {
        let results = stream.process(element(seconds, link(name, "urn:p", "urn:o")));
        texts(&results.unwrap(), "subject")
    };
    assert_eq!(names(0, "urn:a"), ["urn:a"]);
    assert_eq!(names(10, "urn:b"), ["urn:a", "urn:b"]);
    assert_eq!(names(11, "urn:c"), ["urn:b", "urn:c"]);
    // Out of order, inside of the window and outside of it.
    assert_eq!(names(1, "urn:d"), ["urn:b", "urn:c", "urn:d"]);
    assert!(names(0, "urn:e").is_empty());
    assert_eq!(names(12, "urn:b"), ["urn:b", "urn:c"]);
    // The first of the two statements about b has gone, the second not.
    assert_eq!(names(21, "urn:c"), ["urn:b", "urn:c"]);
    assert_eq!(stream.late_elements(), 1);
    let left = stream.advance_to(at(23)).unwrap();
    assert_eq!(left[0].results.count(), Some(1));
    assert_eq!(left[0].time, at(23));
    assert!(stream.advance_to(at(24)).unwrap().is_empty(), "no change");
}

#[test]
fn windows_are_reported_when_they_are_over() {
    let stream = StreamingSparqlProcessor::new(TimeWindow::tumbling(60));
    let mut stream = stream.report_on_close().unwrap();
    stream
        .add_query("SELECT (COUNT(*) AS ?n) (NOW() AS ?now) { ?s eli:amends ?o }")
        .unwrap();
    let act = |n: i64| link(&format!("urn:{n}"), "eli:amends", "urn:0");
    assert!(stream.push(element(0, act(1))).unwrap().is_empty());
    assert!(stream.push(element(59, act(2))).unwrap().is_empty());
    let first = stream.push(element(60, act(3))).unwrap();
    assert_eq!(first.len(), 1);
    assert_eq!(
        first[0].window.id,
        "2026-01-01T00:00:00Z/2026-01-01T00:01:00Z"
    );
    assert!(first[0].complete);
    let QueryResults::Solutions(solutions) = &first[0].results else {
        panic!("no solutions");
    };
    let row: Vec<_> = solutions.rows[0].iter().flatten().map(text).collect();
    assert_eq!(row, ["2", "2026-01-01T00:01:00Z"]);
    assert!(stream.push(element(30, act(4))).unwrap().is_empty());
    assert_eq!(stream.late_elements(), 1);

    let second = stream.advance_to(at(120)).unwrap();
    assert_eq!(second[0].window.start, at(60));
    assert!(stream.current_window().is_none());
    assert!(stream.finish().unwrap().is_empty());
    stream.push(element(130, act(5))).unwrap();
    let last = stream.finish().unwrap();
    assert_eq!(last[0].window.start, at(120));
    assert_eq!(stream.buffer_size(), 0);

    let sliding = StreamingSparqlProcessor::new(TimeWindow::sliding(60));
    assert!(sliding.report_on_close().is_err());
}

#[test]
fn every_form_of_a_query_is_answered() {
    let mut stream = StreamingSparqlProcessor::new(TimeWindow::sliding(60));
    for (number, query) in [
        "ASK { ?s eli:amends urn:x }",
        "ASK { ?s eli:amends <urn:b> }",
        "PREFIX e: <urn:> CONSTRUCT { ?o e:amendedBy ?s } { ?s eli:amends ?o }",
        "eli:amends",
        "<http://data.europa.eu/eli/ontology#amends>",
        "?s ?p ?o # all",
    ]
    .into_iter()
    .enumerate()
    {
        let added = stream.add_query(query.replace("urn:x", "<urn:x>")).unwrap();
        assert_eq!(added, number);
    }
    let answers = stream
        .push(element(0, link("urn:a", "eli:amends", "urn:b")))
        .unwrap();
    let counts: Vec<_> = answers.iter().map(|a| a.results.count()).collect();
    assert_eq!(counts, [None, None, Some(1), Some(1), Some(1), Some(1)]);
    assert_eq!(answers[0].results, QueryResults::Boolean(false));
    assert_eq!(answers[1].results, QueryResults::Boolean(true));
    let results = stream
        .process(element(0, link("urn:a", "eli:amends", "urn:b")))
        .unwrap();
    assert_eq!(results.len(), 5, "no result for the first query");
    assert_eq!(results[1].bindings["predicate"], "urn:amendedBy");
}

#[test]
fn what_cannot_be_read_is_an_error() {
    let mut stream = StreamingSparqlProcessor::new(TimeWindow::sliding(60));
    for wrong in ["", "SELECT", "?s eli:amends", "not-an-iri", "?s nope:x ?o"] {
        assert!(stream.add_query(wrong).is_err(), "{wrong:?}");
    }
    assert!(stream.push(element(0, sample_triple())).is_ok());
    let invalid = link("not an iri", "urn:p", "urn:o");
    assert!(stream.push(element(1, invalid)).is_err());
    assert_eq!(stream.buffer_size(), 1, "it is not kept");
    assert!(stream.push(element(2, sample_triple())).is_ok());
    stream.add_pattern("?s eli:amends");
    let error = stream.process(element(3, sample_triple())).unwrap_err();
    assert!(error.to_string().contains("?s eli:amends"));
    assert_eq!(stream.buffer_size(), 2);

    let mut endless = StreamingSparqlProcessor::new(TimeWindow::tumbling(0));
    assert!(endless.push(element(0, sample_triple())).is_err());
}

#[test]
fn prefixes_are_those_of_the_elements() {
    let mut namespaces = Namespaces::default();
    namespaces.add("ex", "https://example.org/");
    let mut stream = StreamingSparqlProcessor::new(TimeWindow::sliding(60))
        .with_namespaces(namespaces)
        .unwrap();
    stream.add_query("?s ex:p ?o").unwrap();
    let results = stream
        .process(element(0, link("ex:a", "https://example.org/p", "ex:b")))
        .unwrap();
    assert_eq!(texts(&results, "s"), ["https://example.org/a"]);
    assert!(stream.with_namespaces(Namespaces::default()).is_err());
}

#[test]
fn a_full_buffer_is_told() {
    let mut stream = StreamingSparqlProcessor::new(TimeWindow::sliding(10)).with_max_buffer_size(2);
    let mut complete = |seconds: i64| {
        let name = format!("urn:{seconds}");
        let answers = stream.push(element(seconds, link(&name, "urn:p", "urn:o")));
        answers.unwrap()[0].complete
    };
    assert!(complete(0));
    assert!(complete(1));
    assert!(!complete(2), "the first element is missing");
    assert!(!complete(10));
    assert!(!complete(11), "that of second 1 is missing");
    assert!(complete(21), "all that is missing is too old");
    assert_eq!(stream.dropped_elements(), 3);
}

#[test]
fn a_limit_is_an_error() {
    let mut limits = QueryLimits::default();
    limits.max_solutions = 3;
    let mut stream =
        StreamingSparqlProcessor::new(TimeWindow::sliding(60)).with_query_limits(limits);
    stream.add_query("?a ?p ?b . ?c ?q ?d").unwrap();
    assert!(
        stream
            .push(element(0, link("urn:a", "urn:p", "urn:o")))
            .is_ok()
    );
    assert!(
        stream
            .push(element(1, link("urn:b", "urn:p", "urn:o")))
            .is_err()
    );
    assert_eq!(stream.buffer_size(), 2);
}

#[test]
fn terms_that_have_gone_are_forgotten() {
    let mut stream = StreamingSparqlProcessor::new(TimeWindow::sliding(5));
    stream.add_query("ASK { ?s ?p <urn:none> }").unwrap();
    for i in 0..5000 {
        let triple = link(&format!("urn:s{i}"), "urn:p", &format!("urn:o{i}"));
        stream.push(element(i, triple)).unwrap();
    }
    assert_eq!(stream.buffer_size(), 6);
    assert!(stream.content.dataset.terms_known() < 1200);
}

proptest! {
    /// The answers are those of a dataset made anew from the elements that
    /// the definition of the window selects.
    #[test]
    fn a_window_contains_what_its_definition_says(
        steps in prop::collection::vec((0i64..6, 0usize..4), 1..40),
        kind in 0usize..3,
        size in 1u64..12,
    ) {
        let window = [
            TimeWindow::sliding(size),
            TimeWindow::tumbling(size),
            TimeWindow::session(size),
        ][kind];
        let mut stream = StreamingSparqlProcessor::new(window);
        let size = i64::try_from(size).unwrap();
        let mut seen: Vec<(i64, String)> = Vec::new();
        let mut now = 0;
        for (step, name) in steps {
            now += step;
            seen.push((now, format!("urn:{name}")));
            let name = &seen[seen.len() - 1].1;
            let results = stream.process(element(now, link(name, "urn:p", "urn:o"))).unwrap();
            let session = seen.windows(2).rposition(|w| w[1].0 - w[0].0 > size);
            let expected: std::collections::BTreeSet<String> = seen
                .iter()
                .enumerate()
                .filter(|(i, (t, _))| match kind {
                    0 => now - t <= size,
                    // 2026-01-01 is 1767225600 seconds after the epoch.
                    1 => (t + 1_767_225_600) / size == (now + 1_767_225_600) / size,
                    _ => session.is_none_or(|gap| *i > gap),
                })
                .map(|(_, (_, name))| name.clone())
                .collect();
            prop_assert_eq!(texts(&results, "subject"), Vec::from_iter(expected));
        }
    }
}
