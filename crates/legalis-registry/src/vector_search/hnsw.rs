//! Hierarchical Navigable Small World graphs (Y. A. Malkov and D. A.
//! Yashunin, "Efficient and robust approximate nearest neighbor search using
//! Hierarchical Navigable Small World graphs", IEEE TPAMI 42(4), 2020;
//! arXiv:1603.09320).
//!
//! The index follows the paper's algorithms:
//!
//! * INSERT (Algorithm 1): a node gets the level `floor(-ln(U) * mL)` with
//!   `U` uniform in (0, 1] and `mL = 1 / ln(M)`; the search descends greedily
//!   (`ef = 1`) from the top layer to the node's level, then, on every layer
//!   the node belongs to, collects `ef_construction` candidates and links the
//!   node to `M` of them chosen by the neighbour-selection heuristic. A
//!   neighbour whose list grows beyond `Mmax` (`M` on upper layers, `Mmax0 =
//!   2 * M` on layer 0) is pruned with the same heuristic.
//! * SEARCH-LAYER (Algorithm 2): best-first search with a candidate queue
//!   and a result set bounded by `ef`.
//! * SELECT-NEIGHBORS-HEURISTIC (Algorithm 4) with `keepPrunedConnections`:
//!   a candidate is taken when it is closer to the inserted element than to
//!   every neighbour already taken; discarded candidates fill the list up to
//!   `M` afterwards.
//! * K-NN-SEARCH (Algorithm 5): greedy descent to layer 0, then a layer-0
//!   search with `ef = max(ef_search, k)`.
//!
//! The distance is the cosine distance `1 - cos(q, x)` of
//! [`Embedding::cosine_similarity`]; vectors of another dimension or with a
//! zero norm have similarity 0 (distance 1) to everything, as that method
//! defines. The search is approximate: it can miss true neighbours, which
//! is the price of visiting a small part of the graph
//! ([`HnswSearchStats`] reports how much). Levels come from a SplitMix64
//! hash of the index's seed and the node number, so the same insertions
//! with the same seed build the same graph.

use std::cmp::{Ordering, Reverse};
use std::collections::{BinaryHeap, HashSet};

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::{Embedding, SearchResult, StatuteEmbedding};
use crate::error::{ServiceError, ServiceResult};

/// Serialized form of the graph written by this version.
pub const HNSW_FORMAT_VERSION: u32 = 2;

/// Default seed of the level assignment.
const DEFAULT_SEED: u64 = 0x4C47_484E_5357_0001;

/// What one search did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct HnswSearchStats {
    /// Distances computed between the query and indexed vectors.
    pub distance_evaluations: usize,
    /// Nodes visited (at most the number of indexed vectors).
    pub visited_nodes: usize,
    /// Layers the search passed through.
    pub layers_searched: usize,
}

/// HNSW index for approximate nearest-neighbour search over statute
/// embeddings (see the [module documentation](self)).
#[derive(Debug, Clone)]
pub struct HnswIndex {
    /// All embeddings, indexed by node number.
    pub(super) embeddings: Vec<StatuteEmbedding>,
    /// The top layer of every node.
    levels: Vec<usize>,
    /// `layers[l][node]`: the neighbours of `node` on layer `l` (empty for
    /// nodes above their level).
    layers: Vec<Vec<Vec<usize>>>,
    /// Entry point: a node on the top layer.
    entry_point: Option<usize>,
    /// Number of layers at most (levels are capped at `max_layers - 1`).
    max_layers: usize,
    /// `M`: neighbours per node on upper layers (`2 * M` on layer 0).
    max_connections: usize,
    /// Candidate list size while inserting.
    ef_construction: usize,
    /// Candidate list size while searching (at least `k`).
    ef_search: usize,
    /// Seed of the level assignment.
    seed: u64,
}

impl HnswIndex {
    /// Creates an empty index with `M = 16`, `ef_construction = 200`,
    /// `ef_search = 50` and at most 16 layers.
    pub fn new() -> Self {
        Self {
            embeddings: Vec::new(),
            levels: Vec::new(),
            layers: Vec::new(),
            entry_point: None,
            max_layers: 16,
            max_connections: 16,
            ef_construction: 200,
            ef_search: 50,
            seed: DEFAULT_SEED,
        }
    }

