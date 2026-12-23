//! Exact inference in a Bayesian network by variable elimination.
//!
//! Variable elimination (Zhang and Poole 1994; Dechter 1996; Koller and
//! Friedman, *Probabilistic Graphical Models*, 2009, ch. 9) computes
//! `P(target = true | evidence)` exactly:
//!
//! 1. only the **ancestors** of the target and of the evidence variables
//!    matter (the other nodes are barren and sum out to 1), so the work is
//!    restricted to them;
//! 2. every node becomes a **factor** over itself and its parents holding
//!    `P(node | parents)`; evidence **restricts** the factors that mention
//!    an observed variable;
//! 3. the remaining variables are **eliminated** one by one (multiply the
//!    factors that mention it, sum it out), choosing at each step the
//!    variable whose product factor is smallest (the min-size heuristic;
//!    ties by node order, so the result is reproducible);
//! 4. the last factor is over the target; normalising it gives the
//!    posterior. If the evidence has probability zero there is no
//!    conditional probability and the answer is an error.
//!
//! A table row the query needs but the network lacks makes the answer
//! undefined ([`NetworkError::MissingCptRow`]); rows the evidence rules
//! out are never needed, so a partially specified table can still answer
//! queries that observe all the parents.

use super::{BayesianNetwork, NetworkError};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// The most parents a node may have (its table has 2^k rows).
pub const MAX_PARENTS: usize = 16;

/// The most variables a product factor may range over during elimination
/// (a table of 2^22 numbers).
pub const MAX_FACTOR_VARIABLES: usize = 22;

/// The part of a network a query needs, in topological order.
#[derive(Debug, Clone)]
pub(crate) struct Plan {
    /// Node ids, parents before children (ties by id).
    pub(crate) ids: Vec<String>,
    /// Positions of the parents of each node, in table order.
    pub(crate) parents: Vec<Vec<usize>>,
    /// `P(node = true | parents)` per node and parent configuration; bit
    /// `m` of the configuration index is the state of parent `m`. `NaN`
    /// marks a missing row. A root has one entry: its prior.
    pub(crate) tables: Vec<Vec<f64>>,
}

impl Plan {
    pub(crate) fn position(&self, id: &str) -> Option<usize> {
        self.ids.iter().position(|i| i == id)
    }

    /// The error for a missing row of node `i`.
    pub(crate) fn missing_row(&self, i: usize, config: usize) -> NetworkError {
        let row: Vec<bool> = (0..self.parents[i].len())
            .map(|m| (config >> m) & 1 == 1)
            .collect();
        NetworkError::MissingCptRow {
            node: self.ids[i].clone(),
            parents: self.parents[i]
                .iter()
                .map(|p| self.ids[*p].clone())
                .collect(),
            row,
        }
    }
}

/// Evidence resolved against a plan.
pub(crate) fn resolve_evidence<S: AsRef<str>>(
    plan: &Plan,
    evidence: &[(S, bool)],
) -> Result<Vec<(usize, bool)>, NetworkError> {
    let mut resolved: BTreeMap<usize, bool> = BTreeMap::new();
    for (id, value) in evidence {
        let id = id.as_ref();
        let position = plan
            .position(id)
            .ok_or_else(|| NetworkError::UnknownNode(id.to_string()))?;
        if let Some(previous) = resolved.insert(position, *value)
            && previous != *value
        {
            return Err(NetworkError::ConflictingEvidence(id.to_string()));
        }
    }
    Ok(resolved.into_iter().collect())
}

