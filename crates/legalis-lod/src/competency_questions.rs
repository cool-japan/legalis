//! Competency question testing for ontology validation.
//!
//! Competency questions are natural language questions that an ontology should be able
//! to answer. This module provides tools for:
//! - Defining competency questions
//! - Attaching the SPARQL query that answers each of them
//! - Running the queries against a graph ([`crate::query`]) and checking the answers
//! - Generating test reports

use crate::query::{Dataset, QueryResults};
use crate::rdf_io::PrefixMap;
use crate::{LodResult, Namespaces, RdfValue, Triple};
use serde::{Deserialize, Serialize};

/// Priority level for a competency question.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum QuestionPriority {
    /// Must be answered correctly (critical)
    Critical,
    /// Should be answered correctly (important)
    High,
    /// Nice to answer correctly
    Medium,
    /// Optional
    Low,
}

/// A competency question with associated SPARQL query.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompetencyQuestion {
    /// Unique identifier for the question
    pub id: String,
    /// Natural language question
    pub question: String,
    /// SPARQL query that answers the question
    pub sparql_query: String,
    /// Expected result type (ASK, SELECT, CONSTRUCT)
    pub result_type: QueryResultType,
    /// Priority of this question
    pub priority: QuestionPriority,
    /// Category/domain of the question
    pub category: Option<String>,
    /// Expected minimum number of results (for SELECT and CONSTRUCT queries);
    /// one when not set
    pub min_results: Option<usize>,
    /// Results that must be among the answers: IRIs, prefixed names or the
    /// texts of literals; `true` (the default) or `false` for ASK queries
    pub example_results: Vec<String>,
}

/// Type of SPARQL query result.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum QueryResultType {
    /// Boolean result (ASK query)
    Ask,
    /// Variable bindings (SELECT query)
    Select,
    /// RDF graph (CONSTRUCT query)
    Construct,
}

impl CompetencyQuestion {
    /// Creates a new competency question.
    pub fn new(
        id: impl Into<String>,
        question: impl Into<String>,
        sparql_query: impl Into<String>,
        result_type: QueryResultType,
    ) -> Self {
        Self {
            id: id.into(),
            question: question.into(),
            sparql_query: sparql_query.into(),
            result_type,
            priority: QuestionPriority::Medium,
            category: None,
            min_results: None,
            example_results: Vec::new(),
        }
    }

    /// Sets the priority.
    pub fn with_priority(mut self, priority: QuestionPriority) -> Self {
        self.priority = priority;
        self
    }

    /// Sets the category.
    pub fn with_category(mut self, category: impl Into<String>) -> Self {
        self.category = Some(category.into());
        self
    }

    /// Sets the minimum expected results.
    pub fn with_min_results(mut self, min_results: usize) -> Self {
        self.min_results = Some(min_results);
        self
    }

    /// Adds an example expected result.
    pub fn with_example_result(mut self, result: impl Into<String>) -> Self {
        self.example_results.push(result.into());
        self
    }
}

/// Result of executing a competency question test.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuestionTestResult {
    /// Question ID
    pub question_id: String,
    /// Whether the test passed
    pub passed: bool,
    /// Actual result count (for SELECT and CONSTRUCT queries)
    pub result_count: Option<usize>,
    /// Actual result (for ASK queries)
    pub boolean_result: Option<bool>,
    /// Validation messages
    pub messages: Vec<String>,
    /// Execution time in milliseconds
    pub execution_time_ms: u64,
}

impl QuestionTestResult {
    /// Creates a new test result.
    pub fn new(question_id: impl Into<String>, passed: bool) -> Self {
        Self {
            question_id: question_id.into(),
            passed,
            result_count: None,
            boolean_result: None,
            messages: Vec::new(),
            execution_time_ms: 0,
        }
    }

    /// Adds a message.
    pub fn with_message(mut self, message: impl Into<String>) -> Self {
        self.messages.push(message.into());
        self
    }
}

/// Test suite for competency questions.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompetencyQuestionSuite {
    /// Name of the test suite
    pub name: String,
    /// Description
    pub description: Option<String>,
    /// All questions in the suite
    pub questions: Vec<CompetencyQuestion>,
}

