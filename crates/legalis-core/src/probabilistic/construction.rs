//! Checked construction of Bayesian networks: complete conditional
//! probability tables and noisy-OR gates.

use super::inference::MAX_PARENTS;
use super::{BayesianNetwork, BayesianNode, NetworkError};
use std::collections::{BTreeSet, HashMap};

fn check_probability(context: impl Into<String>, value: f64) -> Result<(), NetworkError> {
    if (0.0..=1.0).contains(&value) {
        Ok(())
    } else {
        Err(NetworkError::InvalidProbability {
            context: context.into(),
            value,
        })
    }
}

impl BayesianNode {
    /// A root node with a prior probability.
    ///
    /// # Errors
    ///
    /// [`NetworkError::InvalidProbability`] when `prior` is not in `[0, 1]`
    /// (including `NaN`).
    pub fn try_new(id: impl Into<String>, prior: f64) -> Result<Self, NetworkError> {
        let id = id.into();
        check_probability(format!("prior of {id}"), prior)?;
        Ok(Self {
            id,
            prior,
            parents: Vec::new(),
            cpt: HashMap::new(),
        })
    }

    /// `P(node = true | parents)`: the table row for the states of the
    /// parents. `parent_states` must give a state for every parent; the
    /// table must have the row.
    ///
    /// # Errors
    ///
    /// [`NetworkError::UnknownNode`] when a parent has no state,
    /// [`NetworkError::MissingCptRow`] when the table lacks the row.
    pub fn try_probability(&self, parent_states: &[(String, bool)]) -> Result<f64, NetworkError> {
        if self.parents.is_empty() {
            return check_probability(format!("prior of {}", self.id), self.prior)
                .map(|()| self.prior);
        }
        let mut row = Vec::with_capacity(self.parents.len());
        for parent in &self.parents {
            let state = parent_states
                .iter()
                .find(|(id, _)| id == parent)
                .map(|(_, state)| *state)
                .ok_or_else(|| NetworkError::UnknownNode(parent.clone()))?;
            row.push(state);
        }
        self.cpt
            .get(&row)
            .copied()
            .ok_or_else(|| NetworkError::MissingCptRow {
                node: self.id.clone(),
                parents: self.parents.clone(),
                row,
            })
    }

    /// Sets one row of the table. The node must already have its parents
    /// (see [`BayesianNode::add_parent`]).
    ///
    /// # Errors
    ///
    /// [`NetworkError::InvalidProbability`] or
    /// [`NetworkError::InvalidCpt`] when the row does not have one state per
    /// parent.
    pub fn try_set_conditional_probability(
        &mut self,
        parent_states: Vec<bool>,
        probability: f64,
    ) -> Result<(), NetworkError> {
        check_probability(format!("CPT of {}", self.id), probability)?;
        if parent_states.len() != self.parents.len() {
            return Err(NetworkError::InvalidCpt {
                node: self.id.clone(),
                message: format!(
                    "a row has {} states for {} parents",
                    parent_states.len(),
                    self.parents.len()
                ),
            });
        }
        self.cpt.insert(parent_states, probability);
        Ok(())
    }
}

impl BayesianNetwork {
    /// Adds a root node with a prior, replacing a node of the same id.
    ///
    /// # Errors
    ///
    /// [`NetworkError::InvalidProbability`] when `prior` is not in `[0, 1]`.
    pub fn try_add_node(&mut self, id: impl Into<String>, prior: f64) -> Result<(), NetworkError> {
        let node = BayesianNode::try_new(id, prior)?;
        self.unspecified_priors.remove(&node.id);
        self.nodes.insert(node.id.clone(), node);
        Ok(())
    }

    /// Sets the prior of an existing node, keeping its parents and table.
    ///
    /// # Errors
    ///
    /// [`NetworkError::UnknownNode`], [`NetworkError::InvalidProbability`].
    pub fn set_prior(&mut self, id: &str, prior: f64) -> Result<(), NetworkError> {
        check_probability(format!("prior of {id}"), prior)?;
        let node = self
            .nodes
            .get_mut(id)
            .ok_or_else(|| NetworkError::UnknownNode(id.to_string()))?;
        node.prior = prior;
        self.unspecified_priors.remove(id);
        Ok(())
    }

