use super::*;
use std::collections::BTreeSet;

mod search;

pub use search::{
    DEFAULT_FEDERATION_CLOCK_SKEW, FEDERATED_SEARCH_FORMAT_VERSION, FEDERATED_SEARCH_PATH,
    FederatedHit, FederatedSearchResponse, FederatedSearchServer, FederationConfig,
    MAX_FEDERATED_HITS, MAX_FEDERATED_QUERY_BYTES, MAX_FEDERATED_SEARCH_BYTES,
    MAX_REMEMBERED_SEARCH_NONCES,
};

use crate::error::{ServiceError, ServiceResult};
use crate::sync_util::lock;
use legalis_core::clock::{Clock, SystemClock};

// ========================================================================
// 1. Federated Registry Discovery
// ========================================================================

/// Registry metadata for federation.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RegistryMetadata {
    /// Unique registry identifier
    pub registry_id: Uuid,
    /// Registry name
    pub name: String,
    /// Registry endpoint URL
    pub endpoint: String,
    /// Supported API version
    pub api_version: String,
    /// Jurisdictions covered by this registry
    pub jurisdictions: Vec<String>,
    /// Registry capabilities
    pub capabilities: Vec<RegistryCapability>,
    /// Last seen timestamp
    pub last_seen: DateTime<Utc>,
    /// Trust level (0-100)
    pub trust_level: u8,
}

impl RegistryMetadata {
    /// Creates new registry metadata.
    pub fn new(name: String, endpoint: String) -> Self {
        Self {
            registry_id: Uuid::new_v4(),
            name,
            endpoint,
            api_version: "1.0.0".to_string(),
            jurisdictions: Vec::new(),
            capabilities: Vec::new(),
            last_seen: Utc::now(),
            trust_level: 50,
        }
    }

    /// Updates the last seen timestamp.
    pub fn update_last_seen(&mut self) {
        self.last_seen = Utc::now();
    }

    /// Checks if the registry is active (seen within the last hour).
    pub fn is_active(&self) -> bool {
        let now = Utc::now();
        let elapsed = now.signed_duration_since(self.last_seen);
        elapsed.num_hours() < 1
    }
}

/// Registry capability flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RegistryCapability {
    /// Supports full-text search
    FullTextSearch,
    /// Supports version control
    VersionControl,
    /// Supports real-time updates
    RealTimeUpdates,
    /// Supports event sourcing
    EventSourcing,
    /// Supports GraphQL queries
    GraphQL,
    /// Supports bulk operations
    BulkOperations,
}

/// Registry discovery service.
#[derive(Debug)]
pub struct RegistryDiscovery {
    /// Known registries
    registries: Arc<Mutex<HashMap<Uuid, RegistryMetadata>>>,
    /// Discovery interval in seconds
    #[allow(dead_code)]
    discovery_interval: u64,
}

impl RegistryDiscovery {
    /// Creates a new registry discovery service.
    pub fn new() -> Self {
        Self {
            registries: Arc::new(Mutex::new(HashMap::new())),
            discovery_interval: 300, // 5 minutes
        }
    }

    /// Registers a new registry.
    pub fn register(&self, metadata: RegistryMetadata) {
        let mut registries = crate::sync_util::lock(&self.registries);
        registries.insert(metadata.registry_id, metadata);
    }

    /// Unregisters a registry.
    pub fn unregister(&self, registry_id: Uuid) -> bool {
        let mut registries = crate::sync_util::lock(&self.registries);
        registries.remove(&registry_id).is_some()
    }

    /// Lists all registered registries.
    pub fn list_registries(&self) -> Vec<RegistryMetadata> {
        crate::sync_util::lock(&self.registries)
            .values()
            .cloned()
            .collect()
    }

    /// Finds registries by jurisdiction.
    pub fn find_by_jurisdiction(&self, jurisdiction: &str) -> Vec<RegistryMetadata> {
        crate::sync_util::lock(&self.registries)
            .values()
            .filter(|r| r.jurisdictions.contains(&jurisdiction.to_string()))
            .cloned()
            .collect()
    }

