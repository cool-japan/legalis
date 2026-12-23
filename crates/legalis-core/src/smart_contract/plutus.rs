//! Cardano: an Untyped Plutus Core (UPLC) spending validator.
//!
//! The validator takes the three arguments of a Plutus V1/V2 spending
//! validator (datum, redeemer, script context) and reads only the
//! redeemer, which must be the `Data` list `[I age, I income, I day,
//! I flags]` with exactly four entries: `age` in `0..=u32::MAX`, `income`
//! in `0..=u64::MAX`, `day` (days since 1970-01-01) in `0..=u32::MAX` and
//! `flags` a bit mask in `0..2^64` (bit `i` = flag `i`). It returns `()`
//! when the statute applies and fails (`error`) otherwise, including for a
//! malformed redeemer.
//!
//! The output is the program in the UPLC text syntax and its `flat`
//! encoding (the bytes that, wrapped in a CBOR byte string, are the
//! on-chain script), language version 1.0.0. Only builtins of the first
//! Plutus batch are used.

use super::ir::{Expr, Lowered};
use super::{CompilationError, CompiledContract, ContractPlatform};
use crate::{ComparisonOp, Statute};

/// The builtins a validator uses, with their `flat` tags.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Builtin {
    DivideInteger,
    ModInteger,
    EqualsInteger,
    LessThanInteger,
    LessThanEqualsInteger,
    IfThenElse,
    HeadList,
    TailList,
    NullList,
    UnListData,
    UnIData,
}

impl Builtin {
    /// Every builtin, for decoders.
    #[cfg(test)]
    pub(crate) const ALL: [Builtin; 11] = [
        Builtin::DivideInteger,
        Builtin::ModInteger,
        Builtin::EqualsInteger,
        Builtin::LessThanInteger,
        Builtin::LessThanEqualsInteger,
        Builtin::IfThenElse,
        Builtin::HeadList,
        Builtin::TailList,
        Builtin::NullList,
        Builtin::UnListData,
        Builtin::UnIData,
    ];

    /// The 7-bit `flat` tag (the index in the Plutus builtin list).
    pub(crate) fn tag(self) -> u8 {
        match self {
            Builtin::DivideInteger => 3,
            Builtin::ModInteger => 6,
            Builtin::EqualsInteger => 7,
            Builtin::LessThanInteger => 8,
            Builtin::LessThanEqualsInteger => 9,
            Builtin::IfThenElse => 26,
            Builtin::HeadList => 33,
            Builtin::TailList => 34,
            Builtin::NullList => 35,
            Builtin::UnListData => 44,
            Builtin::UnIData => 45,
        }
    }

    /// The name in the text syntax.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Builtin::DivideInteger => "divideInteger",
            Builtin::ModInteger => "modInteger",
            Builtin::EqualsInteger => "equalsInteger",
            Builtin::LessThanInteger => "lessThanInteger",
            Builtin::LessThanEqualsInteger => "lessThanEqualsInteger",
            Builtin::IfThenElse => "ifThenElse",
            Builtin::HeadList => "headList",
            Builtin::TailList => "tailList",
            Builtin::NullList => "nullList",
            Builtin::UnListData => "unListData",
            Builtin::UnIData => "unIData",
        }
    }

    /// The number of type arguments (`force`s) the builtin takes.
    pub(crate) fn forces(self) -> usize {
        match self {
            Builtin::IfThenElse | Builtin::HeadList | Builtin::TailList | Builtin::NullList => 1,
            _ => 0,
        }
    }
}

/// A UPLC term with de Bruijn indices (`Var(1)` is the nearest binder).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Term {
    Var(u64),
    Lam(Box<Term>),
    App(Box<Term>, Box<Term>),
    Delay(Box<Term>),
    Force(Box<Term>),
    Builtin(Builtin),
    Int(i128),
    Bool(bool),
    Unit,
    Error,
}

fn app(f: Term, args: impl IntoIterator<Item = Term>) -> Term {
    args.into_iter()
        .fold(f, |f, a| Term::App(Box::new(f), Box::new(a)))
}

fn lam(body: Term) -> Term {
    Term::Lam(Box::new(body))
}

fn delay(t: Term) -> Term {
    Term::Delay(Box::new(t))
}

fn force(t: Term) -> Term {
    Term::Force(Box::new(t))
}

/// A builtin with its type arguments applied.
fn builtin(b: Builtin) -> Term {
    (0..b.forces()).fold(Term::Builtin(b), |t, _| force(t))
}

fn call(b: Builtin, args: impl IntoIterator<Item = Term>) -> Term {
    app(builtin(b), args)
}

/// `if c then t else e` with both branches evaluated lazily.
fn lazy_if(c: Term, t: Term, e: Term) -> Term {
    force(call(Builtin::IfThenElse, [c, delay(t), delay(e)]))
}

fn and(a: Term, b: Term) -> Term {
    lazy_if(a, b, Term::Bool(false))
}

