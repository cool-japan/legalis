//! An Untyped Plutus Core machine for the tests, written from the Plutus
//! Core specification and independent of the compiler's printer and
//! encoder: a `flat` decoder, a parser of the text syntax (names resolved
//! to de Bruijn indices) and an environment-based evaluator with the
//! builtin semantics (floor division, `force` counting, strict builtin
//! arguments, `error` on a malformed argument).

use crate::smart_contract::plutus::{Builtin, Term};
use std::rc::Rc;

// --------------------------------------------------------------- flat --

struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl Reader<'_> {
    fn bit(&mut self) -> Result<bool, String> {
        let byte = self
            .bytes
            .get(self.pos / 8)
            .ok_or_else(|| "end of input".to_string())?;
        let b = byte & (0x80 >> (self.pos % 8)) != 0;
        self.pos += 1;
        Ok(b)
    }

    fn bits(&mut self, width: u32) -> Result<u64, String> {
        let mut v = 0;
        for _ in 0..width {
            v = (v << 1) | u64::from(self.bit()?);
        }
        Ok(v)
    }

    fn natural(&mut self) -> Result<u128, String> {
        let mut n = 0u128;
        let mut shift = 0;
        loop {
            let more = self.bit()?;
            let group = u128::from(self.bits(7)?);
            if shift > 120 {
                return Err("natural too large".into());
            }
            n |= group << shift;
            shift += 7;
            if !more {
                return Ok(n);
            }
        }
    }

    fn integer(&mut self) -> Result<i128, String> {
        let z = self.natural()?;
        let magnitude = (z >> 1).cast_signed();
        Ok(if z & 1 == 1 {
            -magnitude - 1
        } else {
            magnitude
        })
    }

    fn term(&mut self) -> Result<Term, String> {
        Ok(match self.bits(4)? {
            0 => Term::Var(u64::try_from(self.natural()?).map_err(|e| e.to_string())?),
            1 => Term::Delay(Box::new(self.term()?)),
            2 => Term::Lam(Box::new(self.term()?)),
            3 => {
                let f = self.term()?;
                Term::App(Box::new(f), Box::new(self.term()?))
            }
            4 => {
                let mut tags = Vec::new();
                while self.bit()? {
                    tags.push(self.bits(4)?);
                }
                match tags.as_slice() {
                    [0] => Term::Int(self.integer()?),
                    [3] => Term::Unit,
                    [4] => Term::Bool(self.bit()?),
                    other => return Err(format!("constant type {other:?}")),
                }
            }
            5 => Term::Force(Box::new(self.term()?)),
            6 => Term::Error,
            7 => {
                let tag = self.bits(7)?;
                let b = Builtin::ALL
                    .into_iter()
                    .find(|b| u64::from(b.tag()) == tag)
                    .ok_or_else(|| format!("builtin {tag}"))?;
                Term::Builtin(b)
            }
            other => return Err(format!("term tag {other}")),
        })
    }
}

/// Decodes a `flat` program: version and term, then the `0…01` filler
/// ending exactly at the end of the input.
pub(super) fn decode(bytes: &[u8]) -> Result<((u128, u128, u128), Term), String> {
    let mut r = Reader { bytes, pos: 0 };
    let version = (r.natural()?, r.natural()?, r.natural()?);
    let term = r.term()?;
    while !r.bit()? {}
    if !r.pos.is_multiple_of(8) || r.pos / 8 != bytes.len() {
        return Err("bad filler or trailing bytes".into());
    }
    Ok((version, term))
}

// --------------------------------------------------------------- text --