    /// Gets active registries only.
    pub fn get_active_registries(&self) -> Vec<RegistryMetadata> {
        crate::sync_util::lock(&self.registries)
            .values()
            .filter(|r| r.is_active())
            .cloned()
            .collect()
    }

    /// Updates registry metadata.
    pub fn update_metadata(
        &self,
        registry_id: Uuid,
        metadata: RegistryMetadata,
    ) -> Result<(), String> {
        let mut registries = crate::sync_util::lock(&self.registries);
        if let std::collections::hash_map::Entry::Occupied(mut e) = registries.entry(registry_id) {
            e.insert(metadata);
            Ok(())
        } else {
            Err("Registry not found".to_string())
        }
    }
}

impl Default for RegistryDiscovery {
    fn default() -> Self {
        Self::new()
    }
}

// ========================================================================
// 2. Cross-Registry Statute Queries
// ========================================================================

/// Cross-registry query request.
#[derive(Debug, Clone)]
pub struct FederatedQuery {
    /// Query text
    pub query: String,
    /// Target jurisdictions
    pub jurisdictions: Vec<String>,
    /// Target registries (if empty, queries all)
    pub target_registries: Vec<Uuid>,
    /// Maximum results per registry
    pub max_results_per_registry: usize,
    /// Timeout in seconds
    pub timeout: u64,
}

impl FederatedQuery {
    /// Creates a new federated query.
    pub fn new(query: String) -> Self {
        Self {
            query,
            jurisdictions: Vec::new(),
            target_registries: Vec::new(),
            max_results_per_registry: 50,
            timeout: 30,
        }
    }

    /// Filters by jurisdictions.
    pub fn with_jurisdictions(mut self, jurisdictions: Vec<String>) -> Self {
        self.jurisdictions = jurisdictions;
        self
    }

    /// Targets specific registries.
    pub fn with_target_registries(mut self, registries: Vec<Uuid>) -> Self {
        self.target_registries = registries;
        self
    }
}

/// Federated query result from a single registry.
#[derive(Debug, Clone)]
pub struct RegistryQueryResult {
    /// Source registry ID
    pub registry_id: Uuid,
    /// Registry name
    pub registry_name: String,
    /// Matched statute IDs
    pub statute_ids: Vec<String>,
    /// Query execution time
    pub execution_time: std::time::Duration,
    /// Success flag
    pub success: bool,
    /// Error message if failed
    pub error: Option<String>,
}

/// Aggregated federated query results.
#[derive(Debug, Clone)]
pub struct FederatedQueryResult {
    /// Query text
    pub query: String,
    /// Results from each registry
    pub registry_results: Vec<RegistryQueryResult>,
    /// Total statutes found
    pub total_statutes: usize,
    /// Number of registries queried
    pub registries_queried: usize,
    /// Number of successful queries
    pub successful_queries: usize,
    /// Total execution time
    pub total_execution_time: std::time::Duration,
}

/// Cross-registry query engine.
///
/// Sends the signed request of the [federated search protocol](FederatedSearchServer)
/// to every selected registry once [`FederatedQueryEngine::with_federation`]
/// configured the keys and the HTTP client; without it every registry is
/// reported as failed with a "not configured" error.
#[derive(Debug)]
pub struct FederatedQueryEngine {
    discovery: Arc<RegistryDiscovery>,
    client: Mutex<Option<Arc<search::FederationClient>>>,
}

impl FederatedQueryEngine {
    /// Creates a new federated query engine.
    pub fn new(discovery: Arc<RegistryDiscovery>) -> Self {
        Self {
            discovery,
            client: Mutex::new(None),
        }
    }