    /// Configures the index parameters: the number of layers at most
    /// (raised to 1), `M` (raised to 2), `ef_construction` (raised to `M`)
    /// and `ef_search` (raised to 1).
    ///
    /// Call it before adding embeddings; on a non-empty index the graph is
    /// rebuilt with the new parameters.
    pub fn with_params(
        mut self,
        max_layers: usize,
        max_connections: usize,
        ef_construction: usize,
        ef_search: usize,
    ) -> Self {
        self.max_layers = max_layers.max(1);
        self.max_connections = max_connections.max(2);
        self.ef_construction = ef_construction.max(self.max_connections);
        self.ef_search = ef_search.max(1);
        self.rebuild();
        self
    }

    /// Uses `seed` for the level assignment (the graph is rebuilt when the
    /// index is not empty).
    pub fn with_seed(mut self, seed: u64) -> Self {
        self.seed = seed;
        self.rebuild();
        self
    }

    /// Adds an embedding to the index.
    ///
    /// Use [`HnswIndex::try_add`] to refuse vectors that cannot be compared
    /// with the indexed ones; this method indexes them anyway (they are at
    /// distance 1 from everything, see the module documentation).
    pub fn add(&mut self, embedding: StatuteEmbedding) {
        let node = self.embeddings.len();
        self.embeddings.push(embedding);
        self.insert(node);
    }