impl CompetencyQuestionSuite {
    /// Creates a new test suite.
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            description: None,
            questions: Vec::new(),
        }
    }

    /// Sets the description.
    pub fn with_description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    /// Adds a question.
    pub fn add_question(&mut self, question: CompetencyQuestion) {
        self.questions.push(question);
    }

    /// Gets questions by category.
    pub fn get_questions_by_category(&self, category: &str) -> Vec<&CompetencyQuestion> {
        self.questions
            .iter()
            .filter(|q| q.category.as_deref() == Some(category))
            .collect()
    }

    /// Gets questions by priority.
    pub fn get_questions_by_priority(
        &self,
        priority: QuestionPriority,
    ) -> Vec<&CompetencyQuestion> {
        self.questions
            .iter()
            .filter(|q| q.priority == priority)
            .collect()
    }
}

/// Executor for competency question tests.
pub struct CompetencyQuestionTester {
    /// RDF triples to test against
    triples: Vec<Triple>,
}

impl CompetencyQuestionTester {
    /// Creates a new tester with the given RDF data.
    pub fn new(triples: Vec<Triple>) -> Self {
        Self { triples }
    }

    /// Runs the query of a question and returns its answers.
    ///
    /// # Errors
    ///
    /// When the data are no RDF or the query cannot be run.
    pub fn answer(&self, question: &CompetencyQuestion) -> LodResult<QueryResults> {
        Ok(self.dataset()?.query(&question.sparql_query)?)
    }

    fn dataset(&self) -> LodResult<Dataset> {
        Dataset::from_triples(&self.triples, &Namespaces::default())
    }

    /// Tests a single competency question: its query is run against the data.
    /// It passes when the query is of the kind the question names, has at
    /// least [`CompetencyQuestion::min_results`] answers (one when that is not
    /// set; `true` for ASK), and all of
    /// [`CompetencyQuestion::example_results`] are among them.
    pub fn test_question(&self, question: &CompetencyQuestion) -> QuestionTestResult {
        self.test_on(&self.dataset(), question)
    }

    fn test_on(
        &self,
        dataset: &LodResult<Dataset>,
        question: &CompetencyQuestion,
    ) -> QuestionTestResult {
        let start_time = std::time::Instant::now();
        let answer = match dataset {
            Ok(dataset) => dataset
                .query(&question.sparql_query)
                .map_err(|e| e.to_string()),
            Err(error) => Err(error.to_string()),
        };
        let mut result = QuestionTestResult::new(&question.id, false);
        result.execution_time_ms = u64::try_from(start_time.elapsed().as_millis()).unwrap_or(0);
        let problems = match &answer {
            Ok(answer) => {
                result.result_count = answer.count();
                if let QueryResults::Boolean(value) = answer {
                    result.boolean_result = Some(*value);
                }
                problems(question, answer)
            }
            Err(error) => vec![format!("The query cannot be run: {error}")],
        };
        result.passed = problems.is_empty();
        result.messages = problems;
        if result.passed {
            result = result.with_message("The answers are as expected");
        }
        result
    }

    /// Tests all questions in a suite.
    pub fn test_suite(&self, suite: &CompetencyQuestionSuite) -> SuiteTestReport {
        let dataset = self.dataset();
        let results = suite
            .questions
            .iter()
            .map(|question| self.test_on(&dataset, question))
            .collect();
        SuiteTestReport::new(suite.name.clone(), results)
    }
}

