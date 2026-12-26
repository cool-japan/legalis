//! Integration Examples
//!
//! Examples that combine several parts of legalis-diff.

use crate::{
    DiffResult, StatuteDiff,
    cloud::CloudStorage,
    digests::diff_digest,
    distributed::{DistributedCoordinator, NodeConfig, distributed_diff_batch},
    gpu::{GpuConfig, GpuDiffEngine, gpu_diff_batch},
    llm::{LlmAnalyzer, rules},
};
use legalis_core::Statute;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Where a pipeline keeps the diffs it computed.
enum DiffStore {
    /// In the pipeline, for as long as it lives.
    Memory(HashMap<String, StatuteDiff>),
    /// In a bucket.
    Cloud(Box<CloudStorage>),
}

/// Comprehensive diff pipeline that combines multiple features
pub struct ComprehensiveDiffPipeline {
    gpu_engine: GpuDiffEngine,
    /// Without a model, the analysis is by fixed rules.
    model: Option<LlmAnalyzer>,
    store: DiffStore,
}

impl ComprehensiveDiffPipeline {
    /// Creates a new comprehensive diff pipeline with default configurations.
    ///
    /// It keeps the diffs in memory: they are gone when the pipeline is
    /// dropped. [`Self::with_cloud_storage`] keeps them in a bucket.
    ///
    /// It describes them by fixed rules ([`crate::llm::rules`]).
    /// [`Self::with_language_model`] asks a model.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_diff::integration_examples::ComprehensiveDiffPipeline;
    ///
    /// let pipeline = ComprehensiveDiffPipeline::new();
    /// ```
    pub fn new() -> Self {
        Self {
            gpu_engine: GpuDiffEngine::new(GpuConfig::default()),
            model: None,
            store: DiffStore::Memory(HashMap::new()),
        }
    }

    /// Stores the diffs in a bucket instead of in memory. Processing then
    /// fails when the storage is not configured or refuses a diff.
    #[must_use]
    pub fn with_cloud_storage(mut self, storage: CloudStorage) -> Self {
        self.store = DiffStore::Cloud(Box::new(storage));
        self
    }

    /// Has a language model analyse the diffs instead of the rules. Processing
    /// then fails when the model is not configured or does not answer; the rules
    /// do not step in.
    #[must_use]
    pub fn with_language_model(mut self, model: LlmAnalyzer) -> Self {
        self.model = Some(model);
        self
    }

    /// Processes a batch of statute pairs with full analysis
    ///
    /// This combines:
    /// - Batch diff computation ([`crate::gpu`])
    /// - Analysis of each diff, by rules or by a language model ([`crate::llm`])
    /// - Storage of each diff, in memory or in a bucket ([`crate::cloud`])
    ///
    /// Every pair that differs gives one result, in the order of the pairs;
    /// equal pairs give none.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_core::{Statute, Effect, EffectType};
    /// use legalis_diff::integration_examples::ComprehensiveDiffPipeline;
    ///
    /// let mut pipeline = ComprehensiveDiffPipeline::new();
    /// let old = Statute::new("law", "Old", Effect::new(EffectType::Grant, "Benefit"));
    /// let new = Statute::new("law", "New", Effect::new(EffectType::Grant, "Benefit"));
    ///
    /// let results = pipeline.process_batch(&[(old, new)]).unwrap();
    /// assert_eq!(results.len(), 1);
    /// ```
    pub fn process_batch(
        &mut self,
        statute_pairs: &[(Statute, Statute)],
    ) -> DiffResult<Vec<EnrichedDiffResult>> {
        let diffs = self.gpu_engine.batch_compute(statute_pairs)?;

        let mut enriched_results = Vec::new();
        for diff in diffs.into_iter().filter(|diff| !diff.changes.is_empty()) {
            let (explanation, intent, categories, impact_prediction) = match &mut self.model {
                None => (
                    rules::explanation(&diff),
                    rules::direction(&diff),
                    rules::categories(&diff),
                    rules::impact(&diff),
                ),
                Some(model) => (
                    model.explain_diff(&diff)?,
                    model.detect_intent(&diff)?,
                    model.categorize_changes(&diff)?,
                    model.predict_impact(&diff)?,
                ),
            };

            // The key is the content, so no diff overwrites another one.
            let key = format!("diff-{}", diff_digest(&diff)?.replace(':', "-"));
            match &mut self.store {
                DiffStore::Memory(diffs) => {
                    diffs.insert(key.clone(), diff.clone());
                }
                DiffStore::Cloud(storage) => storage.store(&key, &diff)?,
            }

            enriched_results.push(EnrichedDiffResult {
                diff,
                explanation,
                intent,
                categories,
                impact_prediction,
                storage_key: key,
            });
        }

        Ok(enriched_results)
    }