impl BayesianNetwork {
    /// The plan for the ancestors of `roots`.
    pub(crate) fn plan(&self, roots: &[&str]) -> Result<Plan, NetworkError> {
        // Ancestors, with every parent checked.
        let mut relevant: BTreeSet<&str> = BTreeSet::new();
        let mut stack: Vec<&str> = Vec::new();
        for root in roots {
            let node = self
                .nodes
                .get_key_value(*root)
                .ok_or_else(|| NetworkError::UnknownNode((*root).to_string()))?;
            stack.push(node.0.as_str());
        }
        while let Some(id) = stack.pop() {
            if !relevant.insert(id) {
                continue;
            }
            let node = self
                .nodes
                .get(id)
                .ok_or_else(|| NetworkError::UnknownNode(id.to_string()))?;
            for parent in &node.parents {
                let parent_node = self
                    .nodes
                    .get_key_value(parent.as_str())
                    .ok_or_else(|| NetworkError::UnknownNode(parent.clone()))?;
                stack.push(parent_node.0.as_str());
            }
        }

        // Topological order (Kahn), ties by id.
        let mut remaining_parents: BTreeMap<&str, usize> = BTreeMap::new();
        for id in &relevant {
            let node = self
                .nodes
                .get(*id)
                .ok_or_else(|| NetworkError::UnknownNode((*id).to_string()))?;
            let mut distinct: BTreeSet<&str> = BTreeSet::new();
            for parent in &node.parents {
                if !distinct.insert(parent.as_str()) {
                    return Err(NetworkError::DuplicateParent {
                        node: (*id).to_string(),
                        parent: parent.clone(),
                    });
                }
            }
            remaining_parents.insert(id, node.parents.len());
        }
        let mut ready: BTreeSet<&str> = remaining_parents
            .iter()
            .filter(|(_, n)| **n == 0)
            .map(|(id, _)| *id)
            .collect();
        let mut order: Vec<&str> = Vec::with_capacity(relevant.len());
        while let Some(next) = ready.pop_first() {
            order.push(next);
            for id in &relevant {
                let Some(node) = self.nodes.get(*id) else {
                    continue;
                };
                if node.parents.iter().any(|p| p == next)
                    && let Some(count) = remaining_parents.get_mut(id)
                {
                    *count -= 1;
                    if *count == 0 {
                        ready.insert(id);
                    }
                }
            }
        }
        if order.len() != relevant.len() {
            let stuck = remaining_parents
                .iter()
                .find(|(_, n)| **n > 0)
                .map(|(id, _)| (*id).to_string())
                .unwrap_or_default();
            return Err(NetworkError::Cycle(stuck));
        }

        let index: HashMap<&str, usize> =
            order.iter().enumerate().map(|(i, id)| (*id, i)).collect();
        let mut parents = Vec::with_capacity(order.len());
        let mut tables = Vec::with_capacity(order.len());
        for id in &order {
            let node = self
                .nodes
                .get(*id)
                .ok_or_else(|| NetworkError::UnknownNode((*id).to_string()))?;
            let positions: Vec<usize> = node
                .parents
                .iter()
                .filter_map(|p| index.get(p.as_str()).copied())
                .collect();
            let k = positions.len();
            if k > MAX_PARENTS {
                return Err(NetworkError::TooManyParents {
                    node: (*id).to_string(),
                    count: k,
                    max: MAX_PARENTS,
                });
            }
            let table = if k == 0 {
                if self.unspecified_priors.contains(*id) {
                    return Err(NetworkError::MissingPrior((*id).to_string()));
                }
                if !(0.0..=1.0).contains(&node.prior) {
                    return Err(NetworkError::InvalidProbability {
                        context: format!("prior of {id}"),
                        value: node.prior,
                    });
                }
                vec![node.prior]
            } else {
                for (row, p) in &node.cpt {
                    if row.len() != k {
                        return Err(NetworkError::InvalidCpt {
                            node: (*id).to_string(),
                            message: format!("a row has {} entries for {k} parents", row.len()),
                        });
                    }
                    if !(0.0..=1.0).contains(p) {
                        return Err(NetworkError::InvalidProbability {
                            context: format!("CPT of {id}"),
                            value: *p,
                        });
                    }
                }
                (0..1usize << k)
                    .map(|config| {
                        let row: Vec<bool> = (0..k).map(|m| (config >> m) & 1 == 1).collect();
                        node.cpt.get(&row).copied().unwrap_or(f64::NAN)
                    })
                    .collect()
            };
            parents.push(positions);
            tables.push(table);
        }
        Ok(Plan {
            ids: order.iter().map(|s| (*s).to_string()).collect(),
            parents,
            tables,
        })
    }

