use super::*;
use proptest::prelude::*;

/// xorshift64 (Marsaglia 2003); uniform values in [-0.5, 0.5).
struct XorShift(u64);

impl XorShift {
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        ((self.0 >> 40) as f32 / (1u64 << 24) as f32) - 0.5
    }

    fn vector(&mut self, dims: usize) -> Vec<f32> {
        (0..dims).map(|_| self.next()).collect()
    }
}

fn item(i: usize, vector: Vec<f32>) -> StatuteEmbedding {
    StatuteEmbedding {
        statute_id: format!("s{i}"),
        embedding: Embedding::new(vector),
        embedded_text: String::new(),
        generated_at: chrono::DateTime::<chrono::Utc>::MIN_UTC,
        model: "m".into(),
    }
}

fn random_index(n: usize, dims: usize, seed: u64) -> (HnswIndex, Vec<Vec<f32>>) {
    random_index_with(HnswIndex::new(), n, dims, seed)
}

fn random_index_with(
    mut index: HnswIndex,
    n: usize,
    dims: usize,
    seed: u64,
) -> (HnswIndex, Vec<Vec<f32>>) {
    let mut rng = XorShift(seed);
    let mut vectors = Vec::new();
    for i in 0..n {
        let v = rng.vector(dims);
        vectors.push(v.clone());
        index.add(item(i, v));
    }
    (index, vectors)
}

fn brute_force(vectors: &[Vec<f32>], query: &Embedding, k: usize) -> Vec<String> {
    let mut scored: Vec<(f32, usize)> = vectors
        .iter()
        .enumerate()
        .map(|(i, v)| (query.cosine_similarity(&Embedding::new(v.clone())), i))
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    scored
        .into_iter()
        .take(k)
        .map(|(_, i)| format!("s{i}"))
        .collect()
}

#[test]
fn probe_hnsw_builds_a_hierarchy() {
    let (index, _) = random_index(2000, 16, 0x9E37_79B9_7F4A_7C15);
    assert!(index.layer_count() > 1, "one flat layer is not a hierarchy");
}

#[test]
fn levels_follow_the_geometric_distribution() {
    // P(level >= l) = M^-l with mL = 1/ln M (paper, section 4.1). For n =
    // 2000 and M = 16 that is 125 nodes on layer 1 (sd ~10.8) and ~7.8 on
    // layer 2; the bounds are +-4 sd.
    let (index, _) = random_index(2000, 4, 7);
    let layer1 = index.nodes_on_layer(1);
    assert!((82..=168).contains(&layer1), "layer 1 holds {layer1}");
    let layer2 = index.nodes_on_layer(2);
    assert!(layer2 <= 20, "layer 2 holds {layer2}");
    assert_eq!(index.nodes_on_layer(0), 2000);
}

#[test]
fn degrees_stay_within_mmax_and_links_stay_on_their_layer() {
    let (index, _) = random_index(1500, 8, 11);
    assert!(index.validate().is_ok(), "{:?}", index.validate());
    let m = index.max_connections;
    for (layer, nodes) in index.layers.iter().enumerate() {
        let limit = if layer == 0 { 2 * m } else { m };
        assert!(nodes.iter().all(|links| links.len() <= limit));
    }
    // Every node is reachable on layer 0 (some link points to it).
    let mut linked = vec![false; index.len()];
    for links in &index.layers[0] {
        for &l in links {
            linked[l] = true;
        }
    }
    let unlinked = linked.iter().filter(|x| !**x).count();
    assert!(unlinked <= 1, "{unlinked} nodes without an incoming link");
}

#[test]
fn search_visits_a_small_part_of_the_graph() {
    let (index, _) = random_index(4000, 8, 23);
    let mut rng = XorShift(99);
    let query = Embedding::new(rng.vector(8));
    let (results, stats) = index.search_with_stats(&query, 10);
    assert_eq!(results.len(), 10);
    assert!(
        stats.distance_evaluations < 4000 / 2,
        "{} distance evaluations for 4000 nodes",
        stats.distance_evaluations
    );
    assert!(stats.layers_searched >= 2);
}

#[test]
fn recall_at_10_is_above_0_95() {
    let (index, vectors) = random_index_with(
        HnswIndex::new().with_params(16, 16, 200, 100),
        3000,
        12,
        0xDEAD_BEEF,
    );
    let mut rng = XorShift(0x1234_5678);
    let queries = 100;
    let mut hits = 0;
    for _ in 0..queries {
        let query = Embedding::new(rng.vector(12));
        let expected = brute_force(&vectors, &query, 10);
        let found: HashSet<String> = index
            .search(&query, 10)
            .into_iter()
            .map(|r| r.statute_id)
            .collect();
        hits += expected.iter().filter(|id| found.contains(*id)).count();
    }
    let recall = hits as f64 / (queries * 10) as f64;
    assert!(recall > 0.95, "recall@10 = {recall}");
}