    /// Retrieves a previously processed diff from storage
    pub fn retrieve_diff(&mut self, key: &str) -> DiffResult<Option<StatuteDiff>> {
        match &mut self.store {
            DiffStore::Memory(diffs) => Ok(diffs.get(key).cloned()),
            DiffStore::Cloud(storage) => storage.retrieve(key),
        }
    }
}

impl Default for ComprehensiveDiffPipeline {
    fn default() -> Self {
        Self::new()
    }
}

/// Diff with its analysis, by fixed rules or by a language model
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EnrichedDiffResult {
    /// The computed diff
    pub diff: StatuteDiff,
    /// Natural language explanation
    pub explanation: String,
    /// What a language model takes for the intent; by the rules, which way the
    /// changes go
    pub intent: String,
    /// Change categories
    pub categories: Vec<String>,
    /// Impact prediction
    pub impact_prediction: crate::llm::ImpactPrediction,
    /// Storage key
    pub storage_key: String,
}

/// Computes batches of diffs with a [`DistributedCoordinator`]
pub struct DistributedAnalysisWorkflow {
    coordinator: DistributedCoordinator,
}

impl DistributedAnalysisWorkflow {
    /// Creates a workflow that computes in this process. The nodes are not
    /// contacted; see [`DistributedCoordinator::connected`] and [`Self::over`]
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_diff::integration_examples::DistributedAnalysisWorkflow;
    /// use legalis_diff::distributed::NodeConfig;
    ///
    /// let nodes = vec![
    ///     NodeConfig {
    ///         node_id: "node-1".to_string(),
    ///         address: "localhost:8001".to_string(),
    ///         max_concurrent_tasks: 4,
    ///         capacity: 100,
    ///     },
    /// ];
    ///
    /// let workflow = DistributedAnalysisWorkflow::new(nodes);
    /// ```
    pub fn new(nodes: Vec<NodeConfig>) -> Self {
        Self {
            coordinator: DistributedCoordinator::new(nodes),
        }
    }

    /// Creates a workflow over this coordinator
    pub fn over(coordinator: DistributedCoordinator) -> Self {
        Self { coordinator }
    }

    /// Computes the diffs of many pairs, in their order: on the nodes for a
    /// workflow over a connected coordinator ([`Self::over`]), otherwise on the
    /// processors of this machine
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_core::{Statute, Effect, EffectType};
    /// use legalis_diff::integration_examples::DistributedAnalysisWorkflow;
    /// use legalis_diff::distributed::NodeConfig;
    ///
    /// let nodes = vec![
    ///     NodeConfig {
    ///         node_id: "node-1".to_string(),
    ///         address: "localhost:8001".to_string(),
    ///         max_concurrent_tasks: 4,
    ///         capacity: 100,
    ///     },
    /// ];
    ///
    /// let mut workflow = DistributedAnalysisWorkflow::new(nodes);
    /// let old = Statute::new("law", "Old", Effect::new(EffectType::Grant, "Benefit"));
    /// let new = Statute::new("law", "New", Effect::new(EffectType::Grant, "Benefit"));
    ///
    /// let pairs = vec![(old, new)];
    /// let results = workflow.process_large_batch(&pairs, 5).unwrap();
    /// assert_eq!(results.len(), 1);
    /// ```
    pub fn process_large_batch(
        &mut self,
        statute_pairs: &[(Statute, Statute)],
        priority: u32,
    ) -> DiffResult<Vec<StatuteDiff>> {
        self.coordinator.process_batch(statute_pairs, priority)
    }

    /// Statistics of the latest batch
    pub fn get_statistics(&self) -> crate::distributed::ComputationStats {
        self.coordinator.get_statistics()
    }
}

/// Diff analyzer that chooses how to compute a batch
pub struct SmartDiffAnalyzer;

impl SmartDiffAnalyzer {
    /// Computes the diff of one pair
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_core::{Statute, Effect, EffectType};
    /// use legalis_diff::integration_examples::SmartDiffAnalyzer;
    ///
    /// let old = Statute::new("law", "Old", Effect::new(EffectType::Grant, "Benefit"));
    /// let new = Statute::new("law", "New", Effect::new(EffectType::Grant, "Benefit"));
    ///
    /// let result = SmartDiffAnalyzer::analyze(&old, &new).unwrap();
    /// ```
    pub fn analyze(old: &Statute, new: &Statute) -> DiffResult<StatuteDiff> {
        crate::diff(old, new)
    }

