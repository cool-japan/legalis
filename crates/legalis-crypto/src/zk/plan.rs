//! From a predicate to what is actually proven.
//!
//! A [`Predicate`] is lowered to a tree of AND / OR over *atoms*, each of
//! which is one sigma-protocol leaf, possibly with auxiliary commitments
//! and range-proof values:
//!
//! | Atom | Sigma leaf | Auxiliary commitments | Range values (64 bits) |
//! |---|---|---|---|
//! | knows `x` | `C = x*G + r*H` | | |
//! | `x = v` | `C - v*G = d*H` | | |
//! | `x != v` | `G = t*(C - v*G) + s*H` | | |
//! | `a = b` | `C_a - C_b = d*H` | | |
//! | `a != b` | `G = t*(C_a - C_b) + s*H` | | |
//! | `lo <= x <= hi` | `V - (C - lo*G) = d*H` | `V` (to `x - lo`) | `V`, and `(hi - lo)*G - V` unless the interval is the whole domain |
//! | `a <= b` (`a < b`) | `V1 - (C_a - min*G) = d1*H` and `V2 - (C_b - min*G) = d2*H` | `V1` (to `a - min`), `V2` (to `b - min`) | `V1`, `V2`, `V2 - V1` (`- G`) |
//! | never | `G = d*H` | | |
//!
//! Negation is pushed down first (`not (x >= 18)` becomes `x < 18`, `not
//! (p and q)` becomes `not p or not q`); `x < k`, `x <= k`, `x > k`, `x >=
//! k` become intervals inside the domain of the attribute's kind
//! (`[0, 2^64 - 1]` for unsigned, `[-2^63, 2^63 - 1]` for signed, amounts
//! and dates); membership becomes an OR of equalities, non-membership an
//! AND of inequalities.
//!
//! # Why intervals are proven on both sides
//!
//! A commitment hides a number modulo the group order `l` (about 2^252).
//! Proving only `x - lo` in `[0, 2^64)` would accept any `x` up to
//! `lo + 2^64 - 1`, which for a commitment made by a careless or dishonest
//! issuer need not be a value of the attribute's kind at all. Proving also
//! `hi - x` in `[0, 2^64)` pins `x` to the integers `lo..=hi`: the two
//! values are below 2^64 and add up to `hi - lo < 2^64`, far below `l`, so
//! no reduction modulo `l` can have happened. The same reasoning covers the
//! comparison of two attributes: both are shown to lie in the domain, then
//! their difference is shown to be non-negative.
//!
//! # Why range atoms work under OR
//!
//! A range proof cannot be simulated for one branch of an OR, so it is
//! never asked to carry the truth of a branch. The auxiliary commitment `V`
//! always holds an in-range number (the real `x - lo` when the comparison
//! is true, zero when it is false) and the aggregated range proof about
//! all auxiliary commitments is always true. What says "this comparison
//! holds" is the sigma leaf that links `V` to the attribute's commitment,
//! and that leaf is an ordinary OR branch: proven when true, simulated when
//! false. A verifier cannot tell the two cases apart, because `V` is a
//! fresh, perfectly hiding commitment either way.
//!
//! # A condition that can never hold
//!
//! `x < 0` for an unsigned attribute, or an interval with `low > high`, is
//! not an error: it is a branch nobody can take. It becomes a leaf asking
//! for the discrete logarithm of `G` to the base `H`, which nobody knows.
//! Alone it makes the statement unprovable; under an OR the other branches
//! still work.

use curve25519_dalek::scalar::Scalar;
use subtle::ConstantTimeEq;

use super::commitment::Opening;
use super::group::{Element, pedersen_commit, scalar_from_i128};
use super::predicate::{Comparison, Node as PredicateNode, Predicate};
use super::proof::ProverMode;
use super::sigma::engine::{Equation, Relation};
use super::sigma::relations;
use super::transcript::{ProverRng, ZkTranscript};
use super::value::{AttributeKind, AttributeValue};
use crate::error::{CryptoError, Result};

/// Largest number of 64-bit range values one statement proof carries.
pub(crate) const MAX_STATEMENT_RANGE_VALUES: usize = 64;

/// Largest number of atoms a statement may expand to (every value of a set
/// is one). Bounds the work of a verifier before it does any.
pub(crate) const MAX_STATEMENT_ATOMS: usize = 4096;