    /// Signs requests and verifies answers with `config`, sending through
    /// an HTTP client built from `options`.
    ///
    /// # Errors
    ///
    /// [`ServiceError::Network`] when the HTTP client cannot be built.
    pub fn with_federation(
        self,
        config: FederationConfig,
        options: &legalis_net::http::HttpClientOptions,
    ) -> ServiceResult<Self> {
        let client = search::FederationClient::new(config, options)?;
        *lock(&self.client) = Some(Arc::new(client));
        Ok(self)
    }

    /// Draws request nonces from `rng` (after
    /// [`FederatedQueryEngine::with_federation`]).
    #[must_use]
    pub fn with_rng(self, rng: Box<dyn legalis_crypto::rand::SecureRandom>) -> Self {
        if let Some(client) = lock(&self.client).as_ref() {
            client.set_rng(rng);
        }
        self
    }

    /// Accepts `http://` registry endpoints. Insecure: queries and answers
    /// are then readable on the path (the signatures still protect their
    /// integrity). Only for a closed network or a test.
    #[must_use]
    pub fn allow_plain_http(self, allow: bool) -> Self {
        if let Some(client) = lock(&self.client).as_ref() {
            client.set_allow_plain_http(allow);
        }
        self
    }

    /// Executes a federated query across multiple registries; the
    /// [`FederatedSearchResponse::result`] of [`FederatedQueryEngine::search`].
    pub fn execute(&self, query: FederatedQuery) -> FederatedQueryResult {
        self.search(query).result
    }

    /// As [`FederatedQueryEngine::search_async`], waiting on a dedicated
    /// thread (usable inside and outside a Tokio runtime).
    pub fn search(&self, query: FederatedQuery) -> FederatedSearchResponse {
        let started = std::time::Instant::now();
        let (registries, client) = self.prepare(&query);
        let fallback: Vec<(Uuid, String)> = registries
            .iter()
            .map(|r| (r.registry_id, r.name.clone()))
            .collect();
        let query_text = query.query.clone();
        match crate::runtime::block_on_dedicated(run_search(client, registries, query)) {
            Ok(response) => response,
            Err(err) => {
                let registry_results: Vec<RegistryQueryResult> = fallback
                    .into_iter()
                    .map(|(registry_id, registry_name)| RegistryQueryResult {
                        registry_id,
                        registry_name,
                        statute_ids: Vec::new(),
                        execution_time: started.elapsed(),
                        success: false,
                        error: Some(err.to_string()),
                    })
                    .collect();
                FederatedSearchResponse {
                    result: FederatedQueryResult {
                        query: query_text,
                        registries_queried: registry_results.len(),
                        registry_results,
                        total_statutes: 0,
                        successful_queries: 0,
                        total_execution_time: started.elapsed(),
                    },
                    hits: HashMap::new(),
                    trust_levels: HashMap::new(),
                }
            }
        }
    }

    /// Queries the selected registries concurrently: the targets of the
    /// query, or every active registry; with jurisdictions in the query,
    /// registries that list jurisdictions and none of the requested ones
    /// are skipped. A registry that cannot be asked or whose answer does
    /// not verify is reported with `success: false` and the error.
    pub async fn search_async(&self, query: FederatedQuery) -> FederatedSearchResponse {
        let (registries, client) = self.prepare(&query);
        run_search(client, registries, query).await
    }

    fn prepare(
        &self,
        query: &FederatedQuery,
    ) -> (Vec<RegistryMetadata>, Option<Arc<search::FederationClient>>) {
        let mut registries: Vec<RegistryMetadata> = if query.target_registries.is_empty() {
            self.discovery.get_active_registries()
        } else {
            self.discovery
                .list_registries()
                .into_iter()
                .filter(|r| query.target_registries.contains(&r.registry_id))
                .collect()
        };
        if !query.jurisdictions.is_empty() {
            registries.retain(|r| {
                r.jurisdictions.is_empty()
                    || r.jurisdictions
                        .iter()
                        .any(|j| query.jurisdictions.contains(j))
            });
        }
        registries.sort_by_key(|r| r.registry_id);
        (registries, lock(&self.client).clone())
    }
}