    /// The exact posterior probability `P(node_id = true | evidence)`.
    ///
    /// Observed values are the evidence; nodes that are not observed are
    /// summed out, with the priors of the roots and the conditional
    /// probability tables of the others (variable elimination, see the
    /// module documentation of `inference`). Observing the target gives
    /// 1 or 0.
    ///
    /// # Errors
    ///
    /// [`NetworkError`]: an unknown node, contradictory evidence, evidence
    /// of probability zero, a cycle, a root without a prior, a table row
    /// the query needs but the network lacks, or a problem whose largest
    /// intermediate table would exceed [`MAX_FACTOR_VARIABLES`]
    /// variables (use [`BayesianNetwork::likelihood_weighting`] then).
    ///
    /// ```
    /// use legalis_core::probabilistic::BayesianNetwork;
    ///
    /// // Rain and Sprinkler cause Wet grass (Russell and Norvig).
    /// let mut net = BayesianNetwork::new();
    /// net.add_node("rain", 0.2);
    /// net.add_node("sprinkler", 0.1);
    /// net.set_cpt(
    ///     "wet",
    ///     &["rain", "sprinkler"],
    ///     &[
    ///         (vec![true, true], 0.99),
    ///         (vec![true, false], 0.8),
    ///         (vec![false, true], 0.9),
    ///         (vec![false, false], 0.0),
    ///     ],
    /// )?;
    /// let p = net.try_query("rain", &[("wet", true)])?;
    /// assert!((p - 0.694_656_488_549_618_6).abs() < 1e-12);
    /// # Ok::<(), legalis_core::probabilistic::NetworkError>(())
    /// ```
    pub fn try_query<S: AsRef<str>>(
        &self,
        node_id: &str,
        evidence: &[(S, bool)],
    ) -> Result<f64, NetworkError> {
        let mut roots: Vec<&str> = vec![node_id];
        roots.extend(evidence.iter().map(|(id, _)| id.as_ref()));
        let plan = self.plan(&roots)?;
        let observed = resolve_evidence(&plan, evidence)?;
        let target = plan
            .position(node_id)
            .ok_or_else(|| NetworkError::UnknownNode(node_id.to_string()))?;
        posterior(&plan, target, &observed)
    }
}

/// A table over boolean variables. `vars` is sorted; bit `j` of a table
/// index is the value of `vars[j]`.
#[derive(Debug, Clone)]
struct Factor {
    vars: Vec<usize>,
    table: Vec<f64>,
}

impl Factor {
    fn position(&self, var: usize) -> Option<usize> {
        self.vars.iter().position(|v| *v == var)
    }

    fn restrict(&self, var: usize, value: bool) -> Factor {
        let Some(pos) = self.position(var) else {
            return self.clone();
        };
        let vars: Vec<usize> = self.vars.iter().copied().filter(|v| *v != var).collect();
        let mut table = Vec::with_capacity(1 << vars.len());
        for index in 0..1usize << vars.len() {
            let low = index & ((1 << pos) - 1);
            let high = (index >> pos) << (pos + 1);
            let full = low | high | (usize::from(value) << pos);
            table.push(self.table[full]);
        }
        Factor { vars, table }
    }

    fn sum_out(&self, var: usize) -> Factor {
        let Some(pos) = self.position(var) else {
            return self.clone();
        };
        let vars: Vec<usize> = self.vars.iter().copied().filter(|v| *v != var).collect();
        let mut table = Vec::with_capacity(1 << vars.len());
        for index in 0..1usize << vars.len() {
            let low = index & ((1 << pos) - 1);
            let high = (index >> pos) << (pos + 1);
            table.push(self.table[low | high] + self.table[low | high | (1 << pos)]);
        }
        Factor { vars, table }
    }

    fn multiply(&self, other: &Factor) -> Factor {
        let mut vars: Vec<usize> = self.vars.iter().chain(&other.vars).copied().collect();
        vars.sort_unstable();
        vars.dedup();
        let mut table = Vec::with_capacity(1 << vars.len());
        for index in 0..1usize << vars.len() {
            let project = |factor: &Factor| -> usize {
                let mut at = 0usize;
                for (bit, var) in factor.vars.iter().enumerate() {
                    if let Some(p) = vars.iter().position(|v| v == var) {
                        at |= ((index >> p) & 1) << bit;
                    }
                }
                at
            };
            table.push(self.table[project(self)] * other.table[project(other)]);
        }
        Factor { vars, table }
    }
}

