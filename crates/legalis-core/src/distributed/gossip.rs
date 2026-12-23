//! Gossip: uniform random peer selection and push-pull anti-entropy.
//!
//! Anti-entropy follows Demers et al., "Epidemic Algorithms for Replicated
//! Database Maintenance" (PODC 1987), section 1.3, in its push-pull form
//! with digests: a node sends a randomly chosen peer the digest of what it
//! holds (statute id and vector clock per statute); the peer answers with
//! every version the sender lacks or holds an older or concurrent version
//! of (at most [`GossipProtocol::max_batch_size`] per answer), and, when it
//! lacks versions itself, with its own digest, which the first node answers
//! the same way (without a further digest). Repeated rounds converge: every
//! version reaches every node that is connected to its origin.

use std::collections::HashMap;

use super::{
    DigestEntry, DistributedRegistry, GossipProtocol, MergeOutcome, NodeId, NodeMessage,
    VectorClock, VersionedStatute,
};
use crate::sim_rng::SimRng;

impl GossipProtocol {
    /// Selects `min(count, n)` distinct peers uniformly at random from the
    /// `n` distinct entries of `all_nodes` other than `current`.
    ///
    /// Every subset of that size is equally likely: the first `k` steps of
    /// the Fisher-Yates shuffle in Durstenfeld's form (Durstenfeld,
    /// "Algorithm 235: Random permutation", CACM 7(7), 1964; Knuth, TAOCP
    /// vol. 2, 3.4.2, Algorithm P), drawing with `rng`. The same seed gives
    /// the same choice.
    pub fn select_peers_with(
        &self,
        all_nodes: &[NodeId],
        current: &NodeId,
        count: usize,
        rng: &mut SimRng,
    ) -> Vec<NodeId> {
        let mut seen = std::collections::HashSet::new();
        let mut candidates: Vec<NodeId> = all_nodes
            .iter()
            .filter(|n| *n != current && seen.insert((*n).clone()))
            .cloned()
            .collect();
        let n = candidates.len();
        let k = count.min(n);
        for i in 0..k {
            if let Some(offset) = rng.gen_index(n - i) {
                candidates.swap(i, i + offset);
            }
        }
        candidates.truncate(k);
        candidates
    }
}

/// What [`DistributedRegistry::gossip_round`] did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GossipRoundReport {
    /// The peers whose transport accepted the digest.
    pub contacted: Vec<NodeId>,
    /// The peers the digest could not be sent to, with the error (which
    /// says when delivery is unknown).
    pub failed: Vec<(NodeId, String)>,
}

/// What [`DistributedRegistry::sync_report`] did.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SyncReport {
    /// Each received statute version (by id) and what the merge did.
    pub merged: Vec<(String, MergeOutcome)>,
    /// Digests answered.
    pub digests_answered: usize,
    /// Digests that could not be answered because the node does not report
    /// senders.
    pub digests_unanswerable: usize,
    /// Messages sent in answer to digests (versions and digest replies).
    pub sent: usize,
    /// Answers that could not be sent, with the error.
    pub send_failures: Vec<(NodeId, String)>,
}

/// Whether a holder of `theirs` should receive the version held under
/// `ours`: it lacks the statute, holds an older version, or holds a
/// concurrent one.
fn should_send(ours: &VectorClock, theirs: Option<&VectorClock>) -> bool {
    match theirs {
        None => true,
        Some(theirs) => ours != theirs && !ours.happens_before(theirs),
    }
}

impl DistributedRegistry {
    /// The digest of this registry: every statute id with its vector clock,
    /// ordered by id.
    #[must_use]
    pub fn digest(&self) -> Vec<DigestEntry> {
        let mut entries: Vec<DigestEntry> = self
            .statutes
            .iter()
            .map(|(id, v)| (id.clone(), v.version.clone()))
            .collect();
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        entries
    }

    /// One anti-entropy round: sends this registry's digest to `fanout`
    /// peers chosen uniformly at random from `peers`
    /// ([`GossipProtocol::select_peers_with`]). The answers arrive as
    /// messages and are merged by [`DistributedRegistry::sync_report`].
    pub fn gossip_round(
        &self,
        protocol: &GossipProtocol,
        peers: &[NodeId],
        fanout: usize,
        rng: &mut SimRng,
    ) -> GossipRoundReport {
        let targets = protocol.select_peers_with(peers, self.node.node_id(), fanout, rng);
        let message = NodeMessage::Digest(self.digest());
        let mut report = GossipRoundReport::default();
        for target in targets {
            match self.node.send_message(&target, &message) {
                Ok(()) => report.contacted.push(target),
                Err(e) => report.failed.push((target, e)),
            }
        }
        report
    }

    /// Processes every message the node received: merges statute versions
    /// ([`DistributedRegistry::merge_checked`]) and answers gossip digests
    /// (at most `protocol.max_batch_size()` versions per digest).
    pub fn sync_report(&mut self, protocol: &GossipProtocol) -> SyncReport {
        let mut report = SyncReport::default();
        for received in self.node.receive_messages() {
            let (entries, may_reply) = match received.message {
                NodeMessage::Statute(version) => {
                    let id = version.statute.id.clone();
                    let outcome = self.merge_checked(*version);
                    report.merged.push((id, outcome));
                    continue;
                }
                NodeMessage::Digest(entries) => (entries, true),
                NodeMessage::DigestReply(entries) => (entries, false),
            };
            match received.from {
                Some(from) => {
                    self.answer_digest(protocol, &from, &entries, may_reply, &mut report);
                }
                None => report.digests_unanswerable += 1,
            }
        }
        report
    }

    fn answer_digest(
        &self,
        protocol: &GossipProtocol,
        from: &NodeId,
        entries: &[DigestEntry],
        may_reply: bool,
        report: &mut SyncReport,
    ) {
        report.digests_answered += 1;
        let theirs: HashMap<&str, &VectorClock> =
            entries.iter().map(|(id, c)| (id.as_str(), c)).collect();
        let mut to_send: Vec<&VersionedStatute> = self
            .statutes
            .iter()
            .filter(|(id, v)| should_send(&v.version, theirs.get(id.as_str()).copied()))
            .map(|(_, v)| v)
            .collect();
        to_send.sort_by(|a, b| a.statute.id.cmp(&b.statute.id));
        to_send.truncate(protocol.max_batch_size());
        for version in to_send {
            self.send_answer(
                from,
                &NodeMessage::Statute(Box::new(version.clone())),
                report,
            );
        }
        let lacking = entries.iter().any(|(id, clock)| {
            let ours = self.statutes.get(id).map(|v| &v.version);
            match ours {
                None => true,
                Some(ours) => should_send(clock, Some(ours)),
            }
        });
        if may_reply && lacking {
            self.send_answer(from, &NodeMessage::DigestReply(self.digest()), report);
        }
    }

    fn send_answer(&self, to: &NodeId, message: &NodeMessage, report: &mut SyncReport) {
        match self.node.send_message(to, message) {
            Ok(()) => report.sent += 1,
            Err(e) => report.send_failures.push((to.clone(), e)),
        }
    }
}