const WHAT: &str = "zk statement";

/// An attribute the statement refers to.
pub(crate) struct Attribute {
    pub(crate) name: String,
    pub(crate) kind: AttributeKind,
    pub(crate) element: Element,
}

/// One provable condition (see the module documentation).
pub(crate) enum Atom {
    Knows {
        attribute: usize,
    },
    Equals {
        attribute: usize,
        value: Scalar,
    },
    Differs {
        attribute: usize,
        value: Scalar,
    },
    Same {
        left: usize,
        right: usize,
    },
    Different {
        left: usize,
        right: usize,
    },
    /// `low <= x <= low + width`; `full` when that is the whole domain.
    Interval {
        attribute: usize,
        low: i128,
        width: u64,
        full: bool,
    },
    /// `smaller <= larger`, or `smaller < larger` when `strict`.
    Ordered {
        smaller: usize,
        larger: usize,
        minimum: i128,
        strict: bool,
    },
    Never,
}

/// The lowered predicate.
pub(crate) enum Node {
    Atom(Atom),
    And(Vec<Node>),
    Or(Vec<Node>),
}

/// A statement compiled against a set of commitments.
pub(crate) struct Plan {
    pub(crate) attributes: Vec<Attribute>,
    pub(crate) root: Node,
    pub(crate) aux_count: usize,
    pub(crate) range_count: usize,
}

/// The public side of an atom.
pub(crate) struct AtomStatement {
    pub(crate) relation: Relation,
    /// The commitments the range proof must cover for this atom.
    pub(crate) range: Vec<Element>,
}

/// The opening of an auxiliary commitment.
pub(crate) struct AuxOpening {
    /// The committed scalar.
    pub(crate) scalar: Scalar,
    /// The blinding factor.
    pub(crate) blinding: Scalar,
}

/// The prover's side of an atom.
pub(crate) struct AtomWitness {
    pub(crate) aux: Vec<AuxOpening>,
    /// The witness of the sigma leaf; `None` when the atom is false.
    pub(crate) witness: Option<Vec<Scalar>>,
    /// Value and blinding factor of every range commitment of the atom.
    pub(crate) range: Vec<(u64, Scalar)>,
}

struct Compiler<'a> {
    lookup: &'a dyn Fn(&str) -> Option<(AttributeKind, Element)>,
    attributes: Vec<Attribute>,
}