fn not(a: Term) -> Term {
    call(
        Builtin::IfThenElse,
        [a, Term::Bool(false), Term::Bool(true)],
    )
}

/// `x op c` for an integer variable `x` and constant `c`.
fn compare(op: ComparisonOp, x: Term, c: i128) -> Term {
    let c = Term::Int(c);
    match op {
        ComparisonOp::Equal => call(Builtin::EqualsInteger, [x, c]),
        ComparisonOp::NotEqual => not(call(Builtin::EqualsInteger, [x, c])),
        ComparisonOp::GreaterThan => call(Builtin::LessThanInteger, [c, x]),
        ComparisonOp::GreaterOrEqual => call(Builtin::LessThanEqualsInteger, [c, x]),
        ComparisonOp::LessThan => call(Builtin::LessThanInteger, [x, c]),
        ComparisonOp::LessOrEqual => call(Builtin::LessThanEqualsInteger, [x, c]),
    }
}

/// `lo <= x <= hi`.
fn within(x: impl Fn() -> Term, lo: i128, hi: i128) -> Term {
    and(
        compare(ComparisonOp::GreaterOrEqual, x(), lo),
        compare(ComparisonOp::LessOrEqual, x(), hi),
    )
}

// De Bruijn indices of the inputs in the decision body (binders, outermost
// first: datum, redeemer, context, fields, age, income, day, flags).
const AGE: u64 = 4;
const INCOME: u64 = 3;
const DAY: u64 = 2;
const FLAGS: u64 = 1;

fn decision(e: &Expr) -> Term {
    match e {
        Expr::Const(b) => Term::Bool(*b),
        Expr::Age(op, v) => compare(*op, Term::Var(AGE), i128::from(*v)),
        Expr::Income(op, v) => compare(*op, Term::Var(INCOME), i128::from(*v)),
        Expr::Day(op, v) => compare(*op, Term::Var(DAY), i128::from(*v)),
        Expr::Flag(i) => {
            // (flags / 2^i) mod 2 == 1; i < 64.
            let power = 1i128 << (*i).min(127);
            let shifted = call(Builtin::DivideInteger, [Term::Var(FLAGS), Term::Int(power)]);
            let bit = call(Builtin::ModInteger, [shifted, Term::Int(2)]);
            call(Builtin::EqualsInteger, [bit, Term::Int(1)])
        }
        Expr::And(a, b) => and(decision(a), decision(b)),
        Expr::Or(a, b) => lazy_if(decision(a), Term::Bool(true), decision(b)),
        Expr::Not(a) => not(decision(a)),
    }
}

/// The validator program of `lowered`.
pub(crate) fn validator(lowered: &Lowered) -> Term {
    let u32_max = i128::from(u32::MAX);
    let u64_max = i128::from(u64::MAX);
    let checks = [
        within(|| Term::Var(AGE), 0, u32_max),
        within(|| Term::Var(INCOME), 0, u64_max),
        within(|| Term::Var(DAY), 0, u32_max),
        within(|| Term::Var(FLAGS), 0, u64_max),
    ];
    let condition = checks
        .into_iter()
        .rev()
        .fold(decision(&lowered.expr), |rest, check| and(check, rest));
    let body = lazy_if(condition, Term::Unit, Term::Error);
    let inputs = lam(lam(lam(lam(body))));

    // Under the `fields` binder: fields = Var(1).
    let tails = |n: usize| (0..n).fold(Term::Var(1), |t, _| call(Builtin::TailList, [t]));
    let field = |n: usize| call(Builtin::UnIData, [call(Builtin::HeadList, [tails(n)])]);
    let exactly_four = call(Builtin::NullList, [tails(4)]);
    let decode = lazy_if(
        exactly_four,
        app(inputs, [field(0), field(1), field(2), field(3)]),
        Term::Error,
    );
    // datum, redeemer, context; redeemer = Var(2) under the context binder.
    lam(lam(lam(app(
        lam(decode),
        [call(Builtin::UnListData, [Term::Var(2)])],
    ))))
}

// ----------------------------------------------------------------- text --

/// The program in the UPLC text syntax; binders are named `x0`, `x1`, ...
/// by depth.
pub(crate) fn text(version: (u64, u64, u64), term: &Term) -> String {
    let mut out = format!("(program {}.{}.{} ", version.0, version.1, version.2);
    print_term(term, 0, &mut out);
    out.push_str(")\n");
    out
}

