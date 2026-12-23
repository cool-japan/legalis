//! Errors of Bayesian-network construction, inference and sampling.

/// Why a network could not be built or queried.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum NetworkError {
    /// A node id is not in the network.
    #[error("unknown node: {0}")]
    UnknownNode(String),
    /// A probability is not a number in `[0, 1]`.
    #[error("probability {value} for {context} is not in [0, 1]")]
    InvalidProbability {
        /// Where the probability was given.
        context: String,
        /// The offending value.
        value: f64,
    },
    /// A root node was created implicitly (as a parent in
    /// `add_conditional_probability`) and never got a prior.
    #[error("node {0} has no prior probability")]
    MissingPrior(String),
    /// The parent relation has a cycle.
    #[error("the network has a cycle through node {0}")]
    Cycle(String),
    /// A row of a conditional probability table that the query needs is
    /// missing.
    #[error("node {node} has no CPT row for parents {parents:?} = {row:?}")]
    MissingCptRow {
        /// The node.
        node: String,
        /// Its parents, in table order.
        parents: Vec<String>,
        /// The missing row (parent states, in the order of `parents`).
        row: Vec<bool>,
    },
    /// A conditional probability table is malformed.
    #[error("node {node}: {message}")]
    InvalidCpt {
        /// The node.
        node: String,
        /// What is wrong.
        message: String,
    },
    /// A node has too many parents for an explicit table.
    #[error("node {node} has {count} parents; at most {max} are supported")]
    TooManyParents {
        /// The node.
        node: String,
        /// Its number of parents.
        count: usize,
        /// The limit.
        max: usize,
    },
    /// A parent was listed twice.
    #[error("node {node} lists parent {parent} twice")]
    DuplicateParent {
        /// The node.
        node: String,
        /// The repeated parent.
        parent: String,
    },
    /// The evidence sets a node to both values.
    #[error("the evidence sets node {0} to both true and false")]
    ConflictingEvidence(String),
    /// The evidence has probability zero, so no conditional probability
    /// exists.
    #[error("the evidence has probability zero")]
    ImpossibleEvidence,
    /// Exact inference would need a table above the size limit.
    #[error(
        "exact inference needs a table over {width} variables (limit {limit}); use likelihood weighting"
    )]
    TooLarge {
        /// Variables of the largest table.
        width: usize,
        /// The limit.
        limit: usize,
    },
    /// Sampling needs at least one sample.
    #[error("at least one sample is needed")]
    ZeroSamples,
    /// No sample had a positive weight (the evidence is too unlikely for
    /// the number of samples).
    #[error("no sample had positive weight; the evidence is too unlikely for this many samples")]
    ZeroWeight,
    /// The system entropy source failed.
    #[error("system entropy is unavailable: {0}")]
    Entropy(String),
}