impl Compiler<'_> {
    /// The index of a named attribute, resolving it on first use.
    fn attribute(&mut self, name: &str) -> Result<usize> {
        if let Some(index) = self.attributes.iter().position(|a| a.name == name) {
            return Ok(index);
        }
        let (kind, element) = (self.lookup)(name).ok_or_else(|| {
            CryptoError::malformed(
                WHAT,
                format!("the attribute `{name}` is not among the committed attributes"),
            )
        })?;
        self.attributes.push(Attribute {
            name: name.to_owned(),
            kind,
            element,
        });
        Ok(self.attributes.len() - 1)
    }

    /// Checks that a constant has the kind of the attribute it is compared
    /// with.
    fn check_kind(&self, attribute: usize, value: &AttributeValue) -> Result<()> {
        let attribute = &self.attributes[attribute];
        if attribute.kind == value.kind() {
            Ok(())
        } else {
            Err(CryptoError::malformed(
                WHAT,
                format!(
                    "the attribute `{}` is of kind {}, the statement compares it with a {} value",
                    attribute.name,
                    attribute.kind,
                    value.kind()
                ),
            ))
        }
    }

    /// The integer domain of an attribute, or the reason it has no order.
    fn domain(&self, attribute: usize) -> Result<(i128, i128)> {
        let attribute = &self.attributes[attribute];
        attribute.kind.integer_domain().ok_or_else(|| {
            CryptoError::unsupported(format!(
                "an ordering comparison on the {} attribute `{}`",
                attribute.kind, attribute.name
            ))
        })
    }

    /// The integer of an ordered constant.
    fn integer(value: &AttributeValue) -> Result<i128> {
        value.integer().ok_or_else(|| {
            CryptoError::unsupported(format!(
                "an ordering comparison on a {} value",
                value.kind()
            ))
        })
    }

    /// `low <= x <= high` inside the attribute's domain.
    fn interval(&self, attribute: usize, low: i128, high: i128) -> Result<Node> {
        let (minimum, maximum) = self.domain(attribute)?;
        let (low, high) = (low.max(minimum), high.min(maximum));
        if low > high {
            return Ok(Node::Atom(Atom::Never));
        }
        let width = u64::try_from(high - low).map_err(|_| CryptoError::Internal {
            context: "interval wider than the domain",
        })?;
        Ok(Node::Atom(Atom::Interval {
            attribute,
            low,
            width,
            full: low == minimum && high == maximum,
        }))
    }

    fn lower(&mut self, predicate: &Predicate, negated: bool) -> Result<Node> {
        match &predicate.node {
            PredicateNode::Compare {
                attribute,
                op,
                value,
            } => {
                let index = self.attribute(attribute)?;
                self.check_kind(index, value)?;
                let op = if negated { op.negated() } else { *op };
                let (minimum, maximum) = match op {
                    Comparison::Equal => {
                        return Ok(Node::Atom(Atom::Equals {
                            attribute: index,
                            value: value.to_scalar()?,
                        }));
                    }
                    Comparison::NotEqual => {
                        return Ok(Node::Atom(Atom::Differs {
                            attribute: index,
                            value: value.to_scalar()?,
                        }));
                    }
                    _ => self.domain(index)?,
                };
                let bound = Self::integer(value)?;
                match op {
                    Comparison::Less => self.interval(index, minimum, bound - 1),
                    Comparison::LessOrEqual => self.interval(index, minimum, bound),
                    Comparison::Greater => self.interval(index, bound + 1, maximum),
                    _ => self.interval(index, bound, maximum),
                }
            }
            PredicateNode::Between {
                attribute,
                low,
                high,
            } => {
                let index = self.attribute(attribute)?;
                self.check_kind(index, low)?;
                self.check_kind(index, high)?;
                let (minimum, maximum) = self.domain(index)?;
                let (low, high) = (Self::integer(low)?, Self::integer(high)?);
                if negated {
                    Ok(Node::Or(vec![
                        self.interval(index, minimum, low - 1)?,
                        self.interval(index, high + 1, maximum)?,
                    ]))
                } else {
                    self.interval(index, low, high)
                }
            }
            PredicateNode::In { attribute, set } | PredicateNode::NotIn { attribute, set } => {
                let index = self.attribute(attribute)?;
                let member = matches!(predicate.node, PredicateNode::In { .. }) != negated;
                let mut children = Vec::with_capacity(set.len());
                for value in set {
                    self.check_kind(index, value)?;
                    let value = value.to_scalar()?;
                    children.push(Node::Atom(if member {
                        Atom::Equals {
                            attribute: index,
                            value,
                        }
                    } else {
                        Atom::Differs {
                            attribute: index,
                            value,
                        }
                    }));
                }
                Ok(if member {
                    Node::Or(children)
                } else {
                    Node::And(children)
                })
            }
            PredicateNode::CompareAttributes { left, op, right } => {
                let left = self.attribute(left)?;
                let right = self.attribute(right)?;
                let (l, r) = (&self.attributes[left], &self.attributes[right]);
                if l.kind != r.kind {
                    return Err(
                        if matches!(
                            (l.kind, r.kind),
                            (AttributeKind::Amount { .. }, AttributeKind::Amount { .. })
                        ) {
                            CryptoError::unsupported(format!(
                                "a comparison between amounts of different scales (`{}` is {}, `{}` is {})",
                                l.name, l.kind, r.name, r.kind
                            ))
                        } else {
                            CryptoError::malformed(
                                WHAT,
                                format!(
                                    "the attributes `{}` ({}) and `{}` ({}) are of different kinds",
                                    l.name, l.kind, r.name, r.kind
                                ),
                            )
                        },
                    );
                }
                let op = if negated { op.negated() } else { *op };
                let ordered = |smaller: usize, larger: usize, strict: bool, minimum: i128| {
                    Node::Atom(Atom::Ordered {
                        smaller,
                        larger,
                        minimum,
                        strict,
                    })
                };
                Ok(match op {
                    Comparison::Equal => Node::Atom(Atom::Same { left, right }),
                    Comparison::NotEqual => Node::Atom(Atom::Different { left, right }),
                    Comparison::LessOrEqual => ordered(left, right, false, self.domain(left)?.0),
                    Comparison::Less => ordered(left, right, true, self.domain(left)?.0),
                    Comparison::GreaterOrEqual => ordered(right, left, false, self.domain(left)?.0),
                    Comparison::Greater => ordered(right, left, true, self.domain(left)?.0),
                })
            }
            PredicateNode::Knows { attribute } => {
                if negated {
                    return Err(CryptoError::unsupported(
                        "the negation of a proof of knowledge",
                    ));
                }
                Ok(Node::Atom(Atom::Knows {
                    attribute: self.attribute(attribute)?,
                }))
            }
            PredicateNode::And(children) | PredicateNode::Or(children) => {
                let lowered = children
                    .iter()
                    .map(|child| self.lower(child, negated))
                    .collect::<Result<Vec<_>>>()?;
                let conjunction = matches!(predicate.node, PredicateNode::And(_)) != negated;
                Ok(if conjunction {
                    Node::And(lowered)
                } else {
                    Node::Or(lowered)
                })
            }
            PredicateNode::Not(child) => self.lower(child, !negated),
            PredicateNode::Unsupported { construct } => {
                Err(CryptoError::unsupported(construct.clone()))
            }
        }
    }
}

