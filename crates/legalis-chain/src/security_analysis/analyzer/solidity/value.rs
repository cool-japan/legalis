//! What the walk through a Solidity source keeps.

use std::collections::{BTreeMap, BTreeSet};

use super::super::Findings;
use crate::solidity::ast::*;
use crate::solidity::scope::{Id, Sources};
use crate::types_19::ChainError;

/// Most statements and expressions followed for one contract.
pub(super) const MAX_STEPS: usize = 2_000_000;
/// Most statements, expressions and calls within each other.
pub(super) const MAX_NESTING: usize = 300;
pub(super) const MAX_CALLS: usize = 24;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Origin {
    #[default]
    Fixed,
    State,
    Caller,
    /// An argument of the call from outside.
    Given,
}

/// A part of a condition that means something for the rules when the
/// condition is `holds`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Atom<'a> {
    pub(super) kind: AtomKind<'a>,
    pub(super) holds: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum AtomKind<'a> {
    /// The caller is this account, of a state variable if it has a name.
    Caller(Option<&'a str>),
    /// The caller is marked in this mapping.
    Marked(Option<&'a str>),
    /// The state variable has not been set.
    Unset(&'a str),
}

/// What is known of a value.
#[derive(Debug, Clone, Default)]
pub(super) struct Value<'a> {
    pub(super) origin: Origin,
    /// It is the caller.
    pub(super) caller: bool,
    /// It is `tx.origin`.
    pub(super) tx_origin: bool,
    /// It is a literal zero, `false` or `address(0)`.
    pub(super) zero: bool,
    /// A number or proof that belongs to the caller went into it.
    pub(super) owned: bool,
    /// The tokens that the caller has at this moment went into it.
    pub(super) loan: Option<usize>,
    /// The price of a single source went into it.
    pub(super) price: Option<usize>,
    /// The time of an answer of a price feed.
    pub(super) updated: bool,
    /// The ether of the call went into it.
    pub(super) paid: bool,
    /// The whole balance of the contract.
    pub(super) whole: bool,
    /// The length of a list of the state that can grow.
    pub(super) growing: bool,
    /// The hash of arguments without the caller.
    pub(super) secret: bool,
    /// The time of the block.
    pub(super) now: bool,
    /// The state variable that it is, or is a part of.
    pub(super) variable: Option<&'a str>,
    /// Which argument of the call from outside it is.
    pub(super) argument: Option<usize>,
    /// The arguments that went into it, one bit each.
    pub(super) from: u64,
    /// The arguments for which the state keeps something that went into it.
    pub(super) kept: u64,
    /// Something of the state that changes went into it.
    pub(super) stored: bool,
    /// The transfer of a token that these bytes ask for, with its arguments.
    pub(super) message: Option<(&'static str, Vec<Value<'a>>)>,
    /// It was fixed when the contract was deployed.
    pub(super) fixed: bool,
    pub(super) atoms: Vec<Atom<'a>>,
}

impl<'a> Value<'a> {
    pub(super) fn of(origin: Origin) -> Self {
        Self {
            origin,
            ..Self::default()
        }
    }

    /// What is known of a value that both went into.
    pub(super) fn with(mut self, other: Self) -> Self {
        self.origin = self.origin.max(other.origin);
        self.caller = false;
        self.tx_origin = false;
        self.zero = false;
        self.now = false;
        self.owned |= other.owned;
        self.loan = self.loan.or(other.loan);
        self.price = self.price.or(other.price);
        self.updated |= other.updated;
        self.paid |= other.paid;
        self.whole |= other.whole;
        self.growing |= other.growing;
        self.secret = false;
        self.variable = None;
        self.argument = None;
        self.from |= other.from;
        self.kept |= other.kept;
        self.stored |= other.stored;
        self.message = None;
        self.fixed &= other.fixed;
        self.atoms.extend(other.atoms);
        self.atoms.truncate(64);
        self
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Called<'a> {
    pub(super) line: usize,
    pub(super) what: &'a str,
    /// It gets too little gas to call back.
    pub(super) weak: bool,
    /// The caller chose who is called.
    pub(super) foreign: bool,
    /// Who is called was fixed when the contract was deployed.
    pub(super) fixed: bool,
}

/// What holds at a point of the run.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct State<'a> {
    pub(super) called: Option<Called<'a>>,
    pub(super) authority: bool,
    pub(super) once: bool,
    /// The run does not get here.
    pub(super) dead: bool,
}

impl State<'_> {
    pub(super) fn merge(self, other: Self) -> Self {
        match (self.dead, other.dead) {
            (true, _) => other,
            (_, true) => self,
            _ => Self {
                called: self.called.or(other.called),
                authority: self.authority && other.authority,
                once: self.once && other.once,
                dead: false,
            },
        }
    }
}

