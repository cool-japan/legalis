//! Matching entities of different modalities: the assignment problem, solved
//! by the Hungarian method (H. Kuhn, "The Hungarian method for the assignment
//! problem", 1955) with potentials, in `O(n^2 m)`.

use super::{EntityAlignment, Modality, MultiModalEntity};

/// For every row the column it is assigned to, such that the sum of the
/// weights is the largest possible. Rows must not outnumber the columns.
fn assign(weights: &[Vec<f64>], columns: usize) -> Vec<Option<usize>> {
    let rows = weights.len();
    // Index 0 stands for "none"; row and column potentials u and v.
    let mut u = vec![0.0; rows + 1];
    let mut v = vec![0.0; columns + 1];
    let mut row_of = vec![0usize; columns + 1];
    let mut way = vec![0usize; columns + 1];
    for row in 1..=rows {
        row_of[0] = row;
        let mut column = 0;
        let mut least = vec![f64::INFINITY; columns + 1];
        let mut used = vec![false; columns + 1];
        loop {
            used[column] = true;
            let current = row_of[column];
            let (mut delta, mut next) = (f64::INFINITY, 0);
            for j in (1..=columns).filter(|j| !used[*j]) {
                let reduced = -weights[current - 1][j - 1] - u[current] - v[j];
                if reduced < least[j] {
                    least[j] = reduced;
                    way[j] = column;
                }
                if least[j] < delta {
                    delta = least[j];
                    next = j;
                }
            }
            if next == 0 {
                return vec![None; rows];
            }
            for j in 0..=columns {
                if used[j] {
                    u[row_of[j]] += delta;
                    v[j] -= delta;
                } else {
                    least[j] -= delta;
                }
            }
            column = next;
            if row_of[column] == 0 {
                break;
            }
        }
        while column != 0 {
            let previous = way[column];
            row_of[column] = row_of[previous];
            column = previous;
        }
    }
    let mut assigned = vec![None; rows];
    for j in 1..=columns {
        if row_of[j] != 0 {
            assigned[row_of[j] - 1] = Some(j - 1);
        }
    }
    assigned
}

/// The best matching of two sets of entities, as pairs of their numbers with
/// the similarity. Pairs below the threshold are never matched.
fn matching(
    entities: &[&MultiModalEntity],
    left: &[usize],
    right: &[usize],
    threshold: f64,
) -> Vec<(f64, usize, usize)> {
    let (rows, columns) = if left.len() <= right.len() {
        (left, right)
    } else {
        (right, left)
    };
    let weights: Vec<Vec<f64>> = rows
        .iter()
        .map(|&a| {
            columns
                .iter()
                .map(|&b| {
                    let s = crate::labels::similarity(&entities[a].label, &entities[b].label);
                    if s >= threshold { s } else { 0.0 }
                })
                .collect()
        })
        .collect();
    assign(&weights, columns.len())
        .into_iter()
        .enumerate()
        .filter_map(|(row, column)| {
            let column = column?;
            let weight = weights[row][column];
            (weight > 0.0).then(|| (weight, rows[row], columns[column]))
        })
        .collect()
}

fn modalities(entity: &MultiModalEntity) -> Vec<Modality> {
    let mut found: Vec<Modality> = Vec::new();
    for reference in &entity.modality_refs {
        if !found.contains(&reference.modality) {
            found.push(reference.modality.clone());
        }
    }
    found
}

struct Group {
    members: Vec<usize>,
    modalities: Vec<Modality>,
    similarity: f64,
}