impl Node {
    fn count(&self, atoms: &mut usize, aux: &mut usize, range: &mut usize) {
        match self {
            Self::Atom(atom) => {
                *atoms += 1;
                *aux += atom.aux_count();
                *range += atom.range_count();
            }
            Self::And(children) | Self::Or(children) => {
                children
                    .iter()
                    .for_each(|child| child.count(atoms, aux, range));
            }
        }
    }
}

/// Compiles `predicate` against the commitments `lookup` knows.
///
/// # Errors
///
/// [`CryptoError::Malformed`] when an attribute is missing or of another
/// kind than the statement assumes; [`CryptoError::Unsupported`] for an
/// order on a kind without one; [`CryptoError::LimitExceeded`] when the
/// statement expands to more conditions or needs more range values than
/// one proof carries.
pub(crate) fn compile(
    predicate: &Predicate,
    lookup: &dyn Fn(&str) -> Option<(AttributeKind, Element)>,
) -> Result<Plan> {
    let mut compiler = Compiler {
        lookup,
        attributes: Vec::new(),
    };
    let root = compiler.lower(predicate, false)?;
    let (mut atoms, mut aux_count, mut range_count) = (0, 0, 0);
    root.count(&mut atoms, &mut aux_count, &mut range_count);
    if atoms > MAX_STATEMENT_ATOMS {
        return Err(CryptoError::limit(format!(
            "the statement expands to {atoms} conditions, one proof carries at most \
             {MAX_STATEMENT_ATOMS} (every value of a set counts as one)"
        )));
    }
    if range_count > MAX_STATEMENT_RANGE_VALUES {
        return Err(CryptoError::limit(format!(
            "the statement needs {range_count} range values, one proof carries at most \
             {MAX_STATEMENT_RANGE_VALUES} (two per comparison with a bound, three per comparison \
             of two attributes)"
        )));
    }
    Ok(Plan {
        attributes: compiler.attributes,
        root,
        aux_count,
        range_count,
    })
}

impl Plan {
    /// Absorbs the attributes the statement refers to, in ascending order
    /// of name: `attributes` (count), then `attribute-name`,
    /// `attribute-kind`, `attribute-commitment` for each.
    pub(crate) fn absorb_attributes(&self, transcript: &mut ZkTranscript) {
        let mut sorted: Vec<&Attribute> = self.attributes.iter().collect();
        sorted.sort_by(|a, b| a.name.cmp(&b.name));
        transcript.append_u64("attributes", sorted.len() as u64);
        for attribute in sorted {
            let mut kind = Vec::with_capacity(2);
            attribute.kind.encode(&mut kind);
            transcript.append_bytes("attribute-name", attribute.name.as_bytes());
            transcript.append_bytes("attribute-kind", &kind);
            transcript.append_point("attribute-commitment", &attribute.element.bytes);
        }
    }
}

impl Atom {
    /// Number of auxiliary commitments the atom adds to a proof.
    pub(crate) fn aux_count(&self) -> usize {
        match self {
            Self::Interval { .. } => 1,
            Self::Ordered { .. } => 2,
            _ => 0,
        }
    }