fn print_term(t: &Term, depth: u64, out: &mut String) {
    match t {
        Term::Var(i) => out.push_str(&format!("x{}", depth.saturating_sub(*i))),
        Term::Lam(body) => {
            out.push_str(&format!("(lam x{depth} "));
            print_term(body, depth + 1, out);
            out.push(')');
        }
        Term::App(f, a) => {
            out.push('[');
            print_term(f, depth, out);
            out.push(' ');
            print_term(a, depth, out);
            out.push(']');
        }
        Term::Delay(t) => {
            out.push_str("(delay ");
            print_term(t, depth, out);
            out.push(')');
        }
        Term::Force(t) => {
            out.push_str("(force ");
            print_term(t, depth, out);
            out.push(')');
        }
        Term::Builtin(b) => out.push_str(&format!("(builtin {})", b.name())),
        Term::Int(n) => out.push_str(&format!("(con integer {n})")),
        Term::Bool(b) => out.push_str(if *b {
            "(con bool True)"
        } else {
            "(con bool False)"
        }),
        Term::Unit => out.push_str("(con unit ())"),
        Term::Error => out.push_str("(error)"),
    }
}

// ----------------------------------------------------------------- flat --

/// A big-endian bit writer (the most significant bit of a byte first).
#[derive(Default)]
struct Bits {
    bytes: Vec<u8>,
    used: u8,
}

impl Bits {
    fn bit(&mut self, b: bool) {
        if self.used == 0 {
            self.bytes.push(0);
        }
        if b && let Some(last) = self.bytes.last_mut() {
            *last |= 0x80 >> self.used;
        }
        self.used = (self.used + 1) % 8;
    }

    /// The low `width` bits of `v`, most significant first.
    fn bits(&mut self, width: u32, v: u64) {
        for i in (0..width).rev() {
            self.bit((v >> i) & 1 == 1);
        }
    }

    /// A natural number: 7-bit groups, least significant first, each
    /// preceded by a "more follows" bit.
    fn natural(&mut self, mut n: u128) {
        loop {
            let group = (n & 0x7f) as u64;
            n >>= 7;
            self.bit(n != 0);
            self.bits(7, group);
            if n == 0 {
                break;
            }
        }
    }

    /// Zig-zag encoded integer.
    fn integer(&mut self, n: i128) {
        let zigzag = ((n << 1) ^ (n >> 127)).cast_unsigned();
        self.natural(zigzag);
    }

    /// Pads with `0…01` to the next byte boundary (a whole byte when
    /// already aligned).
    fn finish(mut self) -> Vec<u8> {
        while self.used != 7 {
            self.bit(false);
        }
        self.bit(true);
        self.bytes
    }
}

fn encode_term(t: &Term, w: &mut Bits) {
    let constant = |w: &mut Bits, type_tag: u64| {
        w.bits(4, 4);
        w.bit(true);
        w.bits(4, type_tag);
        w.bit(false);
    };
    match t {
        Term::Var(i) => {
            w.bits(4, 0);
            w.natural(u128::from(*i));
        }
        Term::Delay(t) => {
            w.bits(4, 1);
            encode_term(t, w);
        }
        Term::Lam(body) => {
            w.bits(4, 2);
            encode_term(body, w);
        }
        Term::App(f, a) => {
            w.bits(4, 3);
            encode_term(f, w);
            encode_term(a, w);
        }
        Term::Int(n) => {
            constant(w, 0);
            w.integer(*n);
        }
        Term::Unit => constant(w, 3),
        Term::Bool(b) => {
            constant(w, 4);
            w.bit(*b);
        }
        Term::Force(t) => {
            w.bits(4, 5);
            encode_term(t, w);
        }
        Term::Error => w.bits(4, 6),
        Term::Builtin(b) => {
            w.bits(4, 7);
            w.bits(7, u64::from(b.tag()));
        }
    }
}

/// The `flat` encoding of a program.
pub(crate) fn flat(version: (u64, u64, u64), term: &Term) -> Vec<u8> {
    let mut w = Bits::default();
    w.natural(u128::from(version.0));
    w.natural(u128::from(version.1));
    w.natural(u128::from(version.2));
    encode_term(term, &mut w);
    w.finish()
}

/// UPLC language version of the output.
pub(crate) const VERSION: (u64, u64, u64) = (1, 0, 0);

pub(crate) fn cardano(
    statute: &Statute,
    lowered: &Lowered,
    _comments: bool,
) -> Result<CompiledContract, CompilationError> {
    let program = validator(lowered);
    let flags: Vec<String> = lowered.inputs.flags.iter().map(|f| f.describe()).collect();
    let interface = serde_json::json!({
        "statute": statute.id,
        "title": statute.title,
        "kind": "spending validator (datum, redeemer, context)",
        "plutus_version": "1.0.0",
        "redeemer": ["I age", "I income", "I current_day", "I flags"],
        "flags": flags,
        "succeeds_when": "the statute applies",
    });
    let abi = serde_json::to_string_pretty(&interface)
        .map_err(|e| CompilationError::InvalidStructure(format!("interface encoding: {e}")))?;
    Ok(
        CompiledContract::new(ContractPlatform::Cardano, text(VERSION, &program))
            .with_bytecode(flat(VERSION, &program))
            .with_abi(abi),
    )
}
