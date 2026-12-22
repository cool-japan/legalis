//! The timestamp tree: messages connected by operations, with attestations
//! at the leaves.

use std::collections::{BTreeMap, BTreeSet};

use super::attestation::Attestation;
use super::codec::Reader;
use super::error::{limit, malformed};
use super::op::{MAX_MSG_LEN, Op};
use crate::error::NetError;

/// Deepest tree accepted: 256 messages on one path, as in the reference
/// implementation's recursion limit.
pub const MAX_DEPTH: usize = 256;

/// Most messages (tree nodes) in one proof. Real proofs merged from
/// several calendars have a few hundred; the cap bounds memory, since one
/// byte of input (a `hexlify`) can create a 4 KiB message.
pub const MAX_NODES: usize = 4096;

/// Most attestations in one proof.
pub const MAX_ATTESTATIONS: usize = 1024;

/// A proof that one or more attestations commit to a message.
///
/// Each node holds its message, the attestations made directly on it, and
/// the operations leading to further nodes. Attestations and operations are
/// kept in the reference implementation's order, so serialization is
/// canonical: a proof read from canonical bytes (everything the reference
/// client writes) re-serializes byte-identically, and one read from a
/// non-canonical order is written back in canonical order. A repeated
/// attestation or operation on one node is refused when parsing.
///
/// ```
/// use legalis_net::opentimestamps::{Attestation, Op, Timestamp};
///
/// let mut root = Timestamp::new(b"hello".to_vec())?;
/// let tip = root.add_op(Op::Sha256)?;
/// tip.add_attestation(Attestation::pending("https://calendar.example")?);
/// let bytes = root.serialize()?;
/// let again = Timestamp::parse(&bytes, b"hello")?;
/// assert_eq!(again, root);
/// assert_eq!(again.pending_commitments().len(), 1);
/// # Ok::<(), legalis_net::NetError>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Timestamp {
    msg: Vec<u8>,
    attestations: BTreeSet<Attestation>,
    ops: BTreeMap<Op, Timestamp>,
}

impl Timestamp {
    /// An empty timestamp for `msg`.
    ///
    /// # Errors
    ///
    /// [`super::OtsError::Malformed`] when `msg` is longer than
    /// [`MAX_MSG_LEN`].
    pub fn new(msg: Vec<u8>) -> Result<Self, NetError> {
        if msg.len() > MAX_MSG_LEN {
            return Err(malformed(format!(
                "message longer than {MAX_MSG_LEN} bytes"
            )));
        }
        Ok(Self {
            msg,
            attestations: BTreeSet::new(),
            ops: BTreeMap::new(),
        })
    }

    /// A timestamp for a message known to be short (a digest).
    pub(crate) fn from_short_message(msg: Vec<u8>) -> Self {
        debug_assert!(msg.len() <= MAX_MSG_LEN);
        Self {
            msg,
            attestations: BTreeSet::new(),
            ops: BTreeMap::new(),
        }
    }

    /// The message of this node.
    pub fn msg(&self) -> &[u8] {
        &self.msg
    }

    /// The attestations made directly on this node, in canonical order.
    pub fn attestations(&self) -> impl Iterator<Item = &Attestation> {
        self.attestations.iter()
    }

    /// The operations out of this node and the nodes they lead to, in
    /// canonical order.
    pub fn ops(&self) -> impl Iterator<Item = (&Op, &Timestamp)> {
        self.ops.iter()
    }

    /// Whether the node has neither attestations nor operations.
    pub fn is_empty(&self) -> bool {
        self.attestations.is_empty() && self.ops.is_empty()
    }

    /// Add an attestation on this node; `false` if it was already there.
    pub fn add_attestation(&mut self, attestation: Attestation) -> bool {
        self.attestations.insert(attestation)
    }

    /// The node reached by `op`, created (empty) if it does not exist yet.
    ///
    /// # Errors
    ///
    /// [`super::OtsError::Malformed`] when `op` cannot be applied to this
    /// node's message.
    pub fn add_op(&mut self, op: Op) -> Result<&mut Timestamp, NetError> {
        if !self.ops.contains_key(&op) {
            let child = Timestamp::new(op.apply(&self.msg)?)?;
            self.ops.insert(op.clone(), child);
        }
        self.ops
            .get_mut(&op)
            .ok_or_else(|| malformed("operation vanished while adding it"))
    }