    /// Number of range values the atom adds to a proof.
    pub(crate) fn range_count(&self) -> usize {
        match self {
            Self::Interval { full: true, .. } => 1,
            Self::Interval { full: false, .. } => 2,
            Self::Ordered { .. } => 3,
            _ => 0,
        }
    }

    /// The relation and range commitments of the atom, given its auxiliary
    /// commitments.
    pub(crate) fn statement(
        &self,
        attributes: &[Attribute],
        aux: &[Element],
    ) -> Result<AtomStatement> {
        if aux.len() != self.aux_count() {
            return Err(CryptoError::Internal {
                context: "auxiliary commitments of a statement atom",
            });
        }
        let g = relations::g()?.point;
        let plain = |relation: Relation| AtomStatement {
            relation,
            range: Vec::new(),
        };
        Ok(match self {
            Self::Knows { attribute } => {
                plain(relations::opening(&attributes[*attribute].element)?)
            }
            Self::Equals { attribute, value } => plain(relations::blinding_only(
                attributes[*attribute].element.point - g * value,
            )?),
            Self::Differs { attribute, value } => plain(relations::nonzero(
                attributes[*attribute].element.point - g * value,
            )?),
            Self::Same { left, right } => plain(relations::blinding_only(
                attributes[*left].element.point - attributes[*right].element.point,
            )?),
            Self::Different { left, right } => plain(relations::nonzero(
                attributes[*left].element.point - attributes[*right].element.point,
            )?),
            Self::Interval {
                attribute,
                low,
                width,
                full,
            } => {
                let shifted = attributes[*attribute].element.point - g * scalar_from_i128(*low);
                let mut range = vec![aux[0]];
                if !full {
                    range.push(Element::new(g * Scalar::from(*width) - aux[0].point));
                }
                AtomStatement {
                    relation: relations::blinding_only(aux[0].point - shifted)?,
                    range,
                }
            }
            Self::Ordered {
                smaller,
                larger,
                minimum,
                strict,
            } => {
                let shift = g * scalar_from_i128(*minimum);
                let h = relations::h()?;
                let equation = |index: usize, aux: &Element, attribute: usize| Equation {
                    target: Element::new(aux.point - (attributes[attribute].element.point - shift)),
                    terms: vec![(index, h)],
                };
                let mut difference = aux[1].point - aux[0].point;
                if *strict {
                    difference -= g;
                }
                AtomStatement {
                    relation: Relation {
                        witnesses: 2,
                        equations: vec![
                            equation(0, &aux[0], *smaller),
                            equation(1, &aux[1], *larger),
                        ],
                    },
                    range: vec![aux[0], aux[1], Element::new(difference)],
                }
            }
            Self::Never => plain(relations::blinding_only(g)?),
        })
    }

