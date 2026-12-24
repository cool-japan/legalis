//! Goals: the propositions the term builder proves or refutes, in the
//! shape the emitter writes them.
//!
//! A goal is a node of an arena; every node refers only to earlier nodes,
//! so one pass over the arena, front to back, visits operands before the
//! nodes that use them and nothing here recurses. An n-ary conjunction or
//! disjunction is stored as Lean reads it: a chain nested to the right,
//! whose tails are nodes of their own (so a tail can become a lemma).
//!
//! Nothing in this file is trusted: a goal that differs from what the
//! emitter wrote gives a proof the kernel rejects.

use std::fmt::Write as _;

use super::error::ProofError;
use crate::formal::{FactId, FormulaId};

/// The built-in comparison of a numeric atom.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Test {
    /// `Nat.blt numeral x`: the numeral is less than the binder.
    Blt,
    /// `Nat.beq x numeral`: the binder equals the numeral.
    Beq,
}

/// One goal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Node {
    /// `True` / `False`.
    Const(bool),
    /// A proposition fact: its binder, or `True` / `False` for a case.
    Fact(FactId),
    /// `(Nat.blt numeral x = rhs)` or `(Nat.beq x numeral = rhs)`.
    Atom {
        test: Test,
        fact: FactId,
        numeral: u64,
        rhs: bool,
    },
    /// `(¬ a)`.
    Not(usize),
    /// `(left ∧ right)`; `spliced` when `right` is the tail of the same
    /// n-ary conjunction and is written without brackets of its own.
    And {
        left: usize,
        right: usize,
        spliced: bool,
    },
    /// `(left ∨ right)`, as [`Node::And`].
    Or {
        left: usize,
        right: usize,
        spliced: bool,
    },
    /// `(a → b)`.
    Implies(usize, usize),
    /// `(a ↔ b)`.
    Iff(usize, usize),
    /// A definition applied to its binders; `args` when it has any (and is
    /// therefore written in brackets).
    App { definition: usize, args: bool },
}

/// The size of a text as the profile screen counts it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) struct Measure {
    /// Operators: brackets, connectives, quantifiers, commas, `fun`, and
    /// one per projection.
    pub(super) ops: u64,
    /// The deepest bracket nesting.
    pub(super) depth: u64,
}

impl Measure {
    /// Counts `text` by the rules of [`crate::formal::lean::screen`]. The
    /// text is one the generator wrote: it has no comments.
    pub(super) fn of(text: &str) -> Self {
        let mut ops = 0u64;
        let mut depth = 0u64;
        let mut deepest = 0u64;
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '(' | '⟨' => {
                    ops += 1;
                    depth += 1;
                    deepest = deepest.max(depth);
                }
                ')' | '⟩' => depth = depth.saturating_sub(1),
                '∧' | '∨' | '→' | '↔' | '¬' | '∃' | '∀' | ',' => ops += 1,
                c if c.is_ascii_alphabetic() || c == '_' => {
                    let mut word = String::from(c);
                    while let Some(d) = chars.peek().copied() {
                        if d.is_ascii_alphanumeric() || d == '_' || d == '\'' || d == '.' {
                            word.push(d);
                            chars.next();
                        } else {
                            break;
                        }
                    }
                    if word == "fun" {
                        ops += 1;
                    }
                    ops += word
                        .split('.')
                        .skip(1)
                        .filter(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
                        .count() as u64;
                }
                _ => {}
            }
        }
        Self {
            ops,
            depth: deepest,
        }
    }

    /// The measure of two texts in one declaration.
    pub(super) fn beside(self, other: Self) -> Self {
        Self {
            ops: self.ops.saturating_add(other.ops),
            depth: self.depth.max(other.depth),
        }
    }
}

/// One definition of the emitted module, as the generator sees it.
#[derive(Debug, Clone)]
pub(super) struct Definition<'a> {
    /// The fully qualified name.
    pub(super) name: &'a str,
    /// The facts of its binders, in order.
    pub(super) binders: &'a [FactId],
    /// The formulas of the specification it is the conjunction of.
    pub(super) formulas: &'a [FormulaId],
    /// The goal that is its body.
    pub(super) root: usize,
    /// The goal that is the definition applied to its binders.
    pub(super) app: usize,
}

/// Goals, front to back.
#[derive(Debug, Clone, Default)]
pub(super) struct Arena {
    nodes: Vec<Node>,
    /// The measure of each node written as a statement of its own.
    sizes: Vec<Measure>,
}

fn dangling() -> ProofError {
    ProofError::Formal(crate::formal::FormalError::Malformed {
        detail: "a goal refers to a node that is not before it".to_string(),
    })
}

impl Arena {
    pub(super) fn len(&self) -> usize {
        self.nodes.len()
    }

    fn node(&self, i: usize) -> Option<&Node> {
        self.nodes.get(i)
    }

    fn size(&self, i: usize) -> Option<Measure> {
        self.sizes.get(i).copied()
    }
}

/// An arena on top of another: the goals of one claim over the goals of
/// the definitions. Indices below `under.len()` are goals of `under`.
#[derive(Debug, Clone)]
pub(super) struct Goals<'a> {
    under: Option<&'a Arena>,
    over: Arena,
}

impl<'a> Goals<'a> {
    /// A fresh arena with nothing under it.
    pub(super) fn new() -> Self {
        Self {
            under: None,
            over: Arena::default(),
        }
    }

    /// A layer over `under`.
    pub(super) fn over(under: &'a Arena) -> Self {
        Self {
            under: Some(under),
            over: Arena::default(),
        }
    }

    /// The arena built with [`Goals::new`].
    pub(super) fn into_arena(self) -> Arena {
        self.over
    }

