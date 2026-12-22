//! Certificate policy processing: the `valid_policy_tree` of RFC 5280
//! sections 6.1.2 (a), 6.1.3 (d)-(f), 6.1.4 (a)-(b) and 6.1.5 (g).

use std::collections::BTreeSet;

use crate::x509::oids::ANY_POLICY;

/// Most nodes the tree may hold (policy mappings can make it grow
/// combinatorially; beyond this the path is refused).
const MAX_NODES: usize = 4096;

#[derive(Debug, Clone)]
struct Node {
    valid_policy: Vec<u8>,
    expected: BTreeSet<Vec<u8>>,
    parent: Option<usize>,
    depth: usize,
    alive: bool,
}

/// The tree; `None` once it became NULL.
#[derive(Debug, Clone)]
pub(crate) struct PolicyTree {
    nodes: Vec<Node>,
}

/// A failure of policy processing that is not a plain "no policy".
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PolicyError {
    /// `anyPolicy` appears in a policy mapping.
    AnyPolicyMapped,
    /// The tree exceeded [`MAX_NODES`].
    TooLarge,
}

impl PolicyTree {
    /// The initial tree: one `anyPolicy` node of depth 0 (6.1.2 (a)).
    pub(crate) fn new() -> Self {
        Self {
            nodes: vec![Node {
                valid_policy: ANY_POLICY.to_vec(),
                expected: BTreeSet::from([ANY_POLICY.to_vec()]),
                parent: None,
                depth: 0,
                alive: true,
            }],
        }
    }

