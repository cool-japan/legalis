//! The index of Yu. A. Malkov and D. A. Yashunin, *Efficient and robust
//! approximate nearest neighbor search using Hierarchical Navigable Small
//! World graphs*, arXiv:1603.09320v4. The algorithms named below are those of
//! the paper.

use super::SimilarityMetric;
use crate::embeddings::Embedding;
use crate::{LodError, LodResult};
use legalis_core::sim_rng::SimRng;
use ordered_float::OrderedFloat;
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};

/// A node and its distance from what is being looked for.
type Near = (OrderedFloat<f64>, usize);

const EF_CONSTRUCTION: usize = 200;
const EF_SEARCH: usize = 64;

#[derive(Debug)]
struct Node {
    /// The entities that have this vector. A node that has lost all of them
    /// still leads to its neighbours but is no answer.
    names: Vec<String>,
    vector: Embedding,
    /// The neighbours in each layer from 0 to the highest one of the node.
    links: Vec<Vec<usize>>,
}

/// Hierarchical Navigable Small World (HNSW) index for fast approximate
/// nearest neighbour search.
///
/// Every entity is in layer 0, and in each higher layer with a probability
/// that falls exponentially. A search descends greedily from the few entities
/// of the top layer and examines a list of candidates in layer 0, so both
/// adding and querying look at a small part of the index. The answer is
/// approximate: a longer list ([`Self::with_ef_search`]) finds more of the
/// true neighbours and takes longer. While there are no more entities than
/// places in the list, all are compared and the answer is exact.
///
/// The layers are drawn from a seed, so the same calls give the same index.
///
/// ```
/// use legalis_lod::similarity::{HNSWIndex, SimilarityMetric};
///
/// let mut index = HNSWIndex::new(16, SimilarityMetric::Cosine);
/// index.insert("lease", vec![0.9, 0.1])?;
/// index.insert("murder", vec![0.0, 1.0])?;
/// assert_eq!(index.query(&vec![1.0, 0.0], 1)[0].0, "lease");
/// assert!(index.insert("tax", vec![1.0]).is_err());
/// # Ok::<(), legalis_lod::LodError>(())
/// ```
#[derive(Debug)]
pub struct HNSWIndex {
    nodes: Vec<Node>,
    /// The node of each entity.
    names: HashMap<String, usize>,
    /// How many nodes have no name.
    nameless: usize,
    /// A node of the top layer.
    entry: Option<usize>,
    max_connections: usize,
    ef_construction: usize,
    ef_search: usize,
    metric: SimilarityMetric,
    rng: SimRng,
}

impl HNSWIndex {
    /// Creates a new HNSW index. An entity gets up to `max_connections`
    /// neighbours in each layer (`M` in the paper, which recommends 5 to 48;
    /// at least 2 are used) and keeps up to twice as many in layer 0.
    pub fn new(max_connections: usize, metric: SimilarityMetric) -> Self {
        Self {
            nodes: Vec::new(),
            names: HashMap::new(),
            nameless: 0,
            entry: None,
            max_connections: max_connections.max(2),
            ef_construction: EF_CONSTRUCTION,
            ef_search: EF_SEARCH,
            metric,
            rng: SimRng::seed_from_u64(0),
        }
    }

    /// Sets the seed of the layers. It is 0 when not set.
    #[must_use]
    pub fn with_seed(mut self, seed: u64) -> Self {
        self.rng = SimRng::seed_from_u64(seed);
        self
    }

    /// Sets how many candidates are examined for the neighbours of a new
    /// entity (200 when not set). It has effect for entities added later.
    #[must_use]
    pub fn with_ef_construction(mut self, candidates: usize) -> Self {
        self.ef_construction = candidates.max(1);
        self
    }

    /// Sets how many candidates a query examines (64 when not set, and never
    /// fewer than the results asked for).
    #[must_use]
    pub fn with_ef_search(mut self, candidates: usize) -> Self {
        self.ef_search = candidates.max(1);
        self
    }