/// What is wrong with the answers to a question.
fn problems(question: &CompetencyQuestion, answer: &QueryResults) -> Vec<String> {
    let kind = match answer {
        QueryResults::Solutions(_) => QueryResultType::Select,
        QueryResults::Boolean(_) => QueryResultType::Ask,
        QueryResults::Graph(_) => QueryResultType::Construct,
    };
    if kind != question.result_type {
        return vec![format!(
            "The query is of kind {kind:?}, not {:?}",
            question.result_type
        )];
    }
    let mut problems = Vec::new();
    if let QueryResults::Boolean(value) = answer {
        let expected = question
            .example_results
            .first()
            .map_or("true", String::as_str);
        if value.to_string() != expected.trim().to_lowercase() {
            problems.push(format!("Expected {expected}, got {value}"));
        }
        return problems;
    }
    let count = answer.count().unwrap_or(0);
    let expected = question.min_results.unwrap_or(1);
    if count < expected {
        problems.push(format!("Expected at least {expected} results, got {count}"));
    }
    let prefixes = PrefixMap::new(&Namespaces::default()).ok();
    let terms = terms(answer);
    for example in &question.example_results {
        let iri = prefixes
            .as_ref()
            .and_then(|prefixes| prefixes.expand(example).ok());
        let found = terms.iter().any(|term| match term {
            RdfValue::Uri(uri) => {
                uri == example || iri.as_ref().is_some_and(|iri| iri.as_str() == uri)
            }
            RdfValue::BlankNode(_) => false,
            RdfValue::Literal(text, _) | RdfValue::TypedLiteral(text, _) => text == example,
        });
        if !found {
            problems.push(format!("{example:?} is not among the answers"));
        }
    }
    problems
}

fn terms(answer: &QueryResults) -> Vec<RdfValue> {
    match answer {
        QueryResults::Solutions(solutions) => {
            solutions.rows.iter().flatten().flatten().cloned().collect()
        }
        QueryResults::Boolean(_) => Vec::new(),
        QueryResults::Graph(triples) => triples
            .iter()
            .flat_map(|t| {
                [
                    RdfValue::Uri(t.subject.clone()),
                    RdfValue::Uri(t.predicate.clone()),
                    t.object.clone(),
                ]
            })
            .collect(),
    }
}

/// Report of test suite execution.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SuiteTestReport {
    /// Suite name
    pub suite_name: String,
    /// All test results
    pub results: Vec<QuestionTestResult>,
    /// Total number of tests
    pub total_tests: usize,
    /// Number of passed tests
    pub passed_tests: usize,
    /// Number of failed tests
    pub failed_tests: usize,
    /// Overall pass rate
    pub pass_rate: f64,
}

impl SuiteTestReport {
    /// Creates a new test report.
    pub fn new(suite_name: impl Into<String>, results: Vec<QuestionTestResult>) -> Self {
        let total_tests = results.len();
        let passed_tests = results.iter().filter(|r| r.passed).count();
        let failed_tests = total_tests - passed_tests;
        let pass_rate = if total_tests > 0 {
            passed_tests as f64 / total_tests as f64
        } else {
            0.0
        };

        Self {
            suite_name: suite_name.into(),
            results,
            total_tests,
            passed_tests,
            failed_tests,
            pass_rate,
        }
    }

    /// Returns results for failed tests only.
    pub fn get_failed_results(&self) -> Vec<&QuestionTestResult> {
        self.results.iter().filter(|r| !r.passed).collect()
    }

    /// Returns results by priority.
    pub fn get_results_by_priority(
        &self,
        suite: &CompetencyQuestionSuite,
        priority: QuestionPriority,
    ) -> Vec<&QuestionTestResult> {
        let priority_question_ids: Vec<_> = suite
            .get_questions_by_priority(priority)
            .iter()
            .map(|q| &q.id)
            .collect();

        self.results
            .iter()
            .filter(|r| priority_question_ids.contains(&&r.question_id))
            .collect()
    }

    /// Generates a summary report as text.
    pub fn summary(&self) -> String {
        format!(
            "Competency Question Test Report: {}\n\
             Total Tests: {}\n\
             Passed: {}\n\
             Failed: {}\n\
             Pass Rate: {:.2}%",
            self.suite_name,
            self.total_tests,
            self.passed_tests,
            self.failed_tests,
            self.pass_rate * 100.0
        )
    }
}

/// Builder for creating standard competency question suites.
pub struct CompetencyQuestionBuilder {
    suite: CompetencyQuestionSuite,
}