async fn run_search(
    client: Option<Arc<search::FederationClient>>,
    registries: Vec<RegistryMetadata>,
    query: FederatedQuery,
) -> FederatedSearchResponse {
    let start = std::time::Instant::now();
    let mut tasks = tokio::task::JoinSet::new();
    for (index, registry) in registries.iter().enumerate() {
        let client = client.clone();
        let outgoing = search::Outgoing {
            registry: registry.registry_id,
            endpoint: registry.endpoint.clone(),
            query: query.query.clone(),
            jurisdictions: query.jurisdictions.clone(),
            max_results: query.max_results_per_registry,
            timeout: std::time::Duration::from_secs(query.timeout),
        };
        tasks.spawn(async move {
            let started = std::time::Instant::now();
            let outcome = match client {
                Some(client) => client.search(outgoing).await,
                None => Err(ServiceError::not_configured(
                    "federation client (FederatedQueryEngine::with_federation)",
                )),
            };
            (index, outcome, started.elapsed())
        });
    }
    let mut outcomes: Vec<Option<(ServiceResult<Vec<FederatedHit>>, std::time::Duration)>> =
        (0..registries.len()).map(|_| None).collect();
    while let Some(joined) = tasks.join_next().await {
        if let Ok((index, outcome, elapsed)) = joined
            && let Some(slot) = outcomes.get_mut(index)
        {
            *slot = Some((outcome, elapsed));
        }
    }

    let mut registry_results = Vec::with_capacity(registries.len());
    let mut hits = HashMap::new();
    let mut trust_levels = HashMap::new();
    let mut total_statutes = 0;
    for (registry, outcome) in registries.iter().zip(outcomes) {
        trust_levels.insert(registry.registry_id, registry.trust_level);
        let (outcome, elapsed) = outcome.unwrap_or_else(|| {
            (
                Err(ServiceError::Internal(
                    "the query task did not finish".into(),
                )),
                std::time::Duration::ZERO,
            )
        });
        match outcome {
            Ok(found) => {
                total_statutes += found.len();
                registry_results.push(RegistryQueryResult {
                    registry_id: registry.registry_id,
                    registry_name: registry.name.clone(),
                    statute_ids: found.iter().map(|h| h.statute_id.clone()).collect(),
                    execution_time: elapsed,
                    success: true,
                    error: None,
                });
                hits.insert(registry.registry_id, found);
            }
            Err(err) => registry_results.push(RegistryQueryResult {
                registry_id: registry.registry_id,
                registry_name: registry.name.clone(),
                statute_ids: Vec::new(),
                execution_time: elapsed,
                success: false,
                error: Some(err.to_string()),
            }),
        }
    }
    let successful_queries = registry_results.iter().filter(|r| r.success).count();
    FederatedSearchResponse {
        result: FederatedQueryResult {
            query: query.query,
            registries_queried: registries.len(),
            registry_results,
            total_statutes,
            successful_queries,
            total_execution_time: start.elapsed(),
        },
        hits,
        trust_levels,
    }
}

// ========================================================================
// 3. Registry Peering Agreements
// ========================================================================

/// Peering agreement status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PeeringStatus {
    /// Agreement pending approval
    Pending,
    /// Agreement active
    Active,
    /// Agreement suspended
    Suspended,
    /// Agreement terminated
    Terminated,
}

/// Data sharing level in peering agreement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SharingLevel {
    /// Share public data only
    Public,
    /// Share metadata only
    Metadata,
    /// Share full statute data
    Full,
    /// Bidirectional full sharing
    Bidirectional,
}

/// Registry peering agreement.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PeeringAgreement {
    /// Agreement ID
    pub id: Uuid,
    /// Local registry ID
    pub local_registry: Uuid,
    /// Peer registry ID
    pub peer_registry: Uuid,
    /// Agreement status
    pub status: PeeringStatus,
    /// Data sharing level
    pub sharing_level: SharingLevel,
    /// Created timestamp
    pub created_at: DateTime<Utc>,
    /// Last updated timestamp
    pub updated_at: DateTime<Utc>,
    /// Expiration date
    pub expires_at: Option<DateTime<Utc>>,
    /// Terms and conditions
    pub terms: String,
}