    /// Adds an embedding after checking it: the vector must be non-empty,
    /// finite, have a non-zero norm and the dimension of the indexed
    /// vectors.
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] naming the defect; the index is not
    /// changed.
    pub fn try_add(&mut self, embedding: StatuteEmbedding) -> ServiceResult<()> {
        self.check_vector(&embedding.embedding)?;
        self.add(embedding);
        Ok(())
    }

    /// Searches for the `k` most similar embeddings, most similar first.
    pub fn search(&self, query: &Embedding, k: usize) -> Vec<SearchResult> {
        self.search_with_stats(query, k).0
    }

    /// As [`HnswIndex::search`], after checking the query like
    /// [`HnswIndex::try_add`] checks vectors.
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] for an unusable query.
    pub fn try_search(&self, query: &Embedding, k: usize) -> ServiceResult<Vec<SearchResult>> {
        self.check_vector(query)?;
        Ok(self.search(query, k))
    }

    /// As [`HnswIndex::search`], also reporting how much of the graph was
    /// visited.
    pub fn search_with_stats(
        &self,
        query: &Embedding,
        k: usize,
    ) -> (Vec<SearchResult>, HnswSearchStats) {
        let mut stats = HnswSearchStats::default();
        let Some(entry) = self.entry_point else {
            return (Vec::new(), stats);
        };
        if k == 0 {
            return (Vec::new(), stats);
        }
        let mut visited_total = HashSet::new();
        let mut distance = |node: usize, stats: &mut HnswSearchStats| {
            stats.distance_evaluations += 1;
            visited_total.insert(node);
            cosine_distance(query, &self.embeddings[node].embedding)
        };
        let top = self.levels[entry];
        let mut nearest = vec![(distance(entry, &mut stats), entry)];
        for layer in (1..=top).rev() {
            stats.layers_searched += 1;
            nearest = self.search_layer(&nearest, 1, layer, &mut |n| distance(n, &mut stats));
        }
        stats.layers_searched += 1;
        let ef = self.ef_search.max(k);
        let mut found = self.search_layer(&nearest, ef, 0, &mut |n| distance(n, &mut stats));
        found.truncate(k);
        stats.visited_nodes = visited_total.len();
        let results = found
            .into_iter()
            .map(|(_, node)| {
                let embedding = self.embeddings[node].clone();
                SearchResult {
                    statute_id: embedding.statute_id.clone(),
                    similarity: query.cosine_similarity(&embedding.embedding),
                    embedding,
                }
            })
            .collect();
        (results, stats)
    }

    /// Get the number of embeddings in the index.
    pub fn len(&self) -> usize {
        self.embeddings.len()
    }

    /// Check if the index is empty.
    pub fn is_empty(&self) -> bool {
        self.embeddings.is_empty()
    }

    /// Get all statute IDs in the index.
    pub fn statute_ids(&self) -> Vec<String> {
        self.embeddings
            .iter()
            .map(|e| e.statute_id.clone())
            .collect()
    }

    /// The number of layers of the graph (0 for an empty index).
    pub fn layer_count(&self) -> usize {
        self.layers.len()
    }

    /// The number of nodes on `layer`.
    pub fn nodes_on_layer(&self, layer: usize) -> usize {
        self.levels.iter().filter(|&&level| level >= layer).count()
    }

    fn check_vector(&self, embedding: &Embedding) -> ServiceResult<()> {
        if embedding.vector.is_empty() {
            return Err(ServiceError::invalid("empty embedding vector"));
        }
        if embedding.dimensions != embedding.vector.len() {
            return Err(ServiceError::invalid(format!(
                "embedding says {} dimensions but holds {} values",
                embedding.dimensions,
                embedding.vector.len()
            )));
        }
        if embedding.vector.iter().any(|v| !v.is_finite()) {
            return Err(ServiceError::invalid(
                "non-finite value in embedding vector",
            ));
        }
        if embedding.vector.iter().all(|v| *v == 0.0) {
            return Err(ServiceError::invalid(
                "zero vector (cosine similarity undefined)",
            ));
        }
        if let Some(first) = self.embeddings.first()
            && first.embedding.vector.len() != embedding.vector.len()
        {
            return Err(ServiceError::invalid(format!(
                "embedding has {} dimensions, the index holds {}",
                embedding.vector.len(),
                first.embedding.vector.len()
            )));
        }
        Ok(())
    }

    /// `Mmax` of `layer`.
    fn max_degree(&self, layer: usize) -> usize {
        if layer == 0 {
            self.max_connections.saturating_mul(2)
        } else {
            self.max_connections
        }
    }

    /// The level of `node`: `floor(-ln(U) * mL)`, `U` from SplitMix64 of
    /// (seed, node), capped at `max_layers - 1`.
    fn draw_level(&self, node: usize) -> usize {
        let bits = splitmix64(self.seed ^ splitmix64(node as u64));
        // 53 random bits -> U in (0, 1].
        let uniform = ((bits >> 11) as f64 + 1.0) / (1u64 << 53) as f64;
        let m_l = 1.0 / (self.max_connections as f64).ln();
        let level = (-uniform.ln() * m_l).floor();
        let cap = self.max_layers.saturating_sub(1);
        if level.is_finite() && level >= 0.0 {
            (level as usize).min(cap)
        } else {
            0
        }
    }

    fn distance(&self, a: usize, b: usize) -> f32 {
        cosine_distance(&self.embeddings[a].embedding, &self.embeddings[b].embedding)
    }

    fn rebuild(&mut self) {
        self.levels.clear();
        self.layers.clear();
        self.entry_point = None;
        for node in 0..self.embeddings.len() {
            self.insert(node);
        }
    }

    /// INSERT (Algorithm 1) of the node `node` (already in `embeddings`).
    fn insert(&mut self, node: usize) {
        let level = self.draw_level(node);
        self.levels.push(level);
        while self.layers.len() <= level {
            self.layers.push(Vec::new());
        }
        for layer in &mut self.layers {
            layer.resize(self.embeddings.len(), Vec::new());
        }
        let Some(entry) = self.entry_point else {
            self.entry_point = Some(node);
            return;
        };
        let top = self.levels[entry];
        let mut nearest = vec![(self.distance(node, entry), entry)];
        for layer in (level + 1..=top).rev() {
            nearest = self.search_layer(&nearest, 1, layer, &mut |n| self.distance(node, n));
        }
        for layer in (0..=level.min(top)).rev() {
            let candidates = self.search_layer(&nearest, self.ef_construction, layer, &mut |n| {
                self.distance(node, n)
            });
            let neighbours = self.select_neighbours(&candidates, self.max_connections);
            self.layers[layer][node] = neighbours.clone();
            for &neighbour in &neighbours {
                let mut links = self.layers[layer][neighbour].clone();
                links.push(node);
                if links.len() > self.max_degree(layer) {
                    let mut scored: Vec<(f32, usize)> = links
                        .iter()
                        .map(|&other| (self.distance(neighbour, other), other))
                        .collect();
                    scored.sort_by(compare_scored);
                    links = self.select_neighbours(&scored, self.max_degree(layer));
                }
                self.layers[layer][neighbour] = links;
            }
            nearest = candidates;
        }
        if level > top {
            self.entry_point = Some(node);
        }
    }

    /// SELECT-NEIGHBORS-HEURISTIC (Algorithm 4) with
    /// `keepPrunedConnections`; `candidates` sorted by distance to the base
    /// element, nearest first.
    fn select_neighbours(&self, candidates: &[(f32, usize)], m: usize) -> Vec<usize> {
        let mut chosen: Vec<usize> = Vec::with_capacity(m);
        let mut discarded = Vec::new();
        for &(distance_to_base, candidate) in candidates {
            if chosen.len() >= m {
                break;
            }
            let diverse = chosen
                .iter()
                .all(|&taken| distance_to_base < self.distance(candidate, taken));
            if diverse {
                chosen.push(candidate);
            } else {
                discarded.push(candidate);
            }
        }
        for candidate in discarded {
            if chosen.len() >= m {
                break;
            }
            chosen.push(candidate);
        }
        chosen
    }

    /// SEARCH-LAYER (Algorithm 2): the `ef` nodes of `layer` nearest to the
    /// query, nearest first, starting from `entries` (with distances).
    fn search_layer(
        &self,
        entries: &[(f32, usize)],
        ef: usize,
        layer: usize,
        distance: &mut dyn FnMut(usize) -> f32,
    ) -> Vec<(f32, usize)> {
        let ef = ef.max(1);
        let mut visited: HashSet<usize> = entries.iter().map(|&(_, n)| n).collect();
        let mut candidates: BinaryHeap<Reverse<Scored>> = entries
            .iter()
            .map(|&(d, n)| Reverse(Scored(d, n)))
            .collect();
        let mut found: BinaryHeap<Scored> = entries.iter().map(|&(d, n)| Scored(d, n)).collect();
        while found.len() > ef {
            found.pop();
        }
        while let Some(Reverse(Scored(candidate_distance, candidate))) = candidates.pop() {
            let furthest = found.peek().map_or(f32::INFINITY, |s| s.0);
            if candidate_distance > furthest && found.len() >= ef {
                break;
            }
            let Some(links) = self.layers.get(layer).and_then(|l| l.get(candidate)) else {
                continue;
            };
            for &neighbour in links {
                if !visited.insert(neighbour) {
                    continue;
                }
                let d = distance(neighbour);
                let furthest = found.peek().map_or(f32::INFINITY, |s| s.0);
                if found.len() < ef || d < furthest {
                    candidates.push(Reverse(Scored(d, neighbour)));
                    found.push(Scored(d, neighbour));
                    if found.len() > ef {
                        found.pop();
                    }
                }
            }
        }
        let mut out: Vec<(f32, usize)> = found.into_iter().map(|s| (s.0, s.1)).collect();
        out.sort_by(compare_scored);
        out
    }

    /// Checks a deserialized graph: every link and the entry point in
    /// range, levels and layer count consistent, degrees within `Mmax`.
    fn validate(&self) -> Result<(), String> {
        let n = self.embeddings.len();
        if self.levels.len() != n {
            return Err(format!("{} levels for {n} nodes", self.levels.len()));
        }
        let top = self.levels.iter().copied().max();
        match (top, self.entry_point) {
            (None, None) => {}
            (Some(top), Some(entry)) if entry < n && self.levels[entry] == top => {}
            _ => return Err("entry point is not a node of the top layer".into()),
        }
        let expected_layers = top.map_or(0, |t| t + 1);
        if self.layers.len() != expected_layers {
            return Err(format!(
                "{} layers, levels need {expected_layers}",
                self.layers.len()
            ));
        }
        for (layer_number, layer) in self.layers.iter().enumerate() {
            if layer.len() != n {
                return Err(format!("layer {layer_number} lists {} nodes", layer.len()));
            }
            for (node, links) in layer.iter().enumerate() {
                if links.len() > self.max_degree(layer_number) {
                    return Err(format!("node {node} exceeds the degree limit"));
                }
                if !links.is_empty() && self.levels[node] < layer_number {
                    return Err(format!("node {node} has links above its level"));
                }
                if links
                    .iter()
                    .any(|&l| l >= n || l == node || self.levels[l] < layer_number)
                {
                    return Err(format!("node {node} links outside layer {layer_number}"));
                }
            }
        }
        Ok(())
    }
}