    /// Add every attestation and operation of `other` (a timestamp for the
    /// same message) to this one.
    ///
    /// # Errors
    ///
    /// [`super::OtsError::Malformed`] when the messages differ or an
    /// operation cannot be applied, [`super::OtsError::LimitExceeded`] when
    /// `other` or the merged tree would exceed [`MAX_DEPTH`],
    /// [`MAX_NODES`] or [`MAX_ATTESTATIONS`]. On error `self` is unchanged.
    ///
    /// Merging into a node of a larger tree checks the limits of that
    /// subtree only; check the whole tree afterwards (for a proof,
    /// [`super::DetachedTimestamp::to_bytes`]), as
    /// [`super::CalendarClient::upgrade`] does.
    pub fn merge(&mut self, other: &Timestamp) -> Result<(), NetError> {
        other.check_limits()?;
        let mut merged = self.clone();
        merged.merge_inner(other)?;
        merged.check_limits()?;
        *self = merged;
        Ok(())
    }

    fn merge_inner(&mut self, other: &Timestamp) -> Result<(), NetError> {
        if self.msg != other.msg {
            return Err(malformed("cannot merge timestamps for different messages"));
        }
        self.attestations.extend(other.attestations.iter().cloned());
        for (op, theirs) in &other.ops {
            self.add_op(op.clone())?.merge_inner(theirs)?;
        }
        Ok(())
    }

    /// Every attestation in the tree with the message it attests, depth
    /// first in canonical order.
    pub fn all_attestations(&self) -> Vec<(&[u8], &Attestation)> {
        let mut out = Vec::new();
        let mut stack = vec![self];
        while let Some(node) = stack.pop() {
            out.extend(node.attestations.iter().map(|a| (node.msg.as_slice(), a)));
            stack.extend(node.ops.values().rev());
        }
        out
    }

    /// The (commitment, calendar URI) pairs of every pending attestation:
    /// what to ask the calendars for when upgrading.
    pub fn pending_commitments(&self) -> Vec<(Vec<u8>, String)> {
        self.all_attestations()
            .into_iter()
            .filter_map(|(msg, a)| match a {
                Attestation::Pending { uri } => Some((msg.to_vec(), uri.clone())),
                _ => None,
            })
            .collect()
    }

    /// Whether the tree contains a Bitcoin attestation (it may still fail
    /// verification).
    pub fn has_bitcoin_attestation(&self) -> bool {
        self.all_attestations()
            .iter()
            .any(|(_, a)| matches!(a, Attestation::Bitcoin { .. }))
    }

    /// Number of messages (nodes) in the tree.
    pub fn node_count(&self) -> usize {
        let mut count = 0;
        let mut stack = vec![self];
        while let Some(node) = stack.pop() {
            count += 1;
            stack.extend(node.ops.values());
        }
        count
    }