impl PeeringAgreement {
    /// Creates a new peering agreement.
    pub fn new(local_registry: Uuid, peer_registry: Uuid, sharing_level: SharingLevel) -> Self {
        let now = Utc::now();
        Self {
            id: Uuid::new_v4(),
            local_registry,
            peer_registry,
            status: PeeringStatus::Pending,
            sharing_level,
            created_at: now,
            updated_at: now,
            expires_at: None,
            terms: String::new(),
        }
    }

    /// Activates the peering agreement.
    pub fn activate(&mut self) {
        self.status = PeeringStatus::Active;
        self.updated_at = Utc::now();
    }

    /// Suspends the peering agreement.
    pub fn suspend(&mut self) {
        self.status = PeeringStatus::Suspended;
        self.updated_at = Utc::now();
    }

    /// Terminates the peering agreement.
    pub fn terminate(&mut self) {
        self.status = PeeringStatus::Terminated;
        self.updated_at = Utc::now();
    }

    /// Checks if the agreement is active and not expired.
    pub fn is_valid(&self) -> bool {
        if self.status != PeeringStatus::Active {
            return false;
        }
        if let Some(expires_at) = self.expires_at {
            Utc::now() < expires_at
        } else {
            true
        }
    }
}

/// Peering agreement manager.
#[derive(Debug)]
pub struct PeeringManager {
    agreements: Arc<Mutex<HashMap<Uuid, PeeringAgreement>>>,
}

impl PeeringManager {
    /// Creates a new peering manager.
    pub fn new() -> Self {
        Self {
            agreements: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Creates a new peering agreement.
    pub fn create_agreement(&self, agreement: PeeringAgreement) -> Uuid {
        let id = agreement.id;
        let mut agreements = crate::sync_util::lock(&self.agreements);
        agreements.insert(id, agreement);
        id
    }

    /// Gets a peering agreement by ID.
    pub fn get_agreement(&self, id: Uuid) -> Option<PeeringAgreement> {
        crate::sync_util::lock(&self.agreements).get(&id).cloned()
    }

    /// Lists all agreements for a registry.
    pub fn list_agreements(&self, registry_id: Uuid) -> Vec<PeeringAgreement> {
        crate::sync_util::lock(&self.agreements)
            .values()
            .filter(|a| a.local_registry == registry_id || a.peer_registry == registry_id)
            .cloned()
            .collect()
    }

    /// Gets active agreements for a registry.
    pub fn get_active_agreements(&self, registry_id: Uuid) -> Vec<PeeringAgreement> {
        self.list_agreements(registry_id)
            .into_iter()
            .filter(|a| a.is_valid())
            .collect()
    }

    /// Updates an agreement.
    pub fn update_agreement(&self, id: Uuid, agreement: PeeringAgreement) -> Result<(), String> {
        let mut agreements = crate::sync_util::lock(&self.agreements);
        if let std::collections::hash_map::Entry::Occupied(mut e) = agreements.entry(id) {
            e.insert(agreement);
            Ok(())
        } else {
            Err("Agreement not found".to_string())
        }
    }

    /// Deletes an agreement.
    pub fn delete_agreement(&self, id: Uuid) -> bool {
        let mut agreements = crate::sync_util::lock(&self.agreements);
        agreements.remove(&id).is_some()
    }
}

impl Default for PeeringManager {
    fn default() -> Self {
        Self::new()
    }
}

// ========================================================================
// 4. Federated Search Aggregation
// ========================================================================

/// Search result ranking strategy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RankingStrategy {
    /// Rank by relevance score
    Relevance,
    /// Rank by registry trust level
    TrustLevel,
    /// Rank by recency
    Recency,
    /// Combined ranking
    Combined,
}

/// Aggregated search result.
#[derive(Debug, Clone)]
pub struct AggregatedSearchResult {
    /// Statute ID
    pub statute_id: String,
    /// Source registry ID
    pub registry_id: Uuid,
    /// Registry name
    pub registry_name: String,
    /// Relevance score (0.0 - 1.0)
    pub relevance_score: f64,
    /// Registry trust level
    pub trust_level: u8,
    /// Combined score
    pub combined_score: f64,
}

/// Default half-life of the recency score.
pub const DEFAULT_RECENCY_HALF_LIFE_DAYS: i64 = 365;

/// Federated search aggregator.
#[derive(Debug)]
pub struct FederatedSearchAggregator {
    ranking_strategy: RankingStrategy,
    settings: Mutex<AggregatorSettings>,
}

#[derive(Debug)]
struct AggregatorSettings {
    trust: Option<Arc<TrustFramework>>,
    half_life: chrono::Duration,
    clock: Arc<dyn Clock>,
}

impl FederatedSearchAggregator {
    /// Creates a new search aggregator.
    pub fn new(ranking_strategy: RankingStrategy) -> Self {
        Self {
            ranking_strategy,
            settings: Mutex::new(AggregatorSettings {
                trust: None,
                half_life: chrono::Duration::days(DEFAULT_RECENCY_HALF_LIFE_DAYS),
                clock: Arc::new(SystemClock),
            }),
        }
    }