impl CompetencyQuestionBuilder {
    /// Creates a new builder.
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            suite: CompetencyQuestionSuite::new(name),
        }
    }

    /// Sets the description.
    pub fn with_description(mut self, description: impl Into<String>) -> Self {
        self.suite = self.suite.with_description(description);
        self
    }

    /// Adds a question about legal entities.
    pub fn add_legal_entity_question(mut self) -> Self {
        let q = CompetencyQuestion::new(
            "legal-entities",
            "What are all the legal entities defined in the ontology?",
            "SELECT ?entity WHERE { ?entity a legalis:LegalEntity }",
            QueryResultType::Select,
        )
        .with_priority(QuestionPriority::High)
        .with_category("entities");

        self.suite.add_question(q);
        self
    }

    /// Adds a question about statute effects.
    pub fn add_statute_effects_question(mut self) -> Self {
        let q = CompetencyQuestion::new(
            "statute-effects",
            "What effects can statutes have?",
            "SELECT DISTINCT ?effectType WHERE { \
                ?statute legalis:hasEffect ?effect . \
                ?effect legalis:effectType ?effectType \
             }",
            QueryResultType::Select,
        )
        .with_priority(QuestionPriority::Critical)
        .with_category("statutes");

        self.suite.add_question(q);
        self
    }

    /// Adds a question about jurisdiction.
    pub fn add_jurisdiction_question(mut self) -> Self {
        let q = CompetencyQuestion::new(
            "jurisdiction-statutes",
            "What statutes apply to a given jurisdiction?",
            "SELECT ?statute WHERE { \
                ?statute eli:jurisdiction \"California\" \
             }",
            QueryResultType::Select,
        )
        .with_priority(QuestionPriority::High)
        .with_category("jurisdiction");

        self.suite.add_question(q);
        self
    }

    /// Builds the suite.
    pub fn build(self) -> CompetencyQuestionSuite {
        self.suite
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::RdfValue;

    #[test]
    fn test_competency_question_creation() {
        let q = CompetencyQuestion::new(
            "test-q1",
            "What are all the classes?",
            "SELECT ?class WHERE { ?class a owl:Class }",
            QueryResultType::Select,
        )
        .with_priority(QuestionPriority::High)
        .with_category("ontology-structure");

        assert_eq!(q.id, "test-q1");
        assert_eq!(q.priority, QuestionPriority::High);
        assert_eq!(q.category, Some("ontology-structure".to_string()));
    }

    #[test]
    fn test_question_suite() {
        let mut suite = CompetencyQuestionSuite::new("Test Suite");
        suite.add_question(
            CompetencyQuestion::new(
                "q1",
                "Question 1?",
                "SELECT * WHERE { ?s ?p ?o }",
                QueryResultType::Select,
            )
            .with_category("cat1"),
        );

        suite.add_question(
            CompetencyQuestion::new(
                "q2",
                "Question 2?",
                "ASK WHERE { ?s a owl:Class }",
                QueryResultType::Ask,
            )
            .with_category("cat2"),
        );

        assert_eq!(suite.questions.len(), 2);
        assert_eq!(suite.get_questions_by_category("cat1").len(), 1);
    }

    #[test]
    fn test_question_tester() {
        let triples = vec![Triple {
            subject: "http://example.org/Entity1".to_string(),
            predicate: "rdf:type".to_string(),
            object: RdfValue::Uri("owl:Class".to_string()),
        }];

        let tester = CompetencyQuestionTester::new(triples);

        let q = CompetencyQuestion::new(
            "test-q",
            "Is there a class?",
            "ASK WHERE { ?x a owl:Class }",
            QueryResultType::Ask,
        );

        let result = tester.test_question(&q);
        assert!(result.passed);
    }

    #[test]
    fn test_suite_testing() {
        let mut suite = CompetencyQuestionSuite::new("Legal Ontology Tests");

        suite.add_question(
            CompetencyQuestion::new(
                "q1",
                "Find all statutes",
                "SELECT ?s WHERE { ?s a legalis:Statute }",
                QueryResultType::Select,
            )
            .with_priority(QuestionPriority::Critical),
        );

        suite.add_question(
            CompetencyQuestion::new(
                "q2",
                "Are there any effects?",
                "ASK WHERE { ?x legalis:hasEffect ?y }",
                QueryResultType::Ask,
            )
            .with_priority(QuestionPriority::High),
        );

        let triples = vec![];
        let tester = CompetencyQuestionTester::new(triples);
        let report = tester.test_suite(&suite);

        assert_eq!(report.total_tests, 2);
        assert_eq!(report.passed_tests, 0, "there are no data to answer with");
    }

    #[test]
    fn answers_are_checked() {
        let triple = |s: &str, p: &str, o: RdfValue| Triple {
            subject: s.to_string(),
            predicate: p.to_string(),
            object: o,
        };
        let statute = || RdfValue::Uri("legalis:Statute".to_string());
        let tester = CompetencyQuestionTester::new(vec![
            triple("https://example.org/a", "rdf:type", statute()),
            triple("https://example.org/b", "rdf:type", statute()),
            triple(
                "https://example.org/b",
                "dcterms:title",
                RdfValue::string("B"),
            ),
        ]);
        let select = "SELECT ?s ?t WHERE { ?s a legalis:Statute OPTIONAL { ?s dcterms:title ?t } }";
        let ask = |query: &str, kind| CompetencyQuestion::new("q", "?", query, kind);
        let test = |question: &CompetencyQuestion| tester.test_question(question);

        let question = ask(select, QueryResultType::Select).with_min_results(2);
        let result = test(&question);
        assert!(result.passed, "{:?}", result.messages);
        assert_eq!(result.result_count, Some(2));
        assert!(!test(&question.clone().with_min_results(3)).passed);
        let known = question
            .with_example_result("https://example.org/a")
            .with_example_result("B");
        assert!(test(&known).passed);
        let result = test(&known.with_example_result("https://example.org/c"));
        assert_eq!(result.messages.len(), 1);

        assert!(
            !test(&ask(select, QueryResultType::Ask)).passed,
            "another kind"
        );
        assert!(!test(&ask("SELECT where", QueryResultType::Select)).passed);
        let none = ask("ASK { ?s a legalis:Court }", QueryResultType::Ask);
        assert!(!test(&none).passed);
        assert!(test(&none.with_example_result("false")).passed);
        let graph = "CONSTRUCT { ?s a legalis:Act } WHERE { ?s a legalis:Statute }";
        let graph = ask(graph, QueryResultType::Construct).with_example_result("legalis:Act");
        assert_eq!(test(&graph).result_count, Some(2));
        assert!(test(&graph).passed);
    }

    #[test]
    fn the_standard_questions_fit_the_export() {
        use legalis_core::{Effect, EffectType, Statute};
        let statute = Statute::new("s", "Title", Effect::new(EffectType::Grant, "Effect"))
            .with_jurisdiction("California");
        let format = crate::RdfFormat::NTriples;
        let text = crate::LodExporter::new(format).export(&statute).unwrap();
        let triples = crate::rdf_io::parse(format, &text, None).unwrap();
        let suite = CompetencyQuestionBuilder::new("Export")
            .add_statute_effects_question()
            .add_jurisdiction_question()
            .build();
        let report = CompetencyQuestionTester::new(triples).test_suite(&suite);
        assert_eq!(report.failed_tests, 0, "{:?}", report.results);
    }

    #[test]
    fn test_question_builder() {
        let suite = CompetencyQuestionBuilder::new("Legal Ontology")
            .with_description("Tests for legal ontology")
            .add_legal_entity_question()
            .add_statute_effects_question()
            .build();

        assert_eq!(suite.name, "Legal Ontology");
        assert_eq!(suite.questions.len(), 2);
    }

    #[test]
    fn test_test_report() {
        let results = vec![
            QuestionTestResult::new("q1", true),
            QuestionTestResult::new("q2", false),
            QuestionTestResult::new("q3", true),
        ];

        let report = SuiteTestReport::new("Test Suite", results);

        assert_eq!(report.total_tests, 3);
        assert_eq!(report.passed_tests, 2);
        assert_eq!(report.failed_tests, 1);
        assert!((report.pass_rate - 0.666).abs() < 0.01);
    }

    #[test]
    fn test_failed_results() {
        let results = vec![
            QuestionTestResult::new("q1", true),
            QuestionTestResult::new("q2", false),
        ];

        let report = SuiteTestReport::new("Test", results);
        let failed = report.get_failed_results();

        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0].question_id, "q2");
    }

    #[test]
    fn test_report_summary() {
        let results = vec![QuestionTestResult::new("q1", true)];
        let report = SuiteTestReport::new("My Suite", results);
        let summary = report.summary();

        assert!(summary.contains("My Suite"));
        assert!(summary.contains("Total Tests: 1"));
        assert!(summary.contains("Passed: 1"));
    }
}