    /// Adds an entity to the index, or gives it another vector. A vector
    /// that [`Self::insert`] refuses is left out.
    #[deprecated(
        since = "0.1.7",
        note = "use `insert`, which says when a vector does not fit"
    )]
    pub fn add(&mut self, entity: String, embedding: Embedding) {
        // This signature has no way to report the refusal.
        let _refused = self.insert(entity, embedding);
    }

    /// Adds an entity to the index, or gives it another vector.
    ///
    /// # Errors
    ///
    /// [`LodError::SerializationError`] when the vector has another dimension
    /// than those in the index, or a length that is not finite. The index is
    /// as before then.
    pub fn insert(&mut self, entity: impl Into<String>, embedding: Embedding) -> LodResult<()> {
        let entity = entity.into();
        if let Some(reason) = self.misfit(&embedding) {
            return Err(LodError::SerializationError(format!(
                "the vector of {entity:?} {reason}"
            )));
        }
        if let Some(&old) = self.names.get(&entity) {
            if self.nodes[old].vector == embedding {
                return Ok(());
            }
            self.names.remove(&entity);
            let names = &mut self.nodes[old].names;
            names.retain(|name| *name != entity);
            if names.is_empty() {
                self.nameless += 1;
                if self.nameless > self.nodes.len() / 2 {
                    self.rebuild();
                }
            }
        }
        self.link_in(vec![entity], embedding);
        Ok(())
    }

    /// Queries for the k nearest neighbours, the nearest first: names with
    /// their cosine similarity, or their distance as a negative number.
    /// There are none for a vector of another dimension than those in the
    /// index, or one whose length is not finite.
    pub fn query(&self, embedding: &Embedding, k: usize) -> Vec<(String, f64)> {
        let (nodes, _) = self.search(embedding, k);
        let mut found: Vec<(String, f64)> = nodes
            .into_iter()
            .flat_map(|(distance, node)| {
                let names = self.nodes[node].names.iter();
                names.map(move |name| (name.clone(), -distance.0))
            })
            .collect();
        found.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        found.truncate(k);
        found
    }

    /// Returns the number of indexed entities.
    pub fn size(&self) -> usize {
        self.names.len()
    }

    /// Why a vector cannot be compared with those in the index.
    fn misfit(&self, vector: &[f64]) -> Option<String> {
        let own = vector.len();
        if let Some(known) = self.nodes.first().map(|node| node.vector.len())
            && known != own
        {
            return Some(format!(
                "has {own} components, those in the index have {known}"
            ));
        }
        let length = vector.iter().map(|x| x * x).sum::<f64>();
        (!length.is_finite()).then(|| "has a length that is not finite".to_string())
    }

    /// Nodes with at least the k nearest entities that are found, and to how
    /// many nodes a distance was computed.
    fn search(&self, vector: &[f64], k: usize) -> (Vec<Near>, usize) {
        let Some(entry) = self
            .entry
            .filter(|_| k > 0 && self.misfit(vector).is_none())
        else {
            return (Vec::new(), 0);
        };
        let ef = self.ef_search.max(k);
        if self.names.len() <= ef {
            let named = (0..self.nodes.len()).filter(|&node| !self.nodes[node].names.is_empty());
            let all = named.map(|node| (self.distance(vector, node), node));
            return (all.collect(), self.nodes.len() - self.nameless);
        }
        // Algorithm 5.
        let mut seen = 1;
        let mut near = vec![(self.distance(vector, entry), entry)];
        for layer in (1..self.nodes[entry].links.len()).rev() {
            near = self.search_layer(vector, &near, 1, layer, false, &mut seen);
        }
        let found = self.search_layer(vector, &near, ef, 0, true, &mut seen);
        (found, seen)
    }

    fn distance(&self, vector: &[f64], node: usize) -> OrderedFloat<f64> {
        OrderedFloat(self.metric.distance(vector, &self.nodes[node].vector))
    }

    /// Algorithm 2: up to `ef` nodes of a layer near a vector, the nearest
    /// first. With `named`, nodes without a name are passed through but not
    /// returned.
    fn search_layer(
        &self,
        vector: &[f64],
        entries: &[Near],
        ef: usize,
        layer: usize,
        named: bool,
        seen: &mut usize,
    ) -> Vec<Near> {
        let counts = |node: usize| !named || !self.nodes[node].names.is_empty();
        let mut visited: HashSet<usize> = entries.iter().map(|(_, node)| *node).collect();
        let mut open: BinaryHeap<_> = entries.iter().map(|near| Reverse(*near)).collect();
        let mut found: BinaryHeap<Near> = entries
            .iter()
            .filter(|(_, node)| counts(*node))
            .copied()
            .collect();
        while found.len() > ef {
            found.pop();
        }
        // Whether a node at this distance can still change the result.
        let useful = |found: &BinaryHeap<Near>, distance| {
            found.len() < ef || found.peek().is_some_and(|worst| distance < worst.0)
        };
        while let Some(Reverse((distance, node))) = open.pop() {
            if found.len() >= ef && found.peek().is_some_and(|worst| distance > worst.0) {
                break;
            }
            for &next in self.nodes[node].links.get(layer).into_iter().flatten() {
                if !visited.insert(next) {
                    continue;
                }
                *seen += 1;
                let distance = self.distance(vector, next);
                if useful(&found, distance) {
                    open.push(Reverse((distance, next)));
                    if counts(next) {
                        found.push((distance, next));
                        if found.len() > ef {
                            found.pop();
                        }
                    }
                }
            }
        }
        found.into_sorted_vec()
    }

    /// Algorithm 4, with `keepPrunedConnections`: from candidates in the
    /// order of their distance, those that are nearer to the new node than to
    /// a node already chosen, so that the links lead in all directions and
    /// not only into the nearest cluster; then the nearest of the others.
    /// A chosen node in the same place as the new one is as far from all
    /// others as that; it stands only for nodes in this place.
    fn choose(&self, candidates: &[Near], count: usize) -> Vec<usize> {
        let mut chosen: Vec<(f64, usize)> = Vec::with_capacity(count);
        let mut others = Vec::new();
        for &(distance, node) in candidates {
            if chosen.len() == count {
                break;
            }
            let vector = &self.nodes[node].vector;
            let here = self.metric.is_same_place(distance.0);
            if chosen.iter().all(|&(at, other)| {
                if self.metric.is_same_place(at) {
                    !here
                } else {
                    distance < self.distance(vector, other)
                }
            }) {
                chosen.push((distance.0, node));
            } else {
                others.push(node);
            }
        }
        let free = count - chosen.len();
        let chosen = chosen.into_iter().map(|(_, node)| node);
        chosen.chain(others.into_iter().take(free)).collect()
    }

    /// The highest layer of a new node (section 4.1 of the paper), with the
    /// factor 1 / ln M that it recommends.
    fn draw_level(&mut self) -> usize {
        let uniform = 1.0 - self.rng.gen_f64();
        (-uniform.ln() / (self.max_connections as f64).ln()) as usize
    }

    /// Algorithm 1. Entities with equal vectors share a node: many of them
    /// would have links to each other only.
    fn link_in(&mut self, names: Vec<String>, vector: Embedding) {
        let level = self.draw_level();
        let mut layers = Vec::new();
        let mut top = 0;
        if let Some(entry) = self.entry {
            top = self.nodes[entry].links.len() - 1;
            let mut near = vec![(self.distance(&vector, entry), entry)];
            for layer in (level + 1..=top).rev() {
                near = self.search_layer(&vector, &near, 1, layer, false, &mut 0);
            }
            for layer in (0..=level.min(top)).rev() {
                let ef = self.ef_construction;
                near = self.search_layer(&vector, &near, ef, layer, false, &mut 0);
                layers.push((layer, near.clone()));
            }
            let equal = near
                .iter()
                .find(|(_, node)| self.nodes[*node].vector == vector);
            if let Some(&(_, node)) = equal {
                if self.nodes[node].names.is_empty() {
                    self.nameless -= 1;
                }
                self.names
                    .extend(names.iter().map(|name| (name.clone(), node)));
                self.nodes[node].names.extend(names);
                return;
            }
        }
        let new = self.nodes.len();
        self.names
            .extend(names.iter().map(|name| (name.clone(), new)));
        self.nodes.push(Node {
            names,
            vector,
            links: vec![Vec::new(); level + 1],
        });
        for (layer, near) in layers {
            let chosen = self.choose(&near, self.max_connections);
            for &other in &chosen {
                self.nodes[other].links[layer].push(new);
                self.shrink(other, layer);
            }
            self.nodes[new].links[layer] = chosen;
        }
        if self.entry.is_none() || level > top {
            self.entry = Some(new);
        }
    }

    /// Drops links of a node that has more than its layer allows.
    fn shrink(&mut self, node: usize, layer: usize) {
        let most = if layer == 0 {
            2 * self.max_connections
        } else {
            self.max_connections
        };
        let links = &self.nodes[node].links[layer];
        if links.len() > most {
            let vector = &self.nodes[node].vector;
            let mut near: Vec<Near> = links
                .iter()
                .map(|&other| (self.distance(vector, other), other))
                .collect();
            near.sort_unstable();
            self.nodes[node].links[layer] = self.choose(&near, most);
        }
    }

    /// Builds the index anew without its nameless nodes.
    fn rebuild(&mut self) {
        self.names.clear();
        self.nameless = 0;
        self.entry = None;
        for node in std::mem::take(&mut self.nodes) {
            if !node.names.is_empty() {
                self.link_in(node.names, node.vector);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::similarity::SimilarityIndex;

    fn random(rng: &mut SimRng, dimension: usize) -> Embedding {
        (0..dimension)
            .map(|_| rng.gen_normal(0.0, 1.0).unwrap())
            .collect()
    }

    /// How many of the true ten nearest neighbours are found, on average
    /// over 100 queries, and the greatest number of nodes a query looked at.
    fn recall(index: &HNSWIndex, exact: &SimilarityIndex, dimension: usize) -> (f64, usize) {
        let mut rng = SimRng::seed_from_u64(99);
        let (mut hits, mut most) = (0, 0);
        for _ in 0..100 {
            let query = random(&mut rng, dimension);
            let truth: HashSet<_> = exact.query(&query, 10).into_iter().map(|r| r.0).collect();
            let found = index.query(&query, 10);
            assert!(found.windows(2).all(|pair| pair[0].1 >= pair[1].1));
            hits += found
                .iter()
                .filter(|(name, _)| truth.contains(name))
                .count();
            most = most.max(index.search(&query, 10).1);
        }
        (hits as f64 / 1000.0, most)
    }

    #[test]
    fn ten_thousand_vectors_are_searched_well_and_partly() {
        let metric = SimilarityMetric::Euclidean;
        let mut rng = SimRng::seed_from_u64(1);
        let mut index = HNSWIndex::new(12, metric).with_ef_construction(80);
        let mut exact = SimilarityIndex::new(metric);
        for i in 0..10_000 {
            let vector = random(&mut rng, 8);
            index.insert(i.to_string(), vector.clone()).unwrap();
            exact.add(i.to_string(), vector);
        }
        let (recall, most) = recall(&index, &exact, 8);
        assert!(recall > 0.95, "recall {recall}");
        assert!(most < 2_000, "a query looked at {most} of 10000 nodes");

        // Section 4.1: the share of nodes in layer l and above is M^-l.
        let share = |layer| {
            let nodes = index.nodes.iter().filter(|n| n.links.len() > layer);
            nodes.count() as f64 / 10_000.0
        };
        assert!((share(1) - 1.0 / 12.0).abs() < 0.015, "{}", share(1));
        assert!((share(2) - 1.0 / 144.0).abs() < 0.004, "{}", share(2));
        for (id, node) in index.nodes.iter().enumerate() {
            for (layer, links) in node.links.iter().enumerate() {
                assert!(links.len() <= if layer == 0 { 24 } else { 12 });
                assert!(
                    links
                        .iter()
                        .all(|&n| n != id && index.nodes[n].links.len() > layer)
                );
            }
        }
    }

    #[test]
    fn every_metric_is_searched() {
        for metric in [
            SimilarityMetric::Cosine,
            SimilarityMetric::Euclidean,
            SimilarityMetric::Manhattan,
        ] {
            let mut rng = SimRng::seed_from_u64(2);
            let mut index = HNSWIndex::new(8, metric).with_ef_construction(60);
            let mut exact = SimilarityIndex::new(metric);
            for i in 0..1_000 {
                let vector = random(&mut rng, 6);
                index.insert(i.to_string(), vector.clone()).unwrap();
                exact.add(i.to_string(), vector);
            }
            let (recall, _) = recall(&index, &exact, 6);
            assert!(recall > 0.95, "{metric:?}: recall {recall}");
        }
    }

    #[test]
    fn separate_clusters_stay_connected() {
        let mut index = HNSWIndex::new(4, SimilarityMetric::Euclidean).with_ef_search(5);
        for cluster in 0..5 {
            for i in 0..60 {
                let vector = vec![f64::from(cluster) * 1e4 + f64::from(i), 0.0];
                index.insert(format!("{cluster}-{i}"), vector).unwrap();
            }
        }
        for cluster in 0..5 {
            let found = index.query(&vec![f64::from(cluster) * 1e4 + 30.2, 0.0], 3);
            let names: Vec<_> = found.iter().map(|(name, _)| name.clone()).collect();
            let expected = [30, 31, 29].map(|i| format!("{cluster}-{i}"));
            assert_eq!(names, expected);
        }
    }

    #[test]
    fn equal_vectors_do_not_hide_others() {
        let mut index = HNSWIndex::new(4, SimilarityMetric::Euclidean).with_ef_search(8);
        for i in 0..300 {
            index.insert(format!("same{i}"), vec![0.0, 0.0]).unwrap();
        }
        index.insert("other", vec![5.0, 0.0]).unwrap();
        let found = index.query(&vec![5.0, 0.0], 2);
        assert_eq!(found[0], ("other".to_string(), 0.0));
        assert_eq!(found[1].1, -5.0);
        assert_eq!(index.query(&vec![0.0, 0.0], 301).len(), 301);
        assert_eq!(index.query(&vec![0.0, 0.0], 40).len(), 40);
        for i in 0..300 {
            index.insert(format!("same{i}"), vec![1.0, 0.0]).unwrap();
        }
        assert_eq!((index.size(), index.nodes.len()), (301, 3));

        // Of the same direction, but not equal.
        let mut index = HNSWIndex::new(4, SimilarityMetric::Cosine).with_ef_search(8);
        for i in 1..300 {
            let length = f64::from(i) / 7.0;
            index
                .insert(format!("same{i}"), vec![length, length * 0.3])
                .unwrap();
        }
        index.insert("other", vec![0.0, 1.0]).unwrap();
        assert_eq!(index.query(&vec![0.0, 3.0], 1)[0].0, "other");
    }

    #[test]
    fn an_entity_moves_to_its_new_vector() {
        let mut index = HNSWIndex::new(4, SimilarityMetric::Euclidean).with_ef_search(4);
        let place = |i: u32, round: u32| vec![f64::from((i * 37 + round * 11) % 200), 0.0];
        for round in 0..4 {
            for i in 0..200 {
                index.insert(i.to_string(), place(i, round)).unwrap();
                assert!(index.nameless <= index.nodes.len() / 2);
            }
            assert_eq!(index.size(), 200);
            for i in 0..200 {
                let found = index.query(&place(i, round), 1);
                assert_eq!(found, [(i.to_string(), 0.0)], "round {round}");
            }
        }
        // The only entity of an index can move as well.
        let mut index = HNSWIndex::new(4, SimilarityMetric::Cosine);
        index.insert("a", vec![1.0, 0.0]).unwrap();
        index.insert("a", vec![0.0, 1.0]).unwrap();
        assert_eq!(index.query(&vec![0.0, 2.0], 5), [("a".to_string(), 1.0)]);
    }

    #[test]
    fn vectors_that_do_not_fit_are_refused() {
        let mut index = HNSWIndex::new(0, SimilarityMetric::Euclidean);
        assert!(index.query(&vec![1.0], 3).is_empty());
        for bad in [f64::NAN, f64::INFINITY, 1e200] {
            assert!(index.insert("bad", vec![bad, 0.0]).is_err());
        }
        index.insert("a", vec![1.0, 0.0]).unwrap();
        assert!(index.insert("a", vec![1.0]).is_err());
        #[allow(deprecated)]
        index.add("b".to_string(), vec![1.0]);
        assert_eq!(index.size(), 1);
        assert_eq!(index.query(&vec![1.0, 0.0], 3).len(), 1);
        assert!(index.query(&vec![1.0], 3).is_empty());
        assert!(index.query(&vec![f64::NAN, 0.0], 3).is_empty());
        assert!(index.query(&vec![1.0, 0.0], 0).is_empty());
    }

    #[test]
    fn the_same_seed_gives_the_same_index() {
        let build = |seed| {
            let mut rng = SimRng::seed_from_u64(3);
            let mut index = HNSWIndex::new(4, SimilarityMetric::Cosine).with_seed(seed);
            for i in 0..200 {
                index.insert(i.to_string(), random(&mut rng, 3)).unwrap();
            }
            let links = index.nodes.into_iter().map(|node| node.links);
            links.collect::<Vec<_>>()
        };
        assert_eq!(build(7), build(7));
        assert_ne!(build(7), build(8));
    }
}