#[test]
fn identical_parameters_and_seed_build_the_same_graph() {
    let (a, _) = random_index(300, 6, 5);
    let (b, _) = random_index(300, 6, 5);
    assert_eq!(a.levels, b.levels);
    assert_eq!(a.layers, b.layers);
    let c = b.with_seed(6);
    assert_ne!(a.levels, c.levels);
}

#[test]
fn try_add_and_try_search_refuse_unusable_vectors() {
    let mut index = HnswIndex::new();
    assert!(index.try_add(item(0, vec![1.0, 0.0])).is_ok());
    assert!(index.try_add(item(1, vec![1.0, 0.0, 0.0])).is_err());
    assert!(index.try_add(item(2, vec![f32::NAN, 0.0])).is_err());
    assert!(index.try_add(item(3, vec![0.0, 0.0])).is_err());
    assert!(index.try_add(item(4, Vec::new())).is_err());
    assert_eq!(index.len(), 1);
    assert!(index.try_search(&Embedding::new(vec![1.0]), 1).is_err());
    assert!(index.try_search(&Embedding::new(vec![0.5, 0.5]), 1).is_ok());
}

#[test]
fn serialized_graph_round_trips_and_is_validated() {
    let (index, _) = random_index(200, 5, 3);
    let json = serde_json::to_string(&index).expect("serialize");
    let back: HnswIndex = serde_json::from_str(&json).expect("deserialize");
    assert_eq!(back.layers, index.layers);
    let query = Embedding::new(vec![0.1, 0.2, -0.3, 0.4, 0.0]);
    let ids = |i: &HnswIndex| -> Vec<String> {
        i.search(&query, 5)
            .into_iter()
            .map(|r| r.statute_id)
            .collect()
    };
    assert_eq!(ids(&back), ids(&index));

    // A link to a node that does not exist is refused.
    let mut value: serde_json::Value = serde_json::from_str(&json).expect("value");
    value["graph"]["layers"][0][0] = serde_json::json!([9999]);
    assert!(serde_json::from_value::<HnswIndex>(value).is_err());
}

#[test]
fn the_0_1_6_form_is_read_and_rebuilt() {
    let legacy = serde_json::json!({
        "embeddings": [
            {"statute_id": "a", "embedding": {"vector": [1.0, 0.0], "dimensions": 2},
             "embedded_text": "", "generated_at": "2024-01-01T00:00:00Z", "model": "m"},
            {"statute_id": "b", "embedding": {"vector": [0.0, 1.0], "dimensions": 2},
             "embedded_text": "", "generated_at": "2024-01-01T00:00:00Z", "model": "m"}
        ],
        "layers": [{"adjacency": {"0": [1], "1": [0]}, "max_connections": 16}],
        "entry_point": 0,
        "max_layers": 5,
        "max_connections": 16,
        "ef_construction": 200,
        "ef_search": 50
    });
    let index: HnswIndex = serde_json::from_value(legacy).expect("legacy form");
    assert!(index.validate().is_ok());
    let results = index.search(&Embedding::new(vec![0.0, 2.0]), 1);
    assert_eq!(results[0].statute_id, "b");
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    // With at most 12 nodes and M = 16 every node links to every earlier
    // node and nothing is pruned, so layer 0 is a complete graph and the
    // search must agree exactly with a full scan.
    #[test]
    fn small_indexes_answer_exactly(
        seed in any::<u64>(),
        n in 1usize..=12,
        k in 1usize..=15,
    ) {
        let (index, vectors) = random_index(n, 3, seed | 1);
        let mut rng = XorShift(seed.rotate_left(7) | 1);
        let query = Embedding::new(rng.vector(3));
        let results = index.search(&query, k);
        prop_assert_eq!(results.len(), k.min(n));
        let expected = brute_force(&vectors, &query, k);
        let expected_sims: Vec<f32> = expected
            .iter()
            .map(|id| {
                let i: usize = id[1..].parse().unwrap_or(0);
                query.cosine_similarity(&Embedding::new(vectors[i].clone()))
            })
            .collect();
        let got: Vec<f32> = results.iter().map(|r| r.similarity).collect();
        prop_assert_eq!(got, expected_sims);
    }

    #[test]
    fn results_are_sorted_unique_and_scored(
        seed in any::<u64>(),
        n in 1usize..=200,
        k in 0usize..=20,
    ) {
        let (index, _) = random_index(n, 4, seed | 1);
        let mut rng = XorShift(seed ^ 0xABCD | 1);
        let query = Embedding::new(rng.vector(4));
        let results = index.search(&query, k);
        prop_assert!(results.len() <= k.min(n));
        let ids: HashSet<&str> = results.iter().map(|r| r.statute_id.as_str()).collect();
        prop_assert_eq!(ids.len(), results.len());
        for pair in results.windows(2) {
            prop_assert!(pair[0].similarity >= pair[1].similarity);
        }
        for r in &results {
            prop_assert_eq!(r.similarity, query.cosine_similarity(&r.embedding.embedding));
        }
        prop_assert!(index.validate().is_ok());
    }
}