    /// The node reached from this one by following `ops` in order.
    pub fn follow<'a>(&self, ops: impl IntoIterator<Item = &'a Op>) -> Option<&Timestamp> {
        let mut node = self;
        for op in ops {
            node = node.ops.get(op)?;
        }
        Some(node)
    }

    /// Mutable access to the node reached by following `ops`.
    pub fn follow_mut<'a>(
        &mut self,
        ops: impl IntoIterator<Item = &'a Op>,
    ) -> Option<&mut Timestamp> {
        let mut node = self;
        for op in ops {
            node = node.ops.get_mut(op)?;
        }
        Some(node)
    }

    /// The operation path, commitment and calendar URI of every pending
    /// attestation.
    pub(crate) fn pending_paths(&self) -> Vec<(Vec<Op>, Vec<u8>, String)> {
        let mut out = Vec::new();
        let mut stack: Vec<(&Timestamp, Vec<Op>)> = vec![(self, Vec::new())];
        while let Some((node, path)) = stack.pop() {
            for attestation in &node.attestations {
                if let Attestation::Pending { uri } = attestation {
                    out.push((path.clone(), node.msg.clone(), uri.clone()));
                }
            }
            for (op, child) in node.ops.iter().rev() {
                let mut child_path = path.clone();
                child_path.push(op.clone());
                stack.push((child, child_path));
            }
        }
        out
    }

    /// The canonical serialization of the tree (without the detached-file
    /// header), as calendars send it.
    ///
    /// # Errors
    ///
    /// [`super::OtsError::Malformed`] when a node has neither attestations
    /// nor operations (such a tree cannot be written), and
    /// [`super::OtsError::LimitExceeded`] when the tree exceeds
    /// [`MAX_DEPTH`], [`MAX_NODES`] or [`MAX_ATTESTATIONS`].
    pub fn serialize(&self) -> Result<Vec<u8>, NetError> {
        self.check_limits()?;
        let mut out = Vec::new();
        self.write(&mut out)?;
        Ok(out)
    }

    fn check_limits(&self) -> Result<(), NetError> {
        let mut nodes = 0usize;
        let mut attestations = 0usize;
        let mut stack = vec![(self, 1usize)];
        while let Some((node, depth)) = stack.pop() {
            nodes += 1;
            attestations += node.attestations.len();
            if depth > MAX_DEPTH {
                return Err(limit("timestamp depth", MAX_DEPTH as u64));
            }
            if nodes > MAX_NODES {
                return Err(limit("timestamp nodes", MAX_NODES as u64));
            }
            if attestations > MAX_ATTESTATIONS {
                return Err(limit("attestations", MAX_ATTESTATIONS as u64));
            }
            stack.extend(node.ops.values().map(|child| (child, depth + 1)));
        }
        Ok(())
    }

    fn write(&self, out: &mut Vec<u8>) -> Result<(), NetError> {
        if self.is_empty() {
            return Err(malformed(
                "a timestamp node without attestations or operations cannot be serialized",
            ));
        }
        let attestations: Vec<&Attestation> = self.attestations.iter().collect();
        if let Some((last, rest)) = attestations.split_last() {
            for attestation in rest {
                out.extend_from_slice(&[0xff, 0x00]);
                attestation.serialize(out);
            }
            if self.ops.is_empty() {
                out.push(0x00);
            } else {
                out.extend_from_slice(&[0xff, 0x00]);
            }
            last.serialize(out);
        }
        let ops: Vec<(&Op, &Timestamp)> = self.ops.iter().collect();
        if let Some(((last_op, last_child), rest)) = ops.split_last() {
            for (op, child) in rest {
                out.push(0xff);
                op.serialize(out);
                child.write(out)?;
            }
            last_op.serialize(out);
            last_child.write(out)?;
        }
        Ok(())
    }

    /// Parse a serialized tree for `msg` that must span all of `bytes` (a
    /// calendar answer).
    ///
    /// # Errors
    ///
    /// [`super::OtsError::Malformed`] for any deviation from the format
    /// (including trailing bytes and repeated operations or attestations),
    /// [`super::OtsError::LimitExceeded`] above the limits of this module.
    pub fn parse(bytes: &[u8], msg: &[u8]) -> Result<Self, NetError> {
        let mut reader = Reader::new(bytes);
        let timestamp = Self::read(&mut reader, msg)?;
        reader.expect_eof()?;
        Ok(timestamp)
    }

    pub(crate) fn read(reader: &mut Reader<'_>, msg: &[u8]) -> Result<Self, NetError> {
        let mut budget = Budget {
            nodes: 0,
            attestations: 0,
        };
        Self::read_node(reader, msg.to_vec(), 1, &mut budget)
    }

    fn read_node(
        reader: &mut Reader<'_>,
        msg: Vec<u8>,
        depth: usize,
        budget: &mut Budget,
    ) -> Result<Self, NetError> {
        if depth > MAX_DEPTH {
            return Err(limit("timestamp depth", MAX_DEPTH as u64));
        }
        budget.nodes += 1;
        if budget.nodes > MAX_NODES {
            return Err(limit("timestamp nodes", MAX_NODES as u64));
        }
        let mut node = Timestamp::new(msg)?;
        loop {
            let tag = reader.read_u8()?;
            let (item, more) = if tag == 0xff {
                (reader.read_u8()?, true)
            } else {
                (tag, false)
            };
            node.read_item(reader, item, depth, budget)?;
            if !more {
                return Ok(node);
            }
        }
    }

    fn read_item(
        &mut self,
        reader: &mut Reader<'_>,
        tag: u8,
        depth: usize,
        budget: &mut Budget,
    ) -> Result<(), NetError> {
        if tag == 0x00 {
            let offset = reader.position();
            let attestation = Attestation::read(reader)?;
            budget.attestations += 1;
            if budget.attestations > MAX_ATTESTATIONS {
                return Err(limit("attestations", MAX_ATTESTATIONS as u64));
            }
            if !self.attestations.insert(attestation) {
                return Err(malformed(format!(
                    "attestation repeated at offset {offset}"
                )));
            }
            return Ok(());
        }
        let op = Op::read_after_tag(tag, reader)?;
        if self.ops.contains_key(&op) {
            return Err(malformed(format!("operation {op} repeated")));
        }
        let result = op.apply(&self.msg)?;
        let child = Self::read_node(reader, result, depth + 1, budget)?;
        self.ops.insert(op, child);
        Ok(())
    }
}

struct Budget {
    nodes: usize,
    attestations: usize,
}