    fn alive_at(&self, depth: usize) -> impl Iterator<Item = usize> + '_ {
        self.nodes
            .iter()
            .enumerate()
            .filter(move |(_, n)| n.alive && n.depth == depth)
            .map(|(i, _)| i)
    }

    fn push(&mut self, node: Node) -> Result<(), PolicyError> {
        if self.nodes.len() >= MAX_NODES {
            return Err(PolicyError::TooLarge);
        }
        self.nodes.push(node);
        Ok(())
    }

    fn has_children(&self, index: usize) -> bool {
        self.nodes
            .iter()
            .any(|n| n.alive && n.parent == Some(index))
    }

    /// Delete nodes of depth below `depth` without children, repeatedly.
    fn prune(&mut self, depth: usize) {
        for d in (0..depth).rev() {
            let childless: Vec<usize> = self
                .alive_at(d)
                .filter(|&i| !self.has_children(i))
                .collect();
            for i in childless {
                self.nodes[i].alive = false;
            }
        }
    }

    fn delete_subtree(&mut self, index: usize) {
        self.nodes[index].alive = false;
        let children: Vec<usize> = self
            .nodes
            .iter()
            .enumerate()
            .filter(|(_, n)| n.alive && n.parent == Some(index))
            .map(|(i, _)| i)
            .collect();
        for child in children {
            self.delete_subtree(child);
        }
    }

    /// Whether the tree became empty (NULL).
    pub(crate) fn is_null(&self) -> bool {
        !self.nodes.first().is_some_and(|n| n.alive)
    }

    /// 6.1.3 (d): process the certificate policies of certificate `depth`.
    /// `any_allowed` is `inhibit_anyPolicy > 0` or (self-issued and not the
    /// last certificate).
    pub(crate) fn process_certificate(
        &mut self,
        depth: usize,
        policies: &[Vec<u8>],
        any_allowed: bool,
    ) -> Result<(), PolicyError> {
        let parents: Vec<usize> = self.alive_at(depth - 1).collect();
        let mut has_any = false;
        for policy in policies {
            if policy.as_slice() == ANY_POLICY {
                has_any = true;
                continue;
            }
            // (1)(i): parents expecting the policy.
            let matching: Vec<usize> = parents
                .iter()
                .copied()
                .filter(|&p| self.nodes[p].expected.contains(policy))
                .collect();
            let targets = if matching.is_empty() {
                // (1)(ii): the anyPolicy parent.
                parents
                    .iter()
                    .copied()
                    .filter(|&p| self.nodes[p].valid_policy.as_slice() == ANY_POLICY)
                    .collect()
            } else {
                matching
            };
            for parent in targets {
                self.push(Node {
                    valid_policy: policy.clone(),
                    expected: BTreeSet::from([policy.clone()]),
                    parent: Some(parent),
                    depth,
                    alive: true,
                })?;
            }
        }
        // (2): anyPolicy in the certificate.
        if has_any && any_allowed {
            for &parent in &parents {
                let expected: Vec<Vec<u8>> = self.nodes[parent].expected.iter().cloned().collect();
                for value in expected {
                    let exists = self
                        .nodes
                        .iter()
                        .any(|n| n.alive && n.parent == Some(parent) && n.valid_policy == value);
                    if !exists {
                        self.push(Node {
                            valid_policy: value.clone(),
                            expected: BTreeSet::from([value]),
                            parent: Some(parent),
                            depth,
                            alive: true,
                        })?;
                    }
                }
            }
        }
        // (3): prune.
        self.prune(depth);
        Ok(())
    }

    /// 6.1.4 (b): apply the policy mappings of certificate `depth`.
    pub(crate) fn apply_mappings(
        &mut self,
        depth: usize,
        mappings: &[(Vec<u8>, Vec<u8>)],
        mapping_allowed: bool,
    ) -> Result<(), PolicyError> {
        if mappings
            .iter()
            .any(|(i, s)| i.as_slice() == ANY_POLICY || s.as_slice() == ANY_POLICY)
        {
            return Err(PolicyError::AnyPolicyMapped);
        }
        let issuer_policies: BTreeSet<&Vec<u8>> = mappings.iter().map(|(i, _)| i).collect();
        for issuer_policy in issuer_policies {
            let mapped: BTreeSet<Vec<u8>> = mappings
                .iter()
                .filter(|(i, _)| i == issuer_policy)
                .map(|(_, s)| s.clone())
                .collect();
            let at_depth: Vec<usize> = self.alive_at(depth).collect();
            let matching: Vec<usize> = at_depth
                .iter()
                .copied()
                .filter(|&i| &self.nodes[i].valid_policy == issuer_policy)
                .collect();
            if mapping_allowed {
                if matching.is_empty() {
                    let any_node = at_depth
                        .iter()
                        .copied()
                        .find(|&i| self.nodes[i].valid_policy.as_slice() == ANY_POLICY);
                    if let Some(any_node) = any_node {
                        let parent = self.nodes[any_node].parent;
                        self.push(Node {
                            valid_policy: issuer_policy.clone(),
                            expected: mapped,
                            parent,
                            depth,
                            alive: true,
                        })?;
                    }
                } else {
                    for i in matching {
                        self.nodes[i].expected = mapped.clone();
                    }
                }
            } else {
                for i in matching {
                    self.delete_subtree(i);
                }
                self.prune(depth);
            }
        }
        Ok(())
    }

    /// 6.1.5 (g): intersect the tree with the user-initial-policy-set
    /// (`None` = any-policy) and return the resulting policies at depth `n`
    /// (`None` when the intersection is NULL).
    pub(crate) fn intersect(
        &mut self,
        n: usize,
        user_set: Option<&BTreeSet<Vec<u8>>>,
    ) -> Result<Option<BTreeSet<Vec<u8>>>, PolicyError> {
        if self.is_null() {
            return Ok(None);
        }
        if let Some(user_set) = user_set {
            // The valid_policy_node_set: nodes whose parent is anyPolicy.
            let node_set: Vec<usize> = self
                .nodes
                .iter()
                .enumerate()
                .filter(|(_, node)| {
                    node.alive
                        && node.parent.is_some_and(|p| {
                            self.nodes[p].alive
                                && self.nodes[p].valid_policy.as_slice() == ANY_POLICY
                        })
                })
                .map(|(i, _)| i)
                .collect();
            for &i in &node_set {
                let policy = &self.nodes[i].valid_policy;
                if policy.as_slice() != ANY_POLICY && !user_set.contains(policy) {
                    self.delete_subtree(i);
                }
            }
            let any_leaf = self
                .alive_at(n)
                .find(|&i| self.nodes[i].valid_policy.as_slice() == ANY_POLICY);
            if let Some(any_leaf) = any_leaf {
                let present: BTreeSet<Vec<u8>> = node_set
                    .iter()
                    .filter(|&&i| self.nodes[i].alive)
                    .map(|&i| self.nodes[i].valid_policy.clone())
                    .collect();
                let parent = self.nodes[any_leaf].parent;
                for policy in user_set {
                    if policy.as_slice() != ANY_POLICY && !present.contains(policy) {
                        self.push(Node {
                            valid_policy: policy.clone(),
                            expected: BTreeSet::from([policy.clone()]),
                            parent,
                            depth: n,
                            alive: true,
                        })?;
                    }
                }
                self.nodes[any_leaf].alive = false;
            }
            self.prune(n);
        }
        if self.is_null() {
            return Ok(None);
        }
        let leaves: BTreeSet<Vec<u8>> = self
            .alive_at(n)
            .map(|i| self.nodes[i].valid_policy.clone())
            .collect();
        if leaves.is_empty() {
            Ok(None)
        } else {
            Ok(Some(leaves))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const P1: &[u8] = &[0x2a, 0x01];
    const P2: &[u8] = &[0x2a, 0x02];

    #[test]
    fn simple_chain_and_intersection() -> Result<(), PolicyError> {
        let mut tree = PolicyTree::new();
        tree.process_certificate(1, &[P1.to_vec(), P2.to_vec()], true)?;
        tree.process_certificate(2, &[P1.to_vec()], true)?;
        assert_eq!(
            tree.clone().intersect(2, None)?,
            Some(BTreeSet::from([P1.to_vec()]))
        );
        let user = BTreeSet::from([P2.to_vec()]);
        assert_eq!(tree.intersect(2, Some(&user))?, None);
        Ok(())
    }

    #[test]
    fn mapping_and_inhibition() -> Result<(), PolicyError> {
        let mut tree = PolicyTree::new();
        tree.process_certificate(1, &[P1.to_vec()], true)?;
        tree.apply_mappings(1, &[(P1.to_vec(), P2.to_vec())], true)?;
        tree.process_certificate(2, &[P2.to_vec()], true)?;
        assert_eq!(
            tree.intersect(2, None)?,
            Some(BTreeSet::from([P2.to_vec()]))
        );

        let mut inhibited = PolicyTree::new();
        inhibited.process_certificate(1, &[P1.to_vec()], true)?;
        inhibited.apply_mappings(1, &[(P1.to_vec(), P2.to_vec())], false)?;
        assert!(inhibited.is_null());
        assert_eq!(
            PolicyTree::new().apply_mappings(0, &[(ANY_POLICY.to_vec(), P1.to_vec())], true),
            Err(PolicyError::AnyPolicyMapped)
        );
        Ok(())
    }
}