    /// Takes the trust of each registry from `trust`
    /// ([`TrustFramework::get_metrics`]) where it has metrics for it.
    #[must_use]
    pub fn with_trust_framework(self, trust: Arc<TrustFramework>) -> Self {
        lock(&self.settings).trust = Some(trust);
        self
    }

    /// Sets the half-life of the recency score (default
    /// [`DEFAULT_RECENCY_HALF_LIFE_DAYS`] days); non-positive values are
    /// ignored.
    #[must_use]
    pub fn with_recency_half_life(self, half_life: chrono::Duration) -> Self {
        if half_life > chrono::Duration::zero() {
            lock(&self.settings).half_life = half_life;
        }
        self
    }

    /// Measures the age of statutes from `clock`.
    #[must_use]
    pub fn with_clock(self, clock: Arc<dyn Clock>) -> Self {
        lock(&self.settings).clock = clock;
        self
    }

    /// The trust level of `registry`: the trust framework's metrics, else
    /// `configured`, else 0 (unknown).
    fn trust_of(&self, registry: Uuid, configured: Option<u8>) -> u8 {
        lock(&self.settings)
            .trust
            .as_ref()
            .and_then(|t| t.get_metrics(registry))
            .map(|m| m.trust_score)
            .or(configured)
            .unwrap_or(0)
    }

    /// Aggregates the statute ids of a [`FederatedQueryResult`].
    ///
    /// The 0.1.6 result carries neither scores nor dates, so
    /// `relevance_score` is 0 (unknown) and the recency component is 0;
    /// trust comes from the trust framework, 0 without one. Sorting is
    /// stable, so equal scores keep the registries' order, which is their
    /// score order. Use [`FederatedSearchAggregator::aggregate_response`]
    /// on the result of [`FederatedQueryEngine::search`] for real
    /// relevance and recency.
    pub fn aggregate(
        &self,
        federated_result: &FederatedQueryResult,
    ) -> Vec<AggregatedSearchResult> {
        let mut results = Vec::new();
        for registry_result in &federated_result.registry_results {
            if !registry_result.success {
                continue;
            }
            let trust_level = self.trust_of(registry_result.registry_id, None);
            for statute_id in &registry_result.statute_ids {
                results.push((
                    AggregatedSearchResult {
                        statute_id: statute_id.clone(),
                        registry_id: registry_result.registry_id,
                        registry_name: registry_result.registry_name.clone(),
                        relevance_score: 0.0,
                        trust_level,
                        combined_score: 0.0,
                    },
                    0.0,
                ));
            }
        }
        self.rank(results)
    }