    /// The prover's side: whether the atom holds for `openings` (indexed
    /// like the plan's attributes), the auxiliary openings and the witness
    /// of the sigma leaf.
    ///
    /// This branches on the truth of the atom, which is the same bit the
    /// prover reveals by producing a proof or refusing.
    pub(crate) fn witness(
        &self,
        openings: &[&Opening],
        prng: &mut ProverRng,
        mode: ProverMode,
    ) -> Result<AtomWitness> {
        let integer = |index: usize| -> Result<i128> {
            openings[index]
                .value()
                .integer()
                .ok_or(CryptoError::Internal {
                    context: "ordered attribute without an integer",
                })
        };
        let plain = |witness: Option<Vec<Scalar>>| AtomWitness {
            aux: Vec::new(),
            witness,
            range: Vec::new(),
        };
        // A leaf that is false has no witness; a prover that forges links
        // answers anyway.
        let unless_false =
            |holds: bool, witness: Vec<Scalar>| (holds || mode.forges_links()).then_some(witness);
        let nonzero = |value: Scalar, blinding: Scalar| {
            relations::nonzero_witness(&value, &blinding)
                .or_else(|| mode.forges_links().then(|| vec![Scalar::ONE, Scalar::ZERO]))
        };
        Ok(match self {
            Self::Knows { attribute } => {
                let o = openings[*attribute];
                plain(Some(vec![o.value_scalar, o.blinding]))
            }
            Self::Equals { attribute, value } => {
                let o = openings[*attribute];
                plain(unless_false(
                    bool::from(o.value_scalar.ct_eq(value)),
                    vec![o.blinding],
                ))
            }
            Self::Differs { attribute, value } => {
                let o = openings[*attribute];
                plain(nonzero(o.value_scalar - value, o.blinding))
            }
            Self::Same { left, right } => {
                let (l, r) = (openings[*left], openings[*right]);
                plain(unless_false(
                    bool::from(l.value_scalar.ct_eq(&r.value_scalar)),
                    vec![l.blinding - r.blinding],
                ))
            }
            Self::Different { left, right } => {
                let (l, r) = (openings[*left], openings[*right]);
                plain(nonzero(
                    l.value_scalar - r.value_scalar,
                    l.blinding - r.blinding,
                ))
            }
            Self::Interval {
                attribute,
                low,
                width,
                full,
            } => {
                let o = openings[*attribute];
                let offset = integer(*attribute)? - low;
                let holds = (0..=i128::from(*width)).contains(&offset);
                let blinding = prng.scalar()?;
                // The value the auxiliary commitment hides, and the bits
                // the range proof is run on. They are the same number
                // unless the prover is a test's cheat.
                let (scalar, bits) = if holds {
                    let e = offset as u64;
                    (Scalar::from(e), e)
                } else if mode.forges_ranges() {
                    (o.value_scalar - scalar_from_i128(*low), offset as u64)
                } else {
                    (Scalar::ZERO, 0)
                };
                let mut range = vec![(bits, blinding)];
                if !full {
                    range.push((width.wrapping_sub(bits), -blinding));
                }
                AtomWitness {
                    aux: vec![AuxOpening { scalar, blinding }],
                    witness: (holds || mode.forges_links() || mode.forges_ranges())
                        .then(|| vec![blinding - o.blinding]),
                    range,
                }
            }
            Self::Ordered {
                smaller,
                larger,
                minimum,
                strict,
            } => {
                let (s, l) = (openings[*smaller], openings[*larger]);
                let (a, b) = (integer(*smaller)? - minimum, integer(*larger)? - minimum);
                let gap = i128::from(*strict);
                let holds = a + gap <= b;
                let (blinding_a, blinding_b) = (prng.scalar()?, prng.scalar()?);
                // Offsets from the minimum of a 64-bit domain fit in u64.
                let (e_a, e_b, difference) = if holds || mode.forges_ranges() {
                    (a as u64, b as u64, (b - a - gap) as u64)
                } else {
                    (0, 1, 1 - gap as u64)
                };
                AtomWitness {
                    aux: vec![
                        AuxOpening {
                            scalar: Scalar::from(e_a),
                            blinding: blinding_a,
                        },
                        AuxOpening {
                            scalar: Scalar::from(e_b),
                            blinding: blinding_b,
                        },
                    ],
                    witness: (holds || mode.forges_links() || mode.forges_ranges())
                        .then(|| vec![blinding_a - s.blinding, blinding_b - l.blinding]),
                    range: vec![
                        (e_a, blinding_a),
                        (e_b, blinding_b),
                        (difference, blinding_b - blinding_a),
                    ],
                }
            }
            Self::Never => plain(mode.forges_links().then(|| vec![Scalar::ONE])),
        })
    }
}