#[derive(Debug, Clone)]
pub(super) enum Act<'a> {
    /// Money of the contract, or control, goes to the target.
    Send {
        target: Value<'a>,
        amount: Value<'a>,
        what: &'a str,
    },
    /// A foreign account's tokens are taken with an allowance.
    Take,
    Mint {
        amount: Value<'a>,
    },
    Destroy,
    Delegate,
    Write {
        variable: &'a str,
        keys: Vec<Value<'a>>,
        value: Value<'a>,
    },
}

#[derive(Debug, Clone)]
pub(super) struct Done<'a> {
    pub(super) act: Act<'a>,
    pub(super) line: usize,
    pub(super) authority: bool,
    pub(super) once: bool,
}

/// What a function that can be called from outside does.
pub(super) struct Run<'a> {
    pub(super) of: &'a Function,
    pub(super) acts: Vec<Done<'a>>,
    /// Writes after a call: the variable, the line, the call.
    pub(super) late: Vec<(&'a str, usize, Called<'a>)>,
    pub(super) locked: bool,
    /// Its own account, tokens or money pay for what the caller gets.
    pub(super) own: bool,
    /// An unknown modifier or function may ask who calls.
    pub(super) unknown: bool,
    /// The line of a comparison with the hash of a secret.
    pub(super) secret: Option<(usize, u64)>,
    pub(super) prices: Vec<usize>,
    pub(super) price_checked: bool,
    pub(super) rounds: Vec<usize>,
    pub(super) age_checked: bool,
    pub(super) loan: Option<usize>,
    /// A condition has looked at the state.
    pub(super) conditioned: bool,
    /// Variables that have to be set for these arguments.
    pub(super) approved: Vec<(&'a str, u64)>,
    /// Payments in a loop over a list that can grow.
    pub(super) stuck: Vec<(usize, &'a str)>,
}

pub(super) struct Local<'a> {
    pub(super) kind: Option<&'a TypeName>,
    pub(super) value: Value<'a>,
}

pub(super) struct Frame<'a> {
    pub(super) owner: Option<Id>,
    pub(super) locals: Vec<BTreeMap<&'a str, Local<'a>>>,
    pub(super) exits: Option<State<'a>>,
    pub(super) returns: Option<Value<'a>>,
    /// The function that stands for `_` in a modifier, and the modifiers that
    /// are still to be run around it.
    pub(super) inner: Option<(&'a Function, usize)>,
}

pub(super) struct Walk<'a, 's, 'f> {
    pub(super) sources: &'a Sources<'s>,
    pub(super) order: &'a [Id],
    pub(super) out: &'f mut Findings,
    pub(super) roles: BTreeSet<&'a str>,
    pub(super) run: Run<'a>,
    pub(super) state: State<'a>,
    pub(super) frames: Vec<Frame<'a>>,
    /// Where the acts of the present branch begin.
    pub(super) scope: usize,
    /// Value-type variables that a condition has read before any call.
    pub(super) checked: BTreeSet<&'a str>,
    pub(super) latched: BTreeSet<&'a str>,
    pub(super) unset: BTreeSet<&'a str>,
    pub(super) growing_loops: usize,
    pub(super) steps: &'f mut usize,
    pub(super) nesting: usize,
}

pub(in super::super) fn text_has(name: &str, words: &[&str]) -> bool {
    let name = name.to_ascii_lowercase();
    words.iter().any(|word| name.contains(word))
}

/// Functions of other contracts that only read, by the convention for their
/// names.
pub(in super::super) fn reads_only(name: &str) -> bool {
    let first = |word: &str| name.starts_with(word);
    text_has(
        name,
        &["price", "balanceof", "ownerof", "allowance", "totalsupply"],
    ) || [
        "get",
        "is",
        "has",
        "latest",
        "preview",
        "convert",
        "quote",
        "decimals",
        "slot0",
        "supportsInterface",
        "nonces",
        "eip712",
        "DOMAIN",
        "verify",
        "asset",
    ]
    .iter()
    .any(|word| first(word))
        || name == "symbol"
        || name == "name"
}

pub(in super::super) fn checks_a_proof(name: &str) -> bool {
    text_has(
        name,
        &[
            "verif",
            "recover",
            "isvalidsignature",
            "processproof",
            "checksignature",
            "validateuserop",
        ],
    )
}

/// The final value of a mapping with its keys taken away.
pub(super) fn mapped(kind: &TypeName) -> &TypeName {
    match kind {
        TypeName::Mapping(_, value, _) => mapped(value),
        other => other,
    }
}

pub(super) fn is_elementary(kind: Option<&TypeName>, name: &str) -> bool {
    matches!(kind, Some(TypeName::Elementary(of)) if of.starts_with(name))
}

pub(super) fn too_large() -> ChainError {
    ChainError::GenerationError(
        "the functions of the source call each other too often or too deeply to be followed"
            .to_string(),
    )
}

impl Value<'_> {
    /// One of two results of a function.
    pub(super) fn with_result(self, other: Self) -> Self {
        let variable = self.variable.filter(|v| other.variable == Some(*v));
        let caller = self.caller && other.caller;
        let mut out = self.with(other);
        out.variable = variable;
        out.caller = caller;
        out
    }
}
