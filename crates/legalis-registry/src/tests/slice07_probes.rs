//! Probes of slice 07, written against the 0.1.6 API (they failed there).

use crate::knowledge_base::*;
use crate::migration::{FormatMigrator, MigrationFormat};
use crate::templates::{ExportFormat, ReportTemplate, TemplateManager, TemplateType};
use crate::{StatuteEntry, StatuteRegistry};
use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute};

fn statute(id: &str, title: &str) -> Statute {
    Statute::new(id, title, Effect::new(EffectType::Grant, "tax relief"))
        .with_precondition(Condition::income(ComparisonOp::LessThan, 50_000))
}

fn registry(title: &str) -> StatuteRegistry {
    let mut registry = StatuteRegistry::new();
    registry
        .register(StatuteEntry::new(statute("S-1", title), "US"))
        .expect("register");
    registry
}

fn export(format: ExportFormat, fields: &[&str], title: &str) -> String {
    let mut manager = TemplateManager::new();
    let mut template = ReportTemplate::new("r", TemplateType::Summary, format);
    for field in fields {
        template = template.with_field(*field);
    }
    manager.add_template(template);
    manager.export(&registry(title), "r").expect("export")
}

#[test]
fn csv_export_quotes_commas_and_follows_the_fields() {
    let csv = export(ExportFormat::Csv, &["title", "id"], "Tax, and \"more\"");
    assert_eq!(
        csv.lines().nth(1),
        Some("\"Tax, and \"\"more\"\"\",S-1"),
        "{csv}"
    );
}

#[test]
fn html_export_escapes_text() {
    let html = export(ExportFormat::Html, &["title"], "<script>x</script>");
    assert!(!html.contains("<script>"), "{html}");
}

#[test]
fn json_export_holds_exactly_the_declared_fields() {
    let json = export(ExportFormat::Json, &["id"], "t");
    let value: serde_json::Value = serde_json::from_str(&json).expect("json");
    assert_eq!(value, serde_json::json!([{ "id": "S-1" }]));
}

#[test]
fn migrating_something_that_is_no_statute_fails() {
    let migrated = FormatMigrator::new().migrate(
        MigrationFormat::JsonCurrent,
        MigrationFormat::JsonCurrent,
        r#"{"test": "data"}"#,
    );
    assert!(migrated.is_err());
}

#[test]
fn csv_migrates_to_current_json() {
    let (json, result) = FormatMigrator::new()
        .migrate(
            MigrationFormat::Csv,
            MigrationFormat::JsonCurrent,
            "id,title,jurisdiction\nA,Alpha,US\nB,Beta,JP\n",
        )
        .expect("csv migrates");
    assert_eq!(result.migrated, 2);
    let entries: Vec<StatuteEntry> = serde_json::from_str(&json).expect("entries");
    assert_eq!(entries[1].statute.id, "B");
}

#[test]
fn research_reaches_statutes_through_concepts() {
    let mut base = KnowledgeBaseManager::new();
    let mut ontology = LegalOntology::new("o".into(), "1".into(), "US".into());
    let concept = ontology.add_concept(LegalConcept::new(
        "Income tax".into(),
        "A tax on income".into(),
        "tax".into(),
    ));
    base.add_ontology(ontology);
    base.link_statute_to_concept(StatuteConceptLink::new(
        "S-1".into(),
        concept,
        ConceptLinkType::Applies,
        1.0,
    ));
    let found = base.research(&LegalResearchQuery::new("income tax".into()));
    assert!(
        found.statutes.iter().any(|(id, _)| id == "S-1"),
        "{found:?}"
    );
}

#[cfg(feature = "akoma-ntoso")]
#[test]
fn akoma_ntoso_round_trip_keeps_the_statute_and_dumps_no_debug() {
    let entry = StatuteEntry::new(statute("S-1", "Relief"), "US");
    let xml = crate::akoma_ntoso::export_statute(&entry).expect("export");
    assert!(!xml.contains("Statute {"), "{xml}");
    let back = crate::akoma_ntoso::import_statute(&xml, "US").expect("import");
    assert_eq!(back.statute.preconditions, entry.statute.preconditions);
    assert_eq!(back.statute.effect.effect_type, EffectType::Grant);
}