impl Default for HnswIndex {
    fn default() -> Self {
        Self::new()
    }
}

fn cosine_distance(a: &Embedding, b: &Embedding) -> f32 {
    let similarity = a.cosine_similarity(b);
    if similarity.is_finite() {
        1.0 - similarity
    } else {
        1.0
    }
}

fn compare_scored(a: &(f32, usize), b: &(f32, usize)) -> Ordering {
    a.0.total_cmp(&b.0).then(a.1.cmp(&b.1))
}

/// SplitMix64 (G. Steele, D. Lea, C. Flood, "Fast splittable pseudorandom
/// number generators", OOPSLA 2014), finaliser constants of Java 8.
fn splitmix64(x: u64) -> u64 {
    let mut z = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// A distance with its node, ordered by distance then node number.
#[derive(Debug, Clone, Copy)]
struct Scored(f32, usize);

impl PartialEq for Scored {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}
impl Eq for Scored {}
impl PartialOrd for Scored {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Scored {
    fn cmp(&self, other: &Self) -> Ordering {
        compare_scored(&(self.0, self.1), &(other.0, other.1))
    }
}

// ---------------------------------------------------------------------------
// Serialized form
// ---------------------------------------------------------------------------

/// Version 2: the graph itself (`format_version` = 2, `graph` present).
#[derive(Serialize)]
struct WireOut<'a> {
    format_version: u32,
    embeddings: &'a [StatuteEmbedding],
    max_layers: usize,
    max_connections: usize,
    ef_construction: usize,
    ef_search: usize,
    seed: u64,
    graph: GraphRef<'a>,
}

#[derive(Serialize)]
struct GraphRef<'a> {
    levels: &'a [usize],
    layers: &'a [Vec<Vec<usize>>],
    entry_point: Option<usize>,
}

