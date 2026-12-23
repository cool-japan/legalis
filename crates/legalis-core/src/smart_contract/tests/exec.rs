//! Executors for the compiled contracts, written from the platform
//! definitions and independent of the compiler:
//!
//! * WebAssembly: the wasmi interpreter;
//! * TEAL: an interpreter of the AVM opcodes the compiler may emit, from
//!   the Algorand AVM specification (stack of uint64 / byte strings, `btoi`
//!   of at most 8 big-endian bytes, `getbyte`, `assert`, `bnz`, `return`);
//! * Solidity, ink! and Solana: the generated source is parsed with `syn`
//!   (the Solidity expression subset is valid Rust syntax) and the decision
//!   expression is evaluated over unbounded integers;
//! * Cardano: the `flat` bytes are decoded and run by the Untyped Plutus
//!   Core machine of `uplc.rs` (the text form is parsed and must be the
//!   same program).

use super::{ContractInputs, World};
use crate::smart_contract::{CompiledContract, ContractPlatform};
use std::cell::RefCell;
use std::collections::HashMap;

pub(super) enum Runner {
    Wasm {
        store: Box<RefCell<wasmi::Store<()>>>,
        func: wasmi::TypedFunc<(i32, i64, i32, i64), i32>,
    },
    Teal(String),
    Plutus(crate::smart_contract::plutus::Term),
    Solidity(syn::Expr),
    Rust(syn::Expr),
}

impl Runner {
    pub(super) fn new(
        platform: ContractPlatform,
        contract: &CompiledContract,
        _inputs: &ContractInputs,
    ) -> Self {
        match platform {
            ContractPlatform::Wasm => {
                let bytes = contract.bytecode.as_ref().expect("wasm bytes");
                wasmparser::validate(bytes).expect("valid module");
                let engine = wasmi::Engine::default();
                let module = wasmi::Module::new(&engine, bytes).expect("module");
                let mut store = wasmi::Store::new(&engine, ());
                let linker = wasmi::Linker::<()>::new(&engine);
                let instance = linker
                    .instantiate_and_start(&mut store, &module)
                    .expect("instance");
                let func = instance
                    .get_typed_func::<(i32, i64, i32, i64), i32>(&store, "evaluate")
                    .expect("evaluate export");
                Runner::Wasm {
                    store: Box::new(RefCell::new(store)),
                    func,
                }
            }
            ContractPlatform::Algorand => Runner::Teal(contract.source_code.clone()),
            ContractPlatform::Ethereum => {
                let code = &contract.source_code;
                let start = code.find("return ").expect("return statement") + "return ".len();
                let end = start + code[start..].find(";\n").expect("end of return");
                Runner::Solidity(syn::parse_str(&code[start..end]).expect("expression"))
            }
            ContractPlatform::Polkadot => {
                let file = syn::parse_file(&contract.source_code).expect("ink! source parses");
                Runner::Rust(find_fn_tail(&file.items, "evaluate").expect("evaluate"))
            }
            ContractPlatform::Solana => {
                let file = syn::parse_file(&contract.source_code).expect("Solana source parses");
                Runner::Rust(find_fn_tail(&file.items, "applies").expect("applies"))
            }
            ContractPlatform::Cardano => {
                let (version, term) =
                    super::uplc::decode(contract.bytecode.as_ref().expect("flat bytes"))
                        .expect("flat decodes");
                assert_eq!(version, (1, 0, 0));
                let (text_version, text_term) =
                    super::uplc::parse(&contract.source_code).expect("text parses");
                assert_eq!(text_version, "1.0.0");
                assert_eq!(text_term, term, "text and flat are different programs");
                Runner::Plutus(term)
            }
        }
    }

    pub(super) fn run(&self, world: &World, inputs: &ContractInputs) -> bool {
        let flags = world.flags(inputs);
        let mask = flags
            .iter()
            .enumerate()
            .fold(0u64, |m, (i, &f)| if f { m | (1 << i) } else { m });
        match self {
            Runner::Wasm { store, func } => {
                let out = func
                    .call(
                        &mut *store.borrow_mut(),
                        (
                            i32::from_le_bytes(world.age.to_le_bytes()),
                            i64::from_le_bytes(world.income.to_le_bytes()),
                            i32::from_le_bytes(world.epoch_day().to_le_bytes()),
                            i64::from_le_bytes(mask.to_le_bytes()),
                        ),
                    )
                    .expect("call");
                assert!(out == 0 || out == 1, "non-boolean result {out}");
                out == 1
            }
            Runner::Plutus(program) => {
                let r = super::uplc::redeemer(
                    i128::from(world.age),
                    i128::from(world.income),
                    i128::from(world.epoch_day()),
                    i128::from(mask),
                );
                match super::uplc::run_validator(program, r) {
                    Ok(()) => true,
                    Err(why) => {
                        assert_eq!(why, "error", "validator failed abnormally");
                        false
                    }
                }
            }
            Runner::Teal(source) => {
                let call = TealCall::new(
                    u64::from(world.age),
                    world.income,
                    u64::from(world.epoch_day()),
                    flags,
                );
                run_teal(source, &call).expect("TEAL program does not fail")
            }
            Runner::Solidity(expr) => {
                let env = Env {
                    vars: HashMap::from([
                        ("age", u128::from(world.age)),
                        ("income", u128::from(world.income)),
                        ("currentDay", u128::from(world.epoch_day())),
                    ]),
                    flags,
                };
                env.eval(expr).as_bool()
            }
            Runner::Rust(expr) => {
                let env = Env {
                    vars: HashMap::from([
                        ("age", u128::from(world.age)),
                        ("income", u128::from(world.income)),
                        ("current_day", u128::from(world.epoch_day())),
                        ("flags", u128::from(mask)),
                    ]),
                    flags: Vec::new(),
                };
                env.eval(expr).as_bool()
            }
        }
    }
}