    /// Aggregates the verified hits of a [`FederatedSearchResponse`]:
    ///
    /// - `relevance_score` is the peer's BM25 score divided by the best
    ///   score of the same peer (BM25 depends on each registry's corpus, so
    ///   only scores within one registry are comparable), in (0, 1];
    /// - `trust_level` comes from the trust framework, else from the
    ///   registry's configured trust level;
    /// - the recency component is 0.5^(age / half-life) of the time since
    ///   the peer last modified the entry.
    ///
    /// `combined_score` is the component the ranking strategy names, and
    /// for [`RankingStrategy::Combined`] 0.5 × relevance + 0.5 × trust /
    /// 100. Results are sorted by it, highest first (ties by statute id).
    pub fn aggregate_response(
        &self,
        response: &FederatedSearchResponse,
    ) -> Vec<AggregatedSearchResult> {
        let (now, half_life) = {
            let settings = lock(&self.settings);
            (settings.clock.now(), settings.half_life)
        };
        let half_life_secs = half_life.num_seconds().max(1) as f64;
        let mut results = Vec::new();
        for registry_result in &response.result.registry_results {
            if !registry_result.success {
                continue;
            }
            let Some(hits) = response.hits.get(&registry_result.registry_id) else {
                continue;
            };
            let best = hits.iter().map(|h| h.score).fold(0.0_f64, f64::max);
            let trust_level = self.trust_of(
                registry_result.registry_id,
                response
                    .trust_levels
                    .get(&registry_result.registry_id)
                    .copied(),
            );
            for hit in hits {
                let relevance = if best > 0.0 { hit.score / best } else { 0.0 };
                let age = (now - hit.modified_at).num_seconds().max(0) as f64;
                let recency = 0.5_f64.powf(age / half_life_secs);
                results.push((
                    AggregatedSearchResult {
                        statute_id: hit.statute_id.clone(),
                        registry_id: registry_result.registry_id,
                        registry_name: registry_result.registry_name.clone(),
                        relevance_score: relevance,
                        trust_level,
                        combined_score: 0.0,
                    },
                    recency,
                ));
            }
        }
        let mut ranked = self.rank(results);
        ranked.sort_by(|a, b| {
            b.combined_score
                .total_cmp(&a.combined_score)
                .then_with(|| a.statute_id.cmp(&b.statute_id))
                .then_with(|| a.registry_id.cmp(&b.registry_id))
        });
        ranked
    }

    fn rank(&self, results: Vec<(AggregatedSearchResult, f64)>) -> Vec<AggregatedSearchResult> {
        let mut ranked: Vec<AggregatedSearchResult> = results
            .into_iter()
            .map(|(mut result, recency)| {
                let trust = f64::from(result.trust_level) / 100.0;
                result.combined_score = match self.ranking_strategy {
                    RankingStrategy::Relevance => result.relevance_score,
                    RankingStrategy::TrustLevel => trust,
                    RankingStrategy::Recency => recency,
                    RankingStrategy::Combined => result.relevance_score * 0.5 + trust * 0.5,
                };
                result
            })
            .collect();
        ranked.sort_by(|a, b| b.combined_score.total_cmp(&a.combined_score));
        ranked
    }

    /// Deduplicates results across registries.
    pub fn deduplicate(&self, results: Vec<AggregatedSearchResult>) -> Vec<AggregatedSearchResult> {
        let mut seen = BTreeSet::new();
        results
            .into_iter()
            .filter(|r| seen.insert(r.statute_id.clone()))
            .collect()
    }
}

// ========================================================================
// 5. Trust Frameworks for Federation
// ========================================================================

/// Trust level category.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum TrustLevel {
    /// Untrusted (0-20)
    Untrusted,
    /// Low trust (21-40)
    Low,
    /// Medium trust (41-60)
    Medium,
    /// High trust (61-80)
    High,
    /// Verified (81-100)
    Verified,
}