/// The alignments among the entities of one type.
pub(super) fn align_one_type(
    entities: &[MultiModalEntity],
    threshold: f64,
) -> Vec<EntityAlignment> {
    let mut entities: Vec<&MultiModalEntity> = entities.iter().collect();
    entities.sort_by(|a, b| (&a.id, &a.label).cmp(&(&b.id, &b.label)));

    let mut all: Vec<Modality> = Vec::new();
    for entity in &entities {
        for modality in modalities(entity) {
            if !all.contains(&modality) {
                all.push(modality);
            }
        }
    }
    all.sort_by_key(|m| format!("{m:?}"));
    let has: Vec<Vec<Modality>> = entities.iter().map(|e| modalities(e)).collect();

    let mut matches = Vec::new();
    for (i, first) in all.iter().enumerate() {
        for second in &all[i + 1..] {
            let side = |with: &Modality, without: &Modality| -> Vec<usize> {
                (0..entities.len())
                    .filter(|&e| has[e].contains(with) && !has[e].contains(without))
                    .collect()
            };
            matches.extend(matching(
                &entities,
                &side(first, second),
                &side(second, first),
                threshold,
            ));
        }
    }
    matches.sort_by(|a, b| b.0.total_cmp(&a.0).then((a.1, a.2).cmp(&(b.1, b.2))));

    let mut groups: Vec<Option<Group>> = has
        .iter()
        .enumerate()
        .map(|(e, modalities)| {
            Some(Group {
                members: vec![e],
                modalities: modalities.clone(),
                similarity: 1.0,
            })
        })
        .collect();
    let mut group_of: Vec<usize> = (0..entities.len()).collect();
    for (similarity, a, b) in matches {
        let (a, b) = (group_of[a], group_of[b]);
        if a == b {
            continue;
        }
        let (Some(first), Some(second)) = (&groups[a], &groups[b]) else {
            continue;
        };
        if first
            .modalities
            .iter()
            .any(|m| second.modalities.contains(m))
        {
            continue;
        }
        let Some(second) = groups[b].take() else {
            continue;
        };
        if let Some(first) = groups[a].as_mut() {
            for &member in &second.members {
                group_of[member] = a;
            }
            first.members.extend(second.members);
            first.modalities.extend(second.modalities);
            first.similarity = first.similarity.min(second.similarity).min(similarity);
        }
    }

    let mut alignments: Vec<EntityAlignment> = groups
        .into_iter()
        .flatten()
        .filter_map(|mut group| {
            group.members.sort_unstable();
            let references: Vec<_> = group
                .members
                .iter()
                .flat_map(|&e| entities[e].modality_refs.clone())
                .collect();
            if group.modalities.len() < 2 {
                return None;
            }
            // One entity that was added with its references keeps them as
            // they are.
            let joined = group.members.len() > 1;
            let first = entities[*group.members.first()?];
            let confidence = group
                .members
                .iter()
                .map(|&e| entities[e].confidence)
                .fold(group.similarity, |a, b| if joined { a.min(b) } else { b });
            Some(EntityAlignment {
                entity_id: first.id.clone(),
                entity_label: first.label.clone(),
                aligned_modalities: references.iter().map(|r| r.modality.clone()).collect(),
                confidence,
                references,
            })
        })
        .collect();
    alignments.sort_by(|a, b| a.entity_id.cmp(&b.entity_id));
    alignments
}

#[cfg(test)]
mod tests {
    use super::*;
    use legalis_core::sim_rng::SimRng;

    /// The best total by trying every assignment.
    fn exhaustive(weights: &[Vec<f64>], row: usize, used: &mut [bool]) -> f64 {
        if row == weights.len() {
            return 0.0;
        }
        let mut best = f64::NEG_INFINITY;
        for j in 0..used.len() {
            if !used[j] {
                used[j] = true;
                best = best.max(weights[row][j] + exhaustive(weights, row + 1, used));
                used[j] = false;
            }
        }
        best
    }

    #[test]
    fn the_assignment_is_the_best_one() {
        let mut rng = SimRng::seed_from_u64(7);
        for _ in 0..300 {
            let rows = 1 + rng.gen_index(5).unwrap_or(0);
            let columns = rows + rng.gen_index(3).unwrap_or(0);
            let weights: Vec<Vec<f64>> = (0..rows)
                .map(|_| {
                    (0..columns)
                        .map(|_| (rng.gen_f64() * 4.0).floor() / 4.0)
                        .collect()
                })
                .collect();
            let assigned = assign(&weights, columns);
            let mut used = vec![false; columns];
            let mut total = 0.0;
            for (row, column) in assigned.iter().enumerate() {
                let column = column.expect("assigned");
                assert!(!used[column]);
                used[column] = true;
                total += weights[row][column];
            }
            let best = exhaustive(&weights, 0, &mut vec![false; columns]);
            assert!((total - best).abs() < 1e-9, "{weights:?}: {total} {best}");
        }
    }
}