#[derive(Deserialize)]
struct Graph {
    levels: Vec<usize>,
    layers: Vec<Vec<Vec<usize>>>,
    entry_point: Option<usize>,
}

/// Either version: 0.1.6 wrote no `format_version` and a `layers` list of
/// adjacency maps that this version does not use (the graph is rebuilt
/// from the embeddings).
#[derive(Deserialize)]
struct WireIn {
    #[serde(default = "legacy_version")]
    format_version: u32,
    embeddings: Vec<StatuteEmbedding>,
    max_layers: usize,
    max_connections: usize,
    ef_construction: usize,
    ef_search: usize,
    #[serde(default)]
    seed: Option<u64>,
    #[serde(default)]
    graph: Option<Graph>,
    #[serde(default)]
    #[allow(dead_code)]
    layers: Option<serde::de::IgnoredAny>,
    #[serde(default)]
    #[allow(dead_code)]
    entry_point: Option<serde::de::IgnoredAny>,
}

fn legacy_version() -> u32 {
    1
}

impl Serialize for HnswIndex {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        WireOut {
            format_version: HNSW_FORMAT_VERSION,
            embeddings: &self.embeddings,
            max_layers: self.max_layers,
            max_connections: self.max_connections,
            ef_construction: self.ef_construction,
            ef_search: self.ef_search,
            seed: self.seed,
            graph: GraphRef {
                levels: &self.levels,
                layers: &self.layers,
                entry_point: self.entry_point,
            },
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for HnswIndex {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::Error;
        let wire = WireIn::deserialize(deserializer)?;
        let mut index = HnswIndex {
            embeddings: wire.embeddings,
            levels: Vec::new(),
            layers: Vec::new(),
            entry_point: None,
            max_layers: wire.max_layers.max(1),
            max_connections: wire.max_connections.max(2),
            ef_construction: wire.ef_construction.max(wire.max_connections.max(2)),
            ef_search: wire.ef_search.max(1),
            seed: wire.seed.unwrap_or(DEFAULT_SEED),
        };
        match (wire.format_version, wire.graph) {
            // 0.1.6 stored a flat list without a hierarchy: rebuild.
            (1, _) => index.rebuild(),
            (HNSW_FORMAT_VERSION, Some(graph)) => {
                index.levels = graph.levels;
                index.layers = graph.layers;
                index.entry_point = graph.entry_point;
                index
                    .validate()
                    .map_err(|e| D::Error::custom(format!("invalid HNSW graph: {e}")))?;
            }
            (HNSW_FORMAT_VERSION, None) => {
                return Err(D::Error::custom("HNSW format 2 without a graph"));
            }
            (other, _) => {
                return Err(D::Error::custom(format!(
                    "unknown HNSW format version {other}"
                )));
            }
        }
        Ok(index)
    }
}

#[cfg(test)]
mod tests;