/// `P(node | parents)` as a factor.
fn node_factor(plan: &Plan, i: usize) -> Factor {
    let mut vars: Vec<usize> = plan.parents[i].clone();
    vars.push(i);
    vars.sort_unstable();
    let pos_of = |v: usize| vars.iter().position(|x| *x == v).unwrap_or(0);
    let node_bit = pos_of(i);
    let parent_bits: Vec<usize> = plan.parents[i].iter().map(|p| pos_of(*p)).collect();
    let mut table = Vec::with_capacity(1 << vars.len());
    for index in 0..1usize << vars.len() {
        let config = parent_bits
            .iter()
            .enumerate()
            .fold(0usize, |acc, (m, bit)| acc | (((index >> bit) & 1) << m));
        let p_true = plan.tables[i][config];
        table.push(if (index >> node_bit) & 1 == 1 {
            p_true
        } else {
            1.0 - p_true
        });
    }
    Factor { vars, table }
}

/// Which node and configuration is the first with a missing row among the
/// nodes of the plan (for the error message when the answer is `NaN`).
fn first_missing(plan: &Plan) -> Option<NetworkError> {
    for i in 0..plan.ids.len() {
        if let Some(config) = plan.tables[i].iter().position(|p| p.is_nan()) {
            return Some(plan.missing_row(i, config));
        }
    }
    None
}

fn posterior(plan: &Plan, target: usize, observed: &[(usize, bool)]) -> Result<f64, NetworkError> {
    let mut factors: Vec<Factor> = (0..plan.ids.len()).map(|i| node_factor(plan, i)).collect();
    for (var, value) in observed {
        factors = factors
            .into_iter()
            .map(|f| f.restrict(*var, *value))
            .collect();
    }
    let observed_vars: BTreeSet<usize> = observed.iter().map(|(v, _)| *v).collect();
    let mut to_eliminate: BTreeSet<usize> = (0..plan.ids.len())
        .filter(|v| *v != target && !observed_vars.contains(v))
        .collect();

    while !to_eliminate.is_empty() {
        // The variable whose product factor is smallest.
        let mut best: Option<(usize, usize)> = None; // (scope size, var)
        for &var in &to_eliminate {
            let mut scope: BTreeSet<usize> = BTreeSet::new();
            for f in factors.iter().filter(|f| f.vars.contains(&var)) {
                scope.extend(f.vars.iter().copied());
            }
            let size = scope.len();
            if best.is_none_or(|(b, _)| size < b) {
                best = Some((size, var));
            }
        }
        let Some((size, var)) = best else { break };
        if size > MAX_FACTOR_VARIABLES {
            return Err(NetworkError::TooLarge {
                width: size,
                limit: MAX_FACTOR_VARIABLES,
            });
        }
        to_eliminate.remove(&var);
        let (touching, rest): (Vec<Factor>, Vec<Factor>) =
            factors.into_iter().partition(|f| f.vars.contains(&var));
        factors = rest;
        let mut product: Option<Factor> = None;
        for f in touching {
            product = Some(match product {
                Some(p) => p.multiply(&f),
                None => f,
            });
        }
        if let Some(p) = product {
            factors.push(p.sum_out(var));
        }
    }

    let mut result: Option<Factor> = None;
    for f in factors {
        result = Some(match result {
            Some(r) => r.multiply(&f),
            None => f,
        });
    }
    let Some(result) = result else {
        return Err(NetworkError::UnknownNode(plan.ids[target].clone()));
    };
    if result.table.iter().any(|x| x.is_nan()) {
        return Err(first_missing(plan).unwrap_or(NetworkError::ImpossibleEvidence));
    }
    if let Some((_, value)) = observed.iter().find(|(v, _)| *v == target) {
        // The target is observed: result is the scalar P(evidence).
        let evidence_probability = result.table.first().copied().unwrap_or(0.0);
        return if evidence_probability > 0.0 {
            Ok(f64::from(u8::from(*value)))
        } else {
            Err(NetworkError::ImpossibleEvidence)
        };
    }
    let (p_false, p_true) = match result.table.as_slice() {
        [f, t] => (*f, *t),
        _ => return Err(NetworkError::ImpossibleEvidence),
    };
    let z = p_false + p_true;
    if z > 0.0 {
        Ok(p_true / z)
    } else {
        Err(NetworkError::ImpossibleEvidence)
    }
}