/// The auxiliary commitment of an opening.
pub(crate) fn commit_aux(opening: &AuxOpening) -> Result<Element> {
    Ok(Element::new(pedersen_commit(
        &opening.scalar,
        &opening.blinding,
    )?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::zk::Witness;

    fn compile_for(predicate: Predicate, attributes: &[(&str, AttributeValue)]) -> Result<Plan> {
        let mut witness = Witness::new();
        for (name, value) in attributes {
            witness.commit(*name, value.clone())?;
        }
        let predicate = predicate.canonical()?;
        compile(&predicate, &|name| {
            witness.entry(name).map(|(c, o)| (o.kind(), *c.element()))
        })
    }

    fn describe(node: &Node) -> String {
        match node {
            Node::Atom(atom) => match atom {
                Atom::Knows { .. } => "knows".into(),
                Atom::Equals { .. } => "eq".into(),
                Atom::Differs { .. } => "ne".into(),
                Atom::Same { .. } => "same".into(),
                Atom::Different { .. } => "different".into(),
                Atom::Interval {
                    low, width, full, ..
                } => format!("[{low}+{width}{}]", if *full { " full" } else { "" }),
                Atom::Ordered {
                    smaller,
                    larger,
                    strict,
                    ..
                } => format!("{smaller}{}{larger}", if *strict { "<" } else { "<=" }),
                Atom::Never => "never".into(),
            },
            Node::And(children) => format!(
                "and({})",
                children.iter().map(describe).collect::<Vec<_>>().join(",")
            ),
            Node::Or(children) => format!(
                "or({})",
                children.iter().map(describe).collect::<Vec<_>>().join(",")
            ),
        }
    }

    fn lowered(predicate: Predicate, attributes: &[(&str, AttributeValue)]) -> String {
        describe(&compile_for(predicate, attributes).unwrap().root)
    }

    #[test]
    fn comparisons_become_intervals_inside_the_domain() {
        let n = [("n", AttributeValue::from(5u64))];
        let max = u64::MAX;
        assert_eq!(
            lowered(Predicate::at_least("n", 18u64), &n),
            format!("[18+{}]", max - 18)
        );
        assert_eq!(
            lowered(Predicate::greater_than("n", 18u64), &n),
            format!("[19+{}]", max - 19)
        );
        assert_eq!(lowered(Predicate::at_most("n", 18u64), &n), "[0+18]");
        assert_eq!(lowered(Predicate::less_than("n", 18u64), &n), "[0+17]");
        assert_eq!(lowered(Predicate::between("n", 3u64, 9u64), &n), "[3+6]");
        assert_eq!(
            lowered(Predicate::at_least("n", 0u64), &n),
            format!("[0+{max} full]")
        );
        assert_eq!(
            lowered(Predicate::at_most("n", max), &n),
            format!("[0+{max} full]")
        );
        assert_eq!(lowered(Predicate::less_than("n", 0u64), &n), "never");
        assert_eq!(lowered(Predicate::greater_than("n", max), &n), "never");
        assert_eq!(lowered(Predicate::between("n", 9u64, 3u64), &n), "never");

        let s = [("s", AttributeValue::from(-5i64))];
        let min = i128::from(i64::MIN);
        assert_eq!(
            lowered(Predicate::at_least("s", 0i64), &s),
            format!("[0+{}]", i64::MAX)
        );
        assert_eq!(
            lowered(Predicate::less_than("s", 0i64), &s),
            format!("[{min}+{}]", i64::MAX)
        );
        assert_eq!(
            lowered(Predicate::at_most("s", i64::MAX), &s),
            format!("[{min}+{max} full]")
        );
        assert_eq!(lowered(Predicate::less_than("s", i64::MIN), &s), "never");
        assert_eq!(lowered(Predicate::between("s", -3i64, 3i64), &s), "[-3+6]");
    }

    #[test]
    fn negation_is_pushed_down_to_the_atoms() {
        let n = [
            ("n", AttributeValue::from(5u64)),
            ("m", AttributeValue::from(6u64)),
            ("t", AttributeValue::from("x")),
        ];
        let max = u64::MAX;
        assert_eq!(
            lowered(Predicate::at_least("n", 18u64).negate(), &n),
            "[0+17]"
        );
        assert_eq!(lowered(Predicate::equals("n", 1u64).negate(), &n), "ne");
        assert_eq!(lowered(Predicate::not_equals("n", 1u64).negate(), &n), "eq");
        assert_eq!(
            lowered(Predicate::between("n", 3u64, 9u64).negate(), &n),
            format!("or([0+2],[10+{}])", max - 10)
        );
        assert_eq!(
            lowered(Predicate::between("n", 0u64, 9u64).negate(), &n),
            format!("or(never,[10+{}])", max - 10)
        );
        assert_eq!(lowered(Predicate::is_in("t", ["a", "b"]), &n), "or(eq,eq)");
        assert_eq!(
            lowered(Predicate::is_in("t", ["a", "b"]).negate(), &n),
            "and(ne,ne)"
        );
        assert_eq!(
            lowered(Predicate::not_in("t", ["a", "b"]), &n),
            "and(ne,ne)"
        );
        assert_eq!(
            lowered(Predicate::not_in("t", ["a"]).negate(), &n),
            "or(eq)"
        );
        assert_eq!(
            lowered(
                Predicate::equals("n", 1u64)
                    .and(Predicate::knows("t").or(Predicate::equals("m", 2u64))),
                &n
            ),
            "and(eq,or(knows,eq))"
        );
        assert_eq!(
            lowered(
                Predicate::equals("n", 1u64)
                    .and(Predicate::equals("t", "a").or(Predicate::equals("m", 2u64)))
                    .negate(),
                &n
            ),
            "or(ne,and(ne,ne))"
        );
        assert_eq!(
            lowered(Predicate::equals("n", 1u64).negate().negate(), &n),
            "eq"
        );
        // Attribute against attribute; indices are in order of first use.
        let cmp = |op| lowered(Predicate::compare_attributes("n", op, "m"), &n);
        assert_eq!(cmp(Comparison::Equal), "same");
        assert_eq!(cmp(Comparison::NotEqual), "different");
        assert_eq!(cmp(Comparison::LessOrEqual), "0<=1");
        assert_eq!(cmp(Comparison::Less), "0<1");
        assert_eq!(cmp(Comparison::GreaterOrEqual), "1<=0");
        assert_eq!(cmp(Comparison::Greater), "1<0");
        assert_eq!(
            lowered(
                Predicate::compare_attributes("n", Comparison::Less, "m").negate(),
                &n
            ),
            "1<=0"
        );
    }

    #[test]
    fn counts_and_limits() {
        let n = [
            ("n", AttributeValue::from(5u64)),
            ("m", AttributeValue::from(6u64)),
        ];
        let plan = compile_for(
            Predicate::all([
                Predicate::at_least("n", 1u64),
                Predicate::at_least("n", 0u64),
                Predicate::compare_attributes("n", Comparison::Less, "m"),
                Predicate::equals("m", 6u64),
            ]),
            &n,
        )
        .unwrap();
        assert_eq!((plan.aux_count, plan.range_count), (4, 6));
        assert_eq!(plan.attributes.len(), 2);
        let exactly = Predicate::all((0..32u64).map(|i| Predicate::at_least("n", i + 1)));
        assert_eq!(compile_for(exactly, &n).unwrap().range_count, 64);
        let over = Predicate::all((0..33u64).map(|i| Predicate::at_least("n", i + 1)));
        assert!(compile_for(over, &n).err().unwrap().is_limit_exceeded());
        // Sets count by their size: 16 sets of 256 values fit, 17 do not.
        let set = || Predicate::is_in("n", (0..256u64).collect::<Vec<_>>());
        let fits = Predicate::any((0..16).map(|_| set()));
        assert!(compile_for(fits, &n).is_ok());
        let too_many = Predicate::any((0..17).map(|_| set()));
        let error = compile_for(too_many, &n).err().unwrap();
        assert!(
            error.is_limit_exceeded() && error.to_string().contains("4352"),
            "{error}"
        );
    }

    #[test]
    fn kinds_must_fit() {
        let attributes = [
            ("n", AttributeValue::from(5u64)),
            ("s", AttributeValue::from(5i64)),
            ("t", AttributeValue::from("x")),
            (
                "a2",
                AttributeValue::Amount {
                    minor_units: 1,
                    scale: 2,
                },
            ),
            (
                "a3",
                AttributeValue::Amount {
                    minor_units: 1,
                    scale: 3,
                },
            ),
        ];
        let error = |p: Predicate| compile_for(p, &attributes).err().unwrap();
        assert!(error(Predicate::equals("n", 5i64)).is_malformed());
        assert!(error(Predicate::equals("missing", 5i64)).is_malformed());
        assert!(error(Predicate::is_in("n", ["a"])).is_malformed());
        assert!(error(Predicate::between("s", 1u64, 2u64)).is_malformed());
        assert!(
            error(Predicate::equals(
                "a2",
                AttributeValue::Amount {
                    minor_units: 1,
                    scale: 3
                }
            ))
            .is_malformed()
        );
        assert!(error(Predicate::compare_attributes("n", Comparison::Equal, "s")).is_malformed());
        let scales = error(Predicate::compare_attributes("a2", Comparison::Less, "a3"));
        assert!(
            scales.is_unsupported() && scales.to_string().contains("scales"),
            "{scales}"
        );
        let text = error(Predicate::compare_attributes("t", Comparison::Less, "t"));
        assert!(
            text.is_unsupported() && text.to_string().contains("text"),
            "{text}"
        );
    }
}
