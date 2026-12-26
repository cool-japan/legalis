//! The auto traits that these types had in 0.1.6. Their private fields changed
//! since; a type that loses one of the traits breaks callers without a change
//! of any signature.

use legalis_diff::adaptive::AdaptiveDiffer;
use legalis_diff::advanced_cache::{CacheManager, MemcachedCache, RedisCache};
use legalis_diff::blockchain::{
    ConsensusEngine, FileAnchor, InMemoryAnchor, NftRegistry, TokenLedger,
};
use legalis_diff::cloud::CloudStorage;
use legalis_diff::distributed::DistributedCoordinator;
use legalis_diff::dsl::RuleEngine;
use legalis_diff::governance::directory::InMemoryDirectory;
use legalis_diff::governance::sso::InMemoryIdentityProvider;
use legalis_diff::gpu::GpuDiffEngine;
use legalis_diff::integration_examples::{ComprehensiveDiffPipeline, DistributedAnalysisWorkflow};
use legalis_diff::llm::LlmAnalyzer;
use legalis_diff::merge::{InteractiveMerge, MergeHistory};
use legalis_diff::ml_advanced::{ABTestManager, ModelRegistry, ModelTrainer, RetrainingPipeline};
use legalis_diff::optimization::{BatchDiffer, DiffCache, IncrementalCompilationCache};
use legalis_diff::quantum::HybridQuantumDiffer;
use legalis_diff::realtime::{IncrementalStreamer, RealtimeDiffServer, ServerSentEvents};
use legalis_diff::scripting::ScriptEngine;
use legalis_diff::security::{EncryptionKey, KeyPair, PublicKey};
use legalis_diff::streaming::{
    IncrementalUpdater, MemoryEfficientDiffer, MemoryPool, PooledStreamingDiffer, StreamingDiffer,
};
use legalis_diff::vcs_integration::StatuteGitRepository;
use std::panic::{RefUnwindSafe, UnwindSafe};

fn plain<T: Send + Sync + Unpin + UnwindSafe + RefUnwindSafe>() {}
fn threads<T: Send + Sync + Unpin>() {}

#[test]
fn no_auto_trait_was_lost() {
    plain::<AdaptiveDiffer>();
    plain::<DiffCache>();
    plain::<BatchDiffer>();
    plain::<IncrementalCompilationCache>();
    threads::<RuleEngine>();
    plain::<InMemoryAnchor>();
    plain::<FileAnchor>();
    plain::<TokenLedger>();
    plain::<NftRegistry>();
    plain::<GpuDiffEngine>();
    plain::<InMemoryDirectory>();
    plain::<InMemoryIdentityProvider>();
    plain::<InteractiveMerge>();
    plain::<MergeHistory>();
    plain::<HybridQuantumDiffer>();
    plain::<KeyPair>();
    plain::<PublicKey>();
    plain::<EncryptionKey>();
    plain::<CloudStorage>();
    plain::<StatuteGitRepository>();
    plain::<CacheManager>();
    plain::<RedisCache>();
    plain::<MemcachedCache>();
    plain::<LlmAnalyzer>();
    plain::<ConsensusEngine>();
    plain::<DistributedCoordinator>();
    plain::<DistributedAnalysisWorkflow>();
    plain::<RealtimeDiffServer>();
    plain::<ServerSentEvents>();
    plain::<IncrementalStreamer>();
    plain::<ModelTrainer>();
    plain::<ModelRegistry>();
    plain::<ABTestManager>();
    plain::<RetrainingPipeline>();
    plain::<StreamingDiffer>();
    plain::<IncrementalUpdater>();
    plain::<MemoryEfficientDiffer>();
    plain::<PooledStreamingDiffer>();
    plain::<MemoryPool>();
    // These were not unwind safe in every part, so only this is promised.
    threads::<ScriptEngine>();
    threads::<ComprehensiveDiffPipeline>();
}