/// The tail expression of the function `name`, searched in free functions,
/// inline modules and impl blocks.
fn find_fn_tail(items: &[syn::Item], name: &str) -> Option<syn::Expr> {
    let tail = |block: &syn::Block| match block.stmts.last() {
        Some(syn::Stmt::Expr(e, None)) => Some(e.clone()),
        _ => None,
    };
    for item in items {
        match item {
            syn::Item::Fn(f) if f.sig.ident == name => return tail(&f.block),
            syn::Item::Mod(m) => {
                if let Some((_, inner)) = &m.content
                    && let Some(e) = find_fn_tail(inner, name)
                {
                    return Some(e);
                }
            }
            syn::Item::Impl(i) => {
                for it in &i.items {
                    if let syn::ImplItem::Fn(f) = it
                        && f.sig.ident == name
                    {
                        return tail(&f.block);
                    }
                }
            }
            _ => {}
        }
    }
    None
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum V {
    B(bool),
    I(u128),
}

impl V {
    fn as_bool(self) -> bool {
        match self {
            V::B(b) => b,
            V::I(i) => panic!("integer {i} where a bool was expected"),
        }
    }
    fn as_int(self) -> u128 {
        match self {
            V::I(i) => i,
            V::B(b) => panic!("bool {b} where an integer was expected"),
        }
    }
}

struct Env {
    vars: HashMap<&'static str, u128>,
    flags: Vec<bool>,
}

impl Env {
    fn eval(&self, e: &syn::Expr) -> V {
        match e {
            syn::Expr::Paren(p) => self.eval(&p.expr),
            syn::Expr::Lit(l) => match &l.lit {
                syn::Lit::Bool(b) => V::B(b.value),
                syn::Lit::Int(i) => V::I(i.base10_parse::<u128>().expect("int literal")),
                other => panic!("unexpected literal {}", quote_lit(other)),
            },
            syn::Expr::Path(p) => {
                let ident = p.path.get_ident().expect("plain identifier").to_string();
                V::I(*self.vars.get(ident.as_str()).expect("known variable"))
            }
            syn::Expr::Index(ix) => {
                let base = match &*ix.expr {
                    syn::Expr::Path(p) => p.path.get_ident().map(ToString::to_string),
                    _ => None,
                };
                assert_eq!(base.as_deref(), Some("flags"));
                let i = usize::try_from(self.eval(&ix.index).as_int()).expect("index");
                V::B(self.flags[i])
            }
            syn::Expr::Unary(u) => match u.op {
                syn::UnOp::Not(_) => V::B(!self.eval(&u.expr).as_bool()),
                _ => panic!("unexpected unary operator"),
            },
            syn::Expr::Binary(b) => {
                let l = self.eval(&b.left);
                match b.op {
                    syn::BinOp::And(_) => V::B(l.as_bool() && self.eval(&b.right).as_bool()),
                    syn::BinOp::Or(_) => V::B(l.as_bool() || self.eval(&b.right).as_bool()),
                    op => {
                        let (x, y) = (l.as_int(), self.eval(&b.right).as_int());
                        match op {
                            syn::BinOp::Eq(_) => V::B(x == y),
                            syn::BinOp::Ne(_) => V::B(x != y),
                            syn::BinOp::Lt(_) => V::B(x < y),
                            syn::BinOp::Le(_) => V::B(x <= y),
                            syn::BinOp::Gt(_) => V::B(x > y),
                            syn::BinOp::Ge(_) => V::B(x >= y),
                            syn::BinOp::Shr(_) => V::I(x >> y),
                            syn::BinOp::BitAnd(_) => V::I(x & y),
                            _ => panic!("unexpected binary operator"),
                        }
                    }
                }
            }
            _ => panic!("unexpected expression kind"),
        }
    }
}

fn quote_lit(l: &syn::Lit) -> &'static str {
    match l {
        syn::Lit::Str(_) => "string",
        syn::Lit::Float(_) => "float",
        _ => "other",
    }
}

// ------------------------------------------------------------- TEAL --