impl TrustLevel {
    /// Converts a numeric score to a trust level.
    pub fn from_score(score: u8) -> Self {
        match score {
            0..=20 => TrustLevel::Untrusted,
            21..=40 => TrustLevel::Low,
            41..=60 => TrustLevel::Medium,
            61..=80 => TrustLevel::High,
            81..=100 => TrustLevel::Verified,
            _ => TrustLevel::Medium,
        }
    }

    /// Converts trust level to numeric score.
    pub fn to_score(&self) -> u8 {
        match self {
            TrustLevel::Untrusted => 10,
            TrustLevel::Low => 30,
            TrustLevel::Medium => 50,
            TrustLevel::High => 70,
            TrustLevel::Verified => 90,
        }
    }
}

/// Trust metric for a registry.
#[derive(Debug, Clone)]
pub struct TrustMetric {
    /// Registry ID
    pub registry_id: Uuid,
    /// Uptime percentage (0-100)
    pub uptime: f64,
    /// Response time average (ms)
    pub avg_response_time: u64,
    /// Successful queries percentage
    pub success_rate: f64,
    /// Data quality score (0-100)
    pub data_quality: u8,
    /// Community reputation score (0-100)
    pub reputation: u8,
    /// Calculated trust score
    pub trust_score: u8,
}

impl TrustMetric {
    /// Creates a new trust metric.
    pub fn new(registry_id: Uuid) -> Self {
        Self {
            registry_id,
            uptime: 100.0,
            avg_response_time: 100,
            success_rate: 100.0,
            data_quality: 50,
            reputation: 50,
            trust_score: 50,
        }
    }

    /// Calculates the trust score based on metrics.
    pub fn calculate_trust_score(&mut self) {
        let uptime_score = self.uptime;
        let response_score = if self.avg_response_time < 100 {
            100.0
        } else if self.avg_response_time < 500 {
            80.0
        } else if self.avg_response_time < 1000 {
            60.0
        } else {
            40.0
        };
        let success_score = self.success_rate;

        self.trust_score = ((uptime_score * 0.3)
            + (response_score * 0.2)
            + (success_score * 0.2)
            + (f64::from(self.data_quality) * 0.15)
            + (f64::from(self.reputation) * 0.15)) as u8;
    }

    /// Gets the trust level category.
    pub fn trust_level(&self) -> TrustLevel {
        TrustLevel::from_score(self.trust_score)
    }
}

/// Trust framework manager.
#[derive(Debug)]
pub struct TrustFramework {
    metrics: Arc<Mutex<HashMap<Uuid, TrustMetric>>>,
}

impl TrustFramework {
    /// Creates a new trust framework.
    pub fn new() -> Self {
        Self {
            metrics: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Updates trust metrics for a registry.
    pub fn update_metrics(&self, metric: TrustMetric) {
        let mut metrics = crate::sync_util::lock(&self.metrics);
        metrics.insert(metric.registry_id, metric);
    }

    /// Gets trust metrics for a registry.
    pub fn get_metrics(&self, registry_id: Uuid) -> Option<TrustMetric> {
        crate::sync_util::lock(&self.metrics)
            .get(&registry_id)
            .cloned()
    }

    /// Gets trust score for a registry.
    pub fn get_trust_score(&self, registry_id: Uuid) -> u8 {
        crate::sync_util::lock(&self.metrics)
            .get(&registry_id)
            .map(|m| m.trust_score)
            .unwrap_or(50)
    }

    /// Lists all registries by trust level.
    pub fn list_by_trust_level(&self, min_level: TrustLevel) -> Vec<Uuid> {
        crate::sync_util::lock(&self.metrics)
            .values()
            .filter(|m| m.trust_level() >= min_level)
            .map(|m| m.registry_id)
            .collect()
    }

    /// Recalculates all trust scores.
    pub fn recalculate_all(&self) {
        let mut metrics = crate::sync_util::lock(&self.metrics);
        for metric in metrics.values_mut() {
            metric.calculate_trust_score();
        }
    }
}

impl Default for TrustFramework {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests_search;