    fn base(&self) -> usize {
        self.under.map_or(0, Arena::len)
    }

    pub(super) fn len(&self) -> usize {
        self.base() + self.over.len()
    }

    pub(super) fn node(&self, i: usize) -> Option<&Node> {
        let base = self.base();
        if i < base {
            self.under.and_then(|u| u.node(i))
        } else {
            self.over.node(i - base)
        }
    }

    /// The measure of node `i` written as a statement.
    pub(super) fn size(&self, i: usize) -> Measure {
        let base = self.base();
        let found = if i < base {
            self.under.and_then(|u| u.size(i))
        } else {
            self.over.size(i - base)
        };
        found.unwrap_or_default()
    }

    /// Adds a node; its operands must be there already.
    pub(super) fn push(&mut self, node: Node) -> Result<usize, ProofError> {
        let index = self.len();
        let of = |i: usize| -> Result<Measure, ProofError> {
            if i < index {
                Ok(self.size(i))
            } else {
                Err(dangling())
            }
        };
        let pair = |left: usize, right: usize, spliced: bool| -> Result<Measure, ProofError> {
            let (l, r) = (of(left)?, of(right)?);
            // A spliced tail is written without its own pair of brackets.
            let cut = u64::from(spliced);
            Ok(Measure {
                ops: (2 + l.ops + r.ops).saturating_sub(cut),
                depth: 1 + l.depth.max(r.depth.saturating_sub(cut)),
            })
        };
        let size = match &node {
            Node::Const(_) | Node::Fact(_) => Measure::default(),
            Node::Atom { .. } => Measure { ops: 1, depth: 1 },
            Node::App { args, .. } => Measure {
                ops: u64::from(*args),
                depth: u64::from(*args),
            },
            Node::Not(a) => {
                let m = of(*a)?;
                Measure {
                    ops: 2 + m.ops,
                    depth: 1 + m.depth,
                }
            }
            Node::And {
                left,
                right,
                spliced,
            }
            | Node::Or {
                left,
                right,
                spliced,
            } => pair(*left, *right, *spliced)?,
            Node::Implies(a, b) | Node::Iff(a, b) => pair(*a, *b, false)?,
        };
        self.over.nodes.push(node);
        self.over.sizes.push(size);
        Ok(index)
    }

    /// The n-ary conjunction (`and`) or disjunction of `items`, as a chain
    /// nested to the right. One item is that item.
    pub(super) fn chain(&mut self, items: &[usize], and: bool) -> Result<usize, ProofError> {
        let mut rest = items.iter().rev().copied();
        let mut right = rest.next().ok_or_else(dangling)?;
        let mut spliced = false;
        for left in rest {
            right = self.push(if and {
                Node::And {
                    left,
                    right,
                    spliced,
                }
            } else {
                Node::Or {
                    left,
                    right,
                    spliced,
                }
            })?;
            spliced = true;
        }
        Ok(right)
    }

    /// Writes node `root` as a Lean proposition. `leaf` gives the text of
    /// a fact: the name of its binder, or the literal of a case.
    /// Iterative: the stack holds what is still to be written.
    pub(super) fn write<'t>(
        &self,
        root: usize,
        definitions: &[Definition<'_>],
        leaf: &dyn Fn(FactId) -> Option<&'t str>,
        out: &mut String,
    ) -> Result<(), ProofError> {
        enum Item {
            Node(usize, bool),
            Text(&'static str),
        }
        let mut stack = vec![Item::Node(root, false)];
        while let Some(item) = stack.pop() {
            let (node, bare) = match item {
                Item::Text(text) => {
                    out.push_str(text);
                    continue;
                }
                Item::Node(i, bare) => (self.node(i).ok_or_else(dangling)?, bare),
            };
            let mut pair = |left: usize, right: usize, spliced: bool, sign: &'static str| {
                if !bare {
                    out.push('(');
                    stack.push(Item::Text(")"));
                }
                stack.push(Item::Node(right, spliced));
                stack.push(Item::Text(sign));
                stack.push(Item::Node(left, false));
            };
            match node {
                Node::Const(value) => out.push_str(if *value { "True" } else { "False" }),
                Node::Fact(fact) => out.push_str(leaf(*fact).ok_or_else(dangling)?),
                Node::Atom {
                    test,
                    fact,
                    numeral,
                    rhs,
                } => {
                    let x = leaf(*fact).ok_or_else(dangling)?;
                    let _ = match test {
                        Test::Blt => write!(out, "(Nat.blt {numeral} {x} = {rhs})"),
                        Test::Beq => write!(out, "(Nat.beq {x} {numeral} = {rhs})"),
                    };
                }
                Node::Not(a) => {
                    out.push_str("(¬ ");
                    stack.push(Item::Text(")"));
                    stack.push(Item::Node(*a, false));
                }
                Node::And {
                    left,
                    right,
                    spliced,
                } => pair(*left, *right, *spliced, " ∧ "),
                Node::Or {
                    left,
                    right,
                    spliced,
                } => pair(*left, *right, *spliced, " ∨ "),
                Node::Implies(a, b) => pair(*a, *b, false, " → "),
                Node::Iff(a, b) => pair(*a, *b, false, " ↔ "),
                Node::App { definition, args } => {
                    let d = definitions.get(*definition).ok_or_else(dangling)?;
                    if *args {
                        out.push('(');
                    }
                    out.push_str(d.name);
                    for fact in d.binders {
                        out.push(' ');
                        out.push_str(leaf(*fact).ok_or_else(dangling)?);
                    }
                    if *args {
                        out.push(')');
                    }
                }
            }
        }
        Ok(())
    }
}