/// An application call as the AVM sees it.
#[derive(Debug, Clone)]
pub(super) struct TealCall {
    pub(super) application_id: u64,
    pub(super) on_completion: u64,
    pub(super) args: Vec<Vec<u8>>,
}

impl TealCall {
    pub(super) fn new(age: u64, income: u64, day: u64, flags: Vec<bool>) -> Self {
        Self {
            application_id: 7,
            on_completion: 0,
            args: vec![
                age.to_be_bytes().to_vec(),
                income.to_be_bytes().to_vec(),
                day.to_be_bytes().to_vec(),
                flags.into_iter().map(u8::from).collect(),
            ],
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
enum TV {
    U(u64),
    B(Vec<u8>),
}

/// Runs a TEAL program: `Ok(approved)` or `Err(reason)` for a failed
/// program (panic in AVM terms, which also rejects the transaction).
pub(super) fn run_teal(source: &str, call: &TealCall) -> Result<bool, String> {
    let lines: Vec<&str> = source
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("//") && !l.starts_with("#pragma"))
        .collect();
    let labels: HashMap<&str, usize> = lines
        .iter()
        .enumerate()
        .filter_map(|(i, l)| l.strip_suffix(':').map(|name| (name, i)))
        .collect();
    let mut stack: Vec<TV> = Vec::new();
    let pop_u = |stack: &mut Vec<TV>| match stack.pop() {
        Some(TV::U(v)) => Ok(v),
        other => Err(format!("expected uint, got {other:?}")),
    };
    let pop_b = |stack: &mut Vec<TV>| match stack.pop() {
        Some(TV::B(v)) => Ok(v),
        other => Err(format!("expected bytes, got {other:?}")),
    };
    let mut pc = 0;
    let mut steps = 0;
    while pc < lines.len() {
        steps += 1;
        if steps > 100_000 {
            return Err("too many steps".into());
        }
        let line = lines[pc];
        pc += 1;
        if line.ends_with(':') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let op = parts.next().unwrap_or("");
        let arg = parts.next();
        match op {
            "int" => {
                let a = arg.ok_or("int needs an argument")?;
                let v = match a {
                    "NoOp" => 0,
                    other => other.parse::<u64>().map_err(|e| e.to_string())?,
                };
                stack.push(TV::U(v));
            }
            "txn" => match arg {
                Some("ApplicationID") => stack.push(TV::U(call.application_id)),
                Some("OnCompletion") => stack.push(TV::U(call.on_completion)),
                Some("NumAppArgs") => stack.push(TV::U(call.args.len() as u64)),
                other => return Err(format!("unknown txn field {other:?}")),
            },
            "txna" => {
                if arg != Some("ApplicationArgs") {
                    return Err(format!("unknown txna field {arg:?}"));
                }
                let i: usize = parts
                    .next()
                    .ok_or("txna index")?
                    .parse()
                    .map_err(|_| "txna index")?;
                let v = call
                    .args
                    .get(i)
                    .ok_or("ApplicationArgs index out of range")?;
                stack.push(TV::B(v.clone()));
            }
            "btoi" => {
                let b = pop_b(&mut stack)?;
                if b.len() > 8 {
                    return Err("btoi of more than 8 bytes".into());
                }
                stack.push(TV::U(
                    b.iter().fold(0u64, |acc, &x| (acc << 8) | u64::from(x)),
                ));
            }
            "len" => {
                let b = pop_b(&mut stack)?;
                stack.push(TV::U(b.len() as u64));
            }
            "getbyte" => {
                let i = pop_u(&mut stack)?;
                let b = pop_b(&mut stack)?;
                let byte = usize::try_from(i)
                    .ok()
                    .and_then(|i| b.get(i).copied())
                    .ok_or("getbyte index out of range")?;
                stack.push(TV::U(u64::from(byte)));
            }
            "==" | "!=" | "<" | "<=" | ">" | ">=" | "&&" | "||" => {
                let b = pop_u(&mut stack)?;
                let a = pop_u(&mut stack)?;
                let r = match op {
                    "==" => a == b,
                    "!=" => a != b,
                    "<" => a < b,
                    "<=" => a <= b,
                    ">" => a > b,
                    ">=" => a >= b,
                    "&&" => a != 0 && b != 0,
                    _ => a != 0 || b != 0,
                };
                stack.push(TV::U(u64::from(r)));
            }
            "!" => {
                let a = pop_u(&mut stack)?;
                stack.push(TV::U(u64::from(a == 0)));
            }
            "assert" => {
                if pop_u(&mut stack)? == 0 {
                    return Err(format!("assert failed before line {pc}"));
                }
            }
            "bnz" => {
                let target = arg.ok_or("bnz label")?;
                if pop_u(&mut stack)? != 0 {
                    pc = *labels.get(target).ok_or("unknown label")?;
                }
            }
            "return" => return Ok(pop_u(&mut stack)? != 0),
            other => return Err(format!("unknown opcode {other}")),
        }
    }
    Err("program ended without return".into())
}