    /// Defines a node by its parents and a **complete** conditional
    /// probability table: one row `(states of the parents, P(node = true))`
    /// for each of the 2^k assignments of the `k` parents, in any order.
    /// The parents must already be in the network. If the node exists it
    /// is redefined; otherwise it is created. The prior of a node with
    /// parents is not used (it is stored as 0).
    ///
    /// # Errors
    ///
    /// [`NetworkError`]: unknown parent, a parent listed twice, more than
    /// [`MAX_PARENTS`] parents, a row of the wrong length or repeated, a
    /// probability outside `[0, 1]`, a missing row, or a parent relation
    /// that would make the network cyclic. Nothing changes on error.
    pub fn set_cpt(
        &mut self,
        node_id: impl Into<String>,
        parent_ids: &[&str],
        rows: &[(Vec<bool>, f64)],
    ) -> Result<(), NetworkError> {
        let node_id = node_id.into();
        let k = parent_ids.len();
        if k > MAX_PARENTS {
            return Err(NetworkError::TooManyParents {
                node: node_id,
                count: k,
                max: MAX_PARENTS,
            });
        }
        let mut seen: BTreeSet<&str> = BTreeSet::new();
        for parent in parent_ids {
            if !self.nodes.contains_key(*parent) {
                return Err(NetworkError::UnknownNode((*parent).to_string()));
            }
            if !seen.insert(parent) {
                return Err(NetworkError::DuplicateParent {
                    node: node_id,
                    parent: (*parent).to_string(),
                });
            }
        }
        let mut cpt: HashMap<Vec<bool>, f64> = HashMap::with_capacity(rows.len());
        for (states, probability) in rows {
            check_probability(format!("CPT of {node_id}"), *probability)?;
            if states.len() != k {
                return Err(NetworkError::InvalidCpt {
                    node: node_id,
                    message: format!("a row has {} states for {k} parents", states.len()),
                });
            }
            if cpt.insert(states.clone(), *probability).is_some() {
                return Err(NetworkError::InvalidCpt {
                    node: node_id,
                    message: format!("row {states:?} is given twice"),
                });
            }
        }
        for config in 0..1usize << k {
            let row: Vec<bool> = (0..k).map(|m| (config >> m) & 1 == 1).collect();
            if !cpt.contains_key(&row) {
                return Err(NetworkError::MissingCptRow {
                    node: node_id,
                    parents: parent_ids.iter().map(|p| (*p).to_string()).collect(),
                    row,
                });
            }
        }
        // A parent that is, or already depends on, the node would close a
        // cycle.
        if parent_ids
            .iter()
            .any(|parent| *parent == node_id || self.is_ancestor(&node_id, parent))
        {
            return Err(NetworkError::Cycle(node_id));
        }
        let node = BayesianNode {
            id: node_id.clone(),
            prior: 0.0,
            parents: parent_ids.iter().map(|p| (*p).to_string()).collect(),
            cpt,
        };
        self.unspecified_priors.remove(&node_id);
        self.nodes.insert(node_id, node);
        Ok(())
    }

    /// Whether `ancestor` is among the (transitive) parents of `of`.
    fn is_ancestor(&self, ancestor: &str, of: &str) -> bool {
        let mut visited: BTreeSet<&str> = BTreeSet::new();
        let mut stack: Vec<&str> = vec![of];
        while let Some(id) = stack.pop() {
            if !visited.insert(id) {
                continue;
            }
            if let Some(node) = self.nodes.get(id) {
                for parent in &node.parents {
                    if parent == ancestor {
                        return true;
                    }
                    stack.push(parent.as_str());
                }
            }
        }
        false
    }

    /// Defines a node as a **noisy-OR** gate (Pearl 1988, section 4.3.2):
    /// each cause `i` that is present produces the effect independently
    /// with probability `p_i`, and the effect also occurs spontaneously
    /// with probability `leak`:
    ///
    /// `P(node = true | causes) = 1 - (1 - leak) * prod_{i present} (1 - p_i)`
    ///
    /// The full table is generated from the `k` strengths, so the gate needs
    /// `k + 1` numbers rather than 2^k.
    ///
    /// # Errors
    ///
    /// The errors of [`BayesianNetwork::set_cpt`].
    pub fn add_noisy_or(
        &mut self,
        node_id: impl Into<String>,
        causes: &[(&str, f64)],
        leak: f64,
    ) -> Result<(), NetworkError> {
        let node_id = node_id.into();
        check_probability(format!("leak of {node_id}"), leak)?;
        for (cause, strength) in causes {
            check_probability(format!("strength of {cause} for {node_id}"), *strength)?;
        }
        let k = causes.len();
        if k > MAX_PARENTS {
            return Err(NetworkError::TooManyParents {
                node: node_id,
                count: k,
                max: MAX_PARENTS,
            });
        }
        let parents: Vec<&str> = causes.iter().map(|(c, _)| *c).collect();
        let rows: Vec<(Vec<bool>, f64)> = (0..1usize << k)
            .map(|config| {
                let states: Vec<bool> = (0..k).map(|m| (config >> m) & 1 == 1).collect();
                let none_fires = causes
                    .iter()
                    .zip(&states)
                    .filter(|(_, present)| **present)
                    .fold(1.0 - leak, |acc, ((_, p), _)| acc * (1.0 - p));
                (states, 1.0 - none_fires)
            })
            .collect();
        self.set_cpt(node_id, &parents, &rows)
    }

    /// Checks everything a query could need: every parent exists, the
    /// network is acyclic, every root has a prior, and every table is
    /// complete.
    ///
    /// # Errors
    ///
    /// The first [`NetworkError`] found, nodes in order of id.
    pub fn validate(&self) -> Result<(), NetworkError> {
        let mut ids: Vec<&str> = self.nodes.keys().map(String::as_str).collect();
        ids.sort_unstable();
        let plan = self.plan(&ids)?;
        for i in 0..plan.ids.len() {
            if let Some(config) = plan.tables[i].iter().position(|p| p.is_nan()) {
                return Err(plan.missing_row(i, config));
            }
        }
        Ok(())
    }
}