fn tokens(src: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for ch in src.chars() {
        if matches!(ch, '(' | ')' | '[' | ']') || ch.is_whitespace() {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            if !ch.is_whitespace() {
                out.push(ch.to_string());
            }
        } else {
            cur.push(ch);
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

struct Parser {
    toks: Vec<String>,
    pos: usize,
    scope: Vec<String>,
}

impl Parser {
    fn next(&mut self) -> Result<String, String> {
        let t = self
            .toks
            .get(self.pos)
            .cloned()
            .ok_or_else(|| "end of text".to_string())?;
        self.pos += 1;
        Ok(t)
    }

    fn expect(&mut self, want: &str) -> Result<(), String> {
        let got = self.next()?;
        if got == want {
            Ok(())
        } else {
            Err(format!("expected {want}, got {got}"))
        }
    }

    fn term(&mut self) -> Result<Term, String> {
        let t = self.next()?;
        match t.as_str() {
            "[" => {
                let mut f = self.term()?;
                let mut any = false;
                while self.toks.get(self.pos).map(String::as_str) != Some("]") {
                    f = Term::App(Box::new(f), Box::new(self.term()?));
                    any = true;
                }
                self.expect("]")?;
                if !any {
                    return Err("application without argument".into());
                }
                Ok(f)
            }
            "(" => {
                let kw = self.next()?;
                let term = match kw.as_str() {
                    "lam" => {
                        let name = self.next()?;
                        self.scope.push(name);
                        let body = self.term()?;
                        self.scope.pop();
                        Term::Lam(Box::new(body))
                    }
                    "delay" => Term::Delay(Box::new(self.term()?)),
                    "force" => Term::Force(Box::new(self.term()?)),
                    "error" => Term::Error,
                    "builtin" => {
                        let name = self.next()?;
                        Term::Builtin(
                            Builtin::ALL
                                .into_iter()
                                .find(|b| b.name() == name)
                                .ok_or_else(|| format!("builtin {name}"))?,
                        )
                    }
                    "con" => match self.next()?.as_str() {
                        "integer" => Term::Int(self.next()?.parse().map_err(|e| format!("{e}"))?),
                        "bool" => match self.next()?.as_str() {
                            "True" => Term::Bool(true),
                            "False" => Term::Bool(false),
                            other => return Err(format!("bool {other}")),
                        },
                        "unit" => {
                            self.expect("(")?;
                            self.expect(")")?;
                            Term::Unit
                        }
                        other => return Err(format!("constant type {other}")),
                    },
                    other => return Err(format!("keyword {other}")),
                };
                self.expect(")")?;
                Ok(term)
            }
            name => {
                let i = self
                    .scope
                    .iter()
                    .rev()
                    .position(|n| n == name)
                    .ok_or_else(|| format!("unbound {name}"))?;
                Ok(Term::Var(i as u64 + 1))
            }
        }
    }
}

/// Parses `(program a.b.c term)`.
pub(super) fn parse(src: &str) -> Result<(String, Term), String> {
    let mut p = Parser {
        toks: tokens(src),
        pos: 0,
        scope: Vec::new(),
    };
    p.expect("(")?;
    p.expect("program")?;
    let version = p.next()?;
    let term = p.term()?;
    p.expect(")")?;
    if p.pos != p.toks.len() {
        return Err("trailing text".into());
    }
    Ok((version, term))
}

// ----------------------------------------------------------- evaluate --

/// `Data` values the tests pass.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Data {
    Constr(u64, Vec<Data>),
    List(Vec<Data>),
    I(i128),
    B(Vec<u8>),
}

#[derive(Debug, Clone)]
enum Value {
    Int(i128),
    Bool(bool),
    Unit,
    Data(Data),
    List(Rc<Vec<Data>>),
    Lam(Rc<Term>, Env),
    Delay(Rc<Term>, Env),
    Builtin(Builtin, usize, Vec<Value>),
}

type Env = Rc<Vec<Value>>;

fn arity(b: Builtin) -> usize {
    match b {
        Builtin::IfThenElse => 3,
        Builtin::DivideInteger
        | Builtin::ModInteger
        | Builtin::EqualsInteger
        | Builtin::LessThanInteger
        | Builtin::LessThanEqualsInteger => 2,
        Builtin::HeadList
        | Builtin::TailList
        | Builtin::NullList
        | Builtin::UnListData
        | Builtin::UnIData => 1,
    }
}

fn int(v: &Value) -> Result<i128, String> {
    match v {
        Value::Int(n) => Ok(*n),
        other => Err(format!("not an integer: {other:?}")),
    }
}

fn list(v: &Value) -> Result<Rc<Vec<Data>>, String> {
    match v {
        Value::List(l) => Ok(l.clone()),
        other => Err(format!("not a list: {other:?}")),
    }
}

fn floor_div(a: i128, b: i128) -> Result<i128, String> {
    if b == 0 {
        return Err("division by zero".into());
    }
    let q = a / b;
    Ok(if (a % b != 0) && ((a < 0) != (b < 0)) {
        q - 1
    } else {
        q
    })
}

fn run_builtin(b: Builtin, args: &[Value]) -> Result<Value, String> {
    Ok(match b {
        Builtin::DivideInteger => Value::Int(floor_div(int(&args[0])?, int(&args[1])?)?),
        Builtin::ModInteger => {
            let (a, d) = (int(&args[0])?, int(&args[1])?);
            Value::Int(a - d * floor_div(a, d)?)
        }
        Builtin::EqualsInteger => Value::Bool(int(&args[0])? == int(&args[1])?),
        Builtin::LessThanInteger => Value::Bool(int(&args[0])? < int(&args[1])?),
        Builtin::LessThanEqualsInteger => Value::Bool(int(&args[0])? <= int(&args[1])?),
        Builtin::IfThenElse => match &args[0] {
            Value::Bool(true) => args[1].clone(),
            Value::Bool(false) => args[2].clone(),
            other => return Err(format!("ifThenElse on {other:?}")),
        },
        Builtin::HeadList => Value::Data(
            list(&args[0])?
                .first()
                .cloned()
                .ok_or_else(|| "headList []".to_string())?,
        ),
        Builtin::TailList => {
            let l = list(&args[0])?;
            if l.is_empty() {
                return Err("tailList []".into());
            }
            Value::List(Rc::new(l[1..].to_vec()))
        }
        Builtin::NullList => Value::Bool(list(&args[0])?.is_empty()),
        Builtin::UnListData => match &args[0] {
            Value::Data(Data::List(l)) => Value::List(Rc::new(l.clone())),
            other => return Err(format!("unListData on {other:?}")),
        },
        Builtin::UnIData => match &args[0] {
            Value::Data(Data::I(n)) => Value::Int(*n),
            other => return Err(format!("unIData on {other:?}")),
        },
    })
}

fn apply(f: Value, a: Value, budget: &mut u64) -> Result<Value, String> {
    match f {
        Value::Lam(body, env) => {
            let mut env = (*env).clone();
            env.push(a);
            eval(&body, &Rc::new(env), budget)
        }
        Value::Builtin(b, forces, mut args) => {
            if forces != b.forces() {
                return Err(format!("{} applied before its type arguments", b.name()));
            }
            args.push(a);
            if args.len() == arity(b) {
                run_builtin(b, &args)
            } else {
                Ok(Value::Builtin(b, forces, args))
            }
        }
        other => Err(format!("applying {other:?}")),
    }
}

fn eval(t: &Term, env: &Env, budget: &mut u64) -> Result<Value, String> {
    *budget = budget
        .checked_sub(1)
        .ok_or_else(|| "budget exhausted".to_string())?;
    match t {
        Term::Var(i) => {
            let i = usize::try_from(*i).map_err(|e| e.to_string())?;
            if i == 0 || i > env.len() {
                return Err(format!("free variable {i}"));
            }
            Ok(env[env.len() - i].clone())
        }
        Term::Lam(body) => Ok(Value::Lam(Rc::new((**body).clone()), env.clone())),
        Term::Delay(body) => Ok(Value::Delay(Rc::new((**body).clone()), env.clone())),
        Term::App(f, a) => {
            let f = eval(f, env, budget)?;
            let a = eval(a, env, budget)?;
            apply(f, a, budget)
        }
        Term::Force(inner) => match eval(inner, env, budget)? {
            Value::Delay(body, env) => eval(&body, &env, budget),
            Value::Builtin(b, forces, args) if args.is_empty() && forces < b.forces() => {
                Ok(Value::Builtin(b, forces + 1, args))
            }
            other => Err(format!("forcing {other:?}")),
        },
        Term::Builtin(b) => Ok(Value::Builtin(*b, 0, Vec::new())),
        Term::Int(n) => Ok(Value::Int(*n)),
        Term::Bool(b) => Ok(Value::Bool(*b)),
        Term::Unit => Ok(Value::Unit),
        Term::Error => Err("error".into()),
    }
}

/// Runs a spending validator on (datum, redeemer, context): `Ok(())` when
/// it succeeds, `Err` with the reason when it fails.
pub(super) fn run_validator(program: &Term, redeemer: Data) -> Result<(), String> {
    let mut budget = 10_000_000u64;
    let mut v = eval(program, &Rc::new(Vec::new()), &mut budget)?;
    let datum = Data::Constr(0, Vec::new());
    let context = Data::B(b"context".to_vec());
    for arg in [datum, redeemer, context] {
        v = apply(v, Value::Data(arg), &mut budget)?;
    }
    match v {
        Value::Unit => Ok(()),
        other => Err(format!("validator returned {other:?}")),
    }
}

/// The redeemer of a call.
pub(super) fn redeemer(age: i128, income: i128, day: i128, flags: i128) -> Data {
    Data::List(vec![
        Data::I(age),
        Data::I(income),
        Data::I(day),
        Data::I(flags),
    ])
}
