use std::sync::Arc;

use super::*;
use crate::model_provider::EmbeddingModel;
use crate::vector_search::{EmbeddingConfig, EmbeddingProvider};
use legalis_core::{Effect, EffectType};

/// Counts of the three words `tax`, `water` and `road`.
struct WordCounts;

impl EmbeddingModel for WordCounts {
    fn embed(&self, texts: &[String]) -> ServiceResult<Vec<Vec<f32>>> {
        Ok(texts
            .iter()
            .map(|text| {
                let text = text.to_lowercase();
                ["tax", "water", "road"]
                    .map(|word| text.matches(word).count() as f32 + 0.01)
                    .to_vec()
            })
            .collect())
    }
}

fn search(dimension: usize) -> SemanticSearch {
    let config = EmbeddingConfig::new(EmbeddingProvider::Custom, "words".into());
    let generator = EmbeddingGenerator::with_model(config, Arc::new(WordCounts)).expect("model");
    SemanticSearch::new(dimension).with_generator(generator)
}

fn entry(id: &str, title: &str) -> StatuteEntry {
    let effect = Effect::new(EffectType::Obligation, title);
    StatuteEntry::new(Statute::new(id, title, effect), "US")
}

#[test]
fn the_nearest_statutes_come_first() {
    let search = search(3);
    assert_eq!(search.try_search("tax", 5).expect("empty index"), []);
    let entries = [
        entry("w", "Water supply"),
        entry("t", "Tax returns"),
        entry("r", "Road use"),
    ];
    assert_eq!(search.index_entries(&entries).expect("index"), 3);
    let hits = search.try_search("tax", 2).expect("search");
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0].0, "t");
    assert!(hits[0].1 > 0.99 && hits[0].1 > hits[1].1, "{hits:?}");

    // Indexing the same id again replaces the old vector.
    search
        .index_entries(&[entry("t", "Water rights")])
        .expect("replace");
    let hits = search.try_search("tax", 5).expect("search");
    assert_eq!(hits.len(), 3);
    assert!(hits.iter().all(|(_, score)| *score < 0.9), "{hits:?}");
}

#[test]
fn missing_parts_and_wrong_dimensions_are_errors() {
    let mut disabled = SemanticSearch::new(3);
    let err = disabled.try_search("tax", 1).expect_err("not enabled");
    assert!(err.is_not_configured(), "{err}");
    disabled.enable();
    assert!(
        disabled
            .index_entries(&[])
            .expect_err("no model")
            .is_not_configured()
    );
    let search = search(8);
    assert!(search.index_entries(&[entry("t", "Tax")]).is_err());
    assert_eq!(search.try_search("tax", 1).expect("nothing indexed"), []);
}

#[test]
fn keeps_its_auto_traits() {
    fn check<T: Send + Sync + Unpin + std::panic::UnwindSafe + std::panic::RefUnwindSafe>() {}
    check::<SemanticSearch>();
}