    /// Batch analysis with automatic strategy selection
    pub fn batch_analyze(pairs: &[(Statute, Statute)]) -> DiffResult<Vec<StatuteDiff>> {
        if pairs.len() > 10 {
            // Worth the threads.
            distributed_diff_batch(pairs, &[])
        } else {
            gpu_diff_batch(pairs)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use legalis_core::{Effect, EffectType};

    fn create_test_statute(id: &str, title: &str) -> Statute {
        Statute::new(id, title, Effect::new(EffectType::Grant, "Test benefit"))
    }

    #[test]
    fn test_comprehensive_pipeline() {
        let mut pipeline = ComprehensiveDiffPipeline::new();
        let old = create_test_statute("law", "Old Title");
        let new = create_test_statute("law", "New Title");

        let results = pipeline.process_batch(&[(old, new)]).unwrap();
        assert!(!results.is_empty());

        let result = &results[0];
        assert!(!result.explanation.is_empty());
        assert!(!result.intent.is_empty());
        assert!(!result.categories.is_empty());
    }

    #[test]
    fn a_model_that_is_not_configured_is_not_replaced() {
        let model = LlmAnalyzer::new(crate::llm::LlmConfig::default());
        let mut pipeline = ComprehensiveDiffPipeline::new().with_language_model(model);
        let old = create_test_statute("law", "Old Title");
        let new = create_test_statute("law", "New Title");
        let result = pipeline.process_batch(&[(old, new)]);
        assert!(result.is_err_and(|err| err.is_not_configured()));
    }

    #[test]
    fn test_distributed_workflow() {
        let nodes = vec![NodeConfig {
            node_id: "test-node".to_string(),
            address: "localhost:8001".to_string(),
            max_concurrent_tasks: 4,
            capacity: 100,
        }];

        let mut workflow = DistributedAnalysisWorkflow::new(nodes);
        let old = create_test_statute("law", "Old");
        let new = create_test_statute("law", "New");

        let results = workflow.process_large_batch(&[(old, new)], 5).unwrap();
        assert_eq!(results.len(), 1);
    }

    #[test]
    fn test_smart_analyzer() {
        let old = create_test_statute("law", "Old");
        let new = create_test_statute("law", "New");

        let result = SmartDiffAnalyzer::analyze(&old, &new);
        assert!(result.is_ok());
    }

    #[test]
    fn test_smart_batch_analyzer() {
        let old = create_test_statute("law", "Old");
        let new = create_test_statute("law", "New");

        let pairs = vec![(old, new)];
        let results = SmartDiffAnalyzer::batch_analyze(&pairs);
        assert!(results.is_ok());
        assert_eq!(results.unwrap().len(), 1);
    }

    #[test]
    fn every_change_has_a_result_of_its_own() {
        let mut pipeline = ComprehensiveDiffPipeline::new();
        let base = create_test_statute("law", "Title 0");
        // 0.1.6 dropped pairs that it guessed to be similar, and stored diffs
        // of one statute made in the same second under one key.
        let mut pairs: Vec<_> = (1..50)
            .map(|i| {
                (
                    base.clone(),
                    create_test_statute("law", &format!("Title {i}")),
                )
            })
            .collect();
        pairs.push((base.clone(), base.clone()));
        let results = pipeline.process_batch(&pairs).unwrap();
        assert_eq!(results.len(), 49);
        for result in &results {
            let stored = pipeline
                .retrieve_diff(&result.storage_key)
                .unwrap()
                .unwrap();
            assert_eq!(
                stored.changes[0].new_value,
                result.diff.changes[0].new_value
            );
        }
    }

    #[cfg(feature = "cloud-storage")]
    #[test]
    fn a_pipeline_with_a_bucket_stores_there() {
        use crate::cloud::{CloudBackend, CloudStorageConfig};
        use legalis_net::test_util::blob::MockS3;

        let server = MockS3::start("eu-west-1", "diffs", "AKID", "secret").unwrap();
        let storage = CloudStorage::new(CloudStorageConfig {
            backend: CloudBackend::S3 {
                bucket: "diffs".to_string(),
                region: "eu-west-1".to_string(),
                access_key: "AKID".to_string(),
                secret_key: "secret".to_string(),
                endpoint: Some(server.endpoint()),
            },
            compression: true,
            encryption: false,
            cache_ttl: 0,
        })
        .with_http_options(server.client_options());
        let pair = (
            create_test_statute("law", "Old"),
            create_test_statute("law", "New"),
        );
        let mut pipeline = ComprehensiveDiffPipeline::new().with_cloud_storage(storage);
        let results = pipeline.process_batch(std::slice::from_ref(&pair)).unwrap();
        let key = &results[0].storage_key;
        assert!(server.object(key).is_some());
        assert!(pipeline.retrieve_diff(key).unwrap().is_some());

        let mut unconfigured = ComprehensiveDiffPipeline::new()
            .with_cloud_storage(CloudStorage::new(CloudStorageConfig::default()));
        let error = unconfigured.process_batch(&[pair]).unwrap_err();
        assert!(error.is_not_configured(), "{error}");
    }
}
