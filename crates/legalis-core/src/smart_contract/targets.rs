//! Source and binary emission for each contract platform.

use super::ir::{ContractInputs, Expr, Lowered};
use super::{CompilationError, CompiledContract, ContractPlatform};
use crate::{ComparisonOp, EffectType, Statute};

// ---------------------------------------------------------------- text --

/// Text for a single-line comment: control characters (line breaks
/// included) become spaces, so the text cannot leave the comment.
pub(crate) fn comment_text(s: &str) -> String {
    crate::text::comment_text(s)
}

/// A Solidity string literal body: printable ASCII except `"` and `\` as
/// is, every other byte of the UTF-8 encoding as `\xNN`.
pub(crate) fn solidity_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if (0x20..0x7f).contains(&b) && b != b'"' && b != b'\\' {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("\\x{b:02x}"));
        }
    }
    out
}

/// `id` as an identifier: ASCII letters and digits kept, everything else
/// `_`, leading digits removed, `suffix` appended.
pub(crate) fn identifier(id: &str, suffix: &str) -> String {
    let mapped: String = id
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    format!(
        "{}{suffix}",
        mapped.trim_start_matches(|c: char| c.is_ascii_digit())
    )
}

fn snake_identifier(id: &str) -> String {
    let base = identifier(id, "_statute").to_ascii_lowercase();
    if base.starts_with('_') {
        format!("s{base}")
    } else {
        base
    }
}

fn effect_name(effect_type: &EffectType) -> &'static str {
    match effect_type {
        EffectType::Grant => "GRANT",
        EffectType::Revoke => "REVOKE",
        EffectType::Obligation => "OBLIGATION",
        EffectType::Prohibition => "PROHIBITION",
        EffectType::MonetaryTransfer => "MONETARY_TRANSFER",
        EffectType::StatusChange => "STATUS_CHANGE",
        EffectType::Custom => "CUSTOM",
    }
}

fn infix(op: ComparisonOp) -> &'static str {
    match op {
        ComparisonOp::Equal => "==",
        ComparisonOp::NotEqual => "!=",
        ComparisonOp::GreaterThan => ">",
        ComparisonOp::GreaterOrEqual => ">=",
        ComparisonOp::LessThan => "<",
        ComparisonOp::LessOrEqual => "<=",
    }
}

fn flag_lines(inputs: &ContractInputs, prefix: &str, index: &dyn Fn(usize) -> String) -> String {
    let mut out = String::new();
    for (i, f) in inputs.flags.iter().enumerate() {
        out.push_str(&format!(
            "{prefix}{}: {}\n",
            index(i),
            comment_text(&f.describe())
        ));
    }
    out
}

// ------------------------------------------------------------ Solidity --

pub(crate) fn solidity_expr(e: &Expr) -> String {
    match e {
        Expr::Const(b) => b.to_string(),
        Expr::Age(op, v) => format!("(age {} {v})", infix(*op)),
        Expr::Income(op, v) => format!("(income {} {v})", infix(*op)),
        Expr::Day(op, v) => format!("(currentDay {} {v})", infix(*op)),
        Expr::Flag(i) => format!("flags[{i}]"),
        Expr::And(a, b) => format!("({} && {})", solidity_expr(a), solidity_expr(b)),
        Expr::Or(a, b) => format!("({} || {})", solidity_expr(a), solidity_expr(b)),
        Expr::Not(a) => format!("(!{})", solidity_expr(a)),
    }
}

fn solidity_abi() -> Result<String, CompilationError> {
    let inputs = serde_json::json!([
        {"name": "age", "type": "uint256", "internalType": "uint256"},
        {"name": "income", "type": "uint256", "internalType": "uint256"},
        {"name": "currentDay", "type": "uint256", "internalType": "uint256"},
        {"name": "flags", "type": "bool[]", "internalType": "bool[]"}
    ]);
    let string_getter = |name: &str| {
        serde_json::json!({
            "type": "function", "name": name, "inputs": [],
            "outputs": [{"name": "", "type": "string", "internalType": "string"}],
            "stateMutability": "view"
        })
    };
    let abi = serde_json::json!([
        {
            "type": "function", "name": "applies", "inputs": inputs,
            "outputs": [{"name": "", "type": "bool", "internalType": "bool"}],
            "stateMutability": "pure"
        },
        {
            "type": "function", "name": "evaluate", "inputs": inputs,
            "outputs": [{"name": "satisfied", "type": "bool", "internalType": "bool"}],
            "stateMutability": "nonpayable"
        },
        string_getter("EFFECT_TYPE"),
        string_getter("EFFECT_DESCRIPTION"),
        {
            "type": "function", "name": "FLAG_COUNT", "inputs": [],
            "outputs": [{"name": "", "type": "uint256", "internalType": "uint256"}],
            "stateMutability": "view"
        },
        {
            "type": "event", "name": "StatuteEvaluated", "anonymous": false,
            "inputs": [
                {"name": "caller", "type": "address", "indexed": true, "internalType": "address"},
                {"name": "satisfied", "type": "bool", "indexed": false, "internalType": "bool"}
            ]
        }
    ]);
    serde_json::to_string_pretty(&abi)
        .map_err(|e| CompilationError::InvalidStructure(format!("ABI encoding: {e}")))
}

pub(crate) fn solidity(
    statute: &Statute,
    lowered: &Lowered,
    comments: bool,
) -> Result<CompiledContract, CompilationError> {
    let name = identifier(&statute.id, "Statute");
    let mut code = String::new();
    code.push_str("// SPDX-License-Identifier: UNLICENSED\n");
    code.push_str("pragma solidity ^0.8.20;\n\n");
    if comments {
        code.push_str(&format!("/// @title {}\n", comment_text(&statute.title)));
        code.push_str(&format!(
            "/// @notice {}\n",
            comment_text(&statute.effect.description)
        ));
        code.push_str(&format!(
            "/// @dev Statute ID: {}. `applies` is true when the statute applies: \
             age and income in their units, currentDay = days since 1970-01-01, \
             flags as listed below.\n",
            comment_text(&statute.id)
        ));
    }
    code.push_str(&format!("contract {name} {{\n"));
    code.push_str("    event StatuteEvaluated(address indexed caller, bool satisfied);\n\n");
    code.push_str(&format!(
        "    string public constant EFFECT_TYPE = \"{}\";\n",
        effect_name(&statute.effect.effect_type)
    ));
    code.push_str(&format!(
        "    string public constant EFFECT_DESCRIPTION = \"{}\";\n",
        solidity_string(&statute.effect.description)
    ));
    code.push_str(&format!(
        "    uint256 public constant FLAG_COUNT = {};\n\n",
        lowered.inputs.flags.len()
    ));
    if comments {
        code.push_str(&flag_lines(&lowered.inputs, "    /// flags", &|i| {
            format!("[{i}]")
        }));
    }
    code.push_str(
        "    function applies(uint256 age, uint256 income, uint256 currentDay, bool[] calldata flags)\n\
         \x20       public pure returns (bool)\n    {\n",
    );
    code.push_str("        require(flags.length == FLAG_COUNT, \"wrong number of flags\");\n");
    code.push_str(&format!(
        "        return {};\n    }}\n\n",
        solidity_expr(&lowered.expr)
    ));
    code.push_str(
        "    function evaluate(uint256 age, uint256 income, uint256 currentDay, bool[] calldata flags)\n\
         \x20       external returns (bool satisfied)\n    {\n\
         \x20       satisfied = applies(age, income, currentDay, flags);\n\
         \x20       emit StatuteEvaluated(msg.sender, satisfied);\n    }\n}\n",
    );
    Ok(CompiledContract::new(ContractPlatform::Ethereum, code).with_abi(solidity_abi()?))
}

// ---------------------------------------------------------------- TEAL --

fn teal_expr(e: &Expr, out: &mut String) {
    let cmp = |out: &mut String, arg: usize, op: ComparisonOp, v: u64| {
        out.push_str(&format!(
            "txna ApplicationArgs {arg}\nbtoi\nint {v}\n{}\n",
            infix(op)
        ));
    };
    match e {
        Expr::Const(b) => out.push_str(if *b { "int 1\n" } else { "int 0\n" }),
        Expr::Age(op, v) => cmp(out, 0, *op, u64::from(*v)),
        Expr::Income(op, v) => cmp(out, 1, *op, *v),
        Expr::Day(op, v) => cmp(out, 2, *op, u64::from(*v)),
        Expr::Flag(i) => out.push_str(&format!(
            "txna ApplicationArgs 3\nint {i}\ngetbyte\nint 0\n!=\n"
        )),
        Expr::And(a, b) => {
            teal_expr(a, out);
            teal_expr(b, out);
            out.push_str("&&\n");
        }
        Expr::Or(a, b) => {
            teal_expr(a, out);
            teal_expr(b, out);
            out.push_str("||\n");
        }
        Expr::Not(a) => {
            teal_expr(a, out);
            out.push_str("!\n");
        }
    }
}

pub(crate) fn teal(
    statute: &Statute,
    lowered: &Lowered,
    comments: bool,
) -> Result<CompiledContract, CompilationError> {
    let mut code = String::from("#pragma version 8\n");
    if comments {
        code.push_str(&format!("// {}\n", comment_text(&statute.title)));
        code.push_str(&format!("// Statute ID: {}\n", comment_text(&statute.id)));
        code.push_str(
            "// Application call (NoOp) with 4 arguments: age, income and current day \
             (days since 1970-01-01) as 8-byte big-endian integers, and one byte per flag \
             (non-zero = true). Approves exactly when the statute applies.\n",
        );
        code.push_str(&flag_lines(&lowered.inputs, "// flag byte ", &|i| {
            i.to_string()
        }));
    }
    code.push_str("txn ApplicationID\nint 0\n==\nbnz create_app\n");
    code.push_str("txn OnCompletion\nint NoOp\n==\nassert\n");
    code.push_str("txn NumAppArgs\nint 4\n==\nassert\n");
    code.push_str(&format!(
        "txna ApplicationArgs 3\nlen\nint {}\n==\nassert\n",
        lowered.inputs.flags.len()
    ));
    teal_expr(&lowered.expr, &mut code);
    code.push_str("return\ncreate_app:\nint 1\nreturn\n");
    Ok(CompiledContract::new(ContractPlatform::Algorand, code))
}

// ---------------------------------------------------------- WebAssembly --

/// Parameter indices of `evaluate(age: i32, income: i64, current_day: i32,
/// flags: i64) -> i32`.
const P_AGE: u32 = 0;
const P_INCOME: u32 = 1;
const P_DAY: u32 = 2;
const P_FLAGS: u32 = 3;

#[derive(Debug, Clone, Copy)]
enum Ins {
    LocalGet(u32),
    I32Const(i32),
    I64Const(i64),
    I32Cmp(ComparisonOp),
    I64Cmp(ComparisonOp),
    I64And,
    I64Ne,
    I32And,
    I32Or,
    I32Eqz,
}

fn wasm_ins(e: &Expr, out: &mut Vec<Ins>) {
    match e {
        Expr::Const(b) => out.push(Ins::I32Const(i32::from(*b))),
        Expr::Age(op, v) | Expr::Day(op, v) => {
            let param = if matches!(e, Expr::Age(..)) {
                P_AGE
            } else {
                P_DAY
            };
            out.extend([
                Ins::LocalGet(param),
                Ins::I32Const(i32::from_le_bytes(v.to_le_bytes())),
                Ins::I32Cmp(*op),
            ]);
        }
        Expr::Income(op, v) => out.extend([
            Ins::LocalGet(P_INCOME),
            Ins::I64Const(i64::from_le_bytes(v.to_le_bytes())),
            Ins::I64Cmp(*op),
        ]),
        Expr::Flag(i) => {
            let bit = u32::try_from(*i)
                .ok()
                .and_then(|shift| 1u64.checked_shl(shift))
                .unwrap_or(0);
            out.extend([
                Ins::LocalGet(P_FLAGS),
                Ins::I64Const(i64::from_le_bytes(bit.to_le_bytes())),
                Ins::I64And,
                Ins::I64Const(0),
                Ins::I64Ne,
            ]);
        }
        Expr::And(a, b) => {
            wasm_ins(a, out);
            wasm_ins(b, out);
            out.push(Ins::I32And);
        }
        Expr::Or(a, b) => {
            wasm_ins(a, out);
            wasm_ins(b, out);
            out.push(Ins::I32Or);
        }
        Expr::Not(a) => {
            wasm_ins(a, out);
            out.push(Ins::I32Eqz);
        }
    }
}

fn cmp_suffix(op: ComparisonOp) -> &'static str {
    match op {
        ComparisonOp::Equal => "eq",
        ComparisonOp::NotEqual => "ne",
        ComparisonOp::GreaterThan => "gt_u",
        ComparisonOp::GreaterOrEqual => "ge_u",
        ComparisonOp::LessThan => "lt_u",
        ComparisonOp::LessOrEqual => "le_u",
    }
}

fn wat_line(ins: Ins) -> String {
    match ins {
        Ins::LocalGet(i) => format!("local.get {i}"),
        Ins::I32Const(v) => format!("i32.const {v}"),
        Ins::I64Const(v) => format!("i64.const {v}"),
        Ins::I32Cmp(op) => format!("i32.{}", cmp_suffix(op)),
        Ins::I64Cmp(op) => format!("i64.{}", cmp_suffix(op)),
        Ins::I64And => "i64.and".to_string(),
        Ins::I64Ne => "i64.ne".to_string(),
        Ins::I32And => "i32.and".to_string(),
        Ins::I32Or => "i32.or".to_string(),
        Ins::I32Eqz => "i32.eqz".to_string(),
    }
}

fn encode(ins: Ins, sink: &mut wasm_encoder::InstructionSink<'_>) {
    match ins {
        Ins::LocalGet(i) => {
            sink.local_get(i);
        }
        Ins::I32Const(v) => {
            sink.i32_const(v);
        }
        Ins::I64Const(v) => {
            sink.i64_const(v);
        }
        Ins::I32Cmp(op) => {
            match op {
                ComparisonOp::Equal => sink.i32_eq(),
                ComparisonOp::NotEqual => sink.i32_ne(),
                ComparisonOp::GreaterThan => sink.i32_gt_u(),
                ComparisonOp::GreaterOrEqual => sink.i32_ge_u(),
                ComparisonOp::LessThan => sink.i32_lt_u(),
                ComparisonOp::LessOrEqual => sink.i32_le_u(),
            };
        }
        Ins::I64Cmp(op) => {
            match op {
                ComparisonOp::Equal => sink.i64_eq(),
                ComparisonOp::NotEqual => sink.i64_ne(),
                ComparisonOp::GreaterThan => sink.i64_gt_u(),
                ComparisonOp::GreaterOrEqual => sink.i64_ge_u(),
                ComparisonOp::LessThan => sink.i64_lt_u(),
                ComparisonOp::LessOrEqual => sink.i64_le_u(),
            };
        }
        Ins::I64And => {
            sink.i64_and();
        }
        Ins::I64Ne => {
            sink.i64_ne();
        }
        Ins::I32And => {
            sink.i32_and();
        }
        Ins::I32Or => {
            sink.i32_or();
        }
        Ins::I32Eqz => {
            sink.i32_eqz();
        }
    }
}

pub(crate) fn wasm(
    statute: &Statute,
    lowered: &Lowered,
    comments: bool,
) -> Result<CompiledContract, CompilationError> {
    use wasm_encoder::{
        CodeSection, ExportKind, ExportSection, Function, FunctionSection, Module, TypeSection,
        ValType,
    };
    let mut ins = Vec::new();
    wasm_ins(&lowered.expr, &mut ins);

    let mut module = Module::new();
    let mut types = TypeSection::new();
    types.ty().function(
        [ValType::I32, ValType::I64, ValType::I32, ValType::I64],
        [ValType::I32],
    );
    module.section(&types);
    let mut functions = FunctionSection::new();
    functions.function(0);
    module.section(&functions);
    let mut exports = ExportSection::new();
    exports.export("evaluate", ExportKind::Func, 0);
    module.section(&exports);
    let mut code = CodeSection::new();
    let mut f = Function::new(Vec::<(u32, ValType)>::new());
    {
        let mut sink = f.instructions();
        for &i in &ins {
            encode(i, &mut sink);
        }
        sink.end();
    }
    code.function(&f);
    module.section(&code);
    let bytes = module.finish();

    let mut wat = String::from("(module\n");
    if comments {
        wat.push_str(&format!("  ;; {}\n", comment_text(&statute.title)));
        wat.push_str(&format!("  ;; Statute ID: {}\n", comment_text(&statute.id)));
        wat.push_str(
            "  ;; evaluate(age, income, current_day = days since 1970-01-01, flags = bit mask) \
             returns 1 when the statute applies (integers are unsigned)\n",
        );
        wat.push_str(&flag_lines(&lowered.inputs, "  ;; flags bit ", &|i| {
            i.to_string()
        }));
    }
    wat.push_str(
        "  (func $evaluate (param $age i32) (param $income i64) (param $current_day i32) \
         (param $flags i64) (result i32)\n",
    );
    for &i in &ins {
        wat.push_str(&format!("    {}\n", wat_line(i)));
    }
    wat.push_str("  )\n  (export \"evaluate\" (func $evaluate))\n)\n");
    Ok(CompiledContract::new(ContractPlatform::Wasm, wat).with_bytecode(bytes))
}

// ---------------------------------------------------- Rust (ink!, Solana) --

pub(crate) fn rust_expr(e: &Expr) -> String {
    match e {
        Expr::Const(b) => b.to_string(),
        Expr::Age(op, v) => format!("(age {} {v}u32)", infix(*op)),
        Expr::Income(op, v) => format!("(income {} {v}u64)", infix(*op)),
        Expr::Day(op, v) => format!("(current_day {} {v}u32)", infix(*op)),
        Expr::Flag(i) => format!("(((flags >> {i}u32) & 1u64) == 1u64)"),
        Expr::And(a, b) => format!("({} && {})", rust_expr(a), rust_expr(b)),
        Expr::Or(a, b) => format!("({} || {})", rust_expr(a), rust_expr(b)),
        Expr::Not(a) => format!("(!{})", rust_expr(a)),
    }
}

pub(crate) fn ink(
    statute: &Statute,
    lowered: &Lowered,
    comments: bool,
) -> Result<CompiledContract, CompilationError> {
    let module = snake_identifier(&statute.id);
    let name = identifier(&statute.id, "Statute");
    let name = if name.starts_with('_') {
        format!("S{name}")
    } else {
        name
    };
    let mut code = String::from("#![cfg_attr(not(feature = \"std\"), no_std, no_main)]\n\n");
    if comments {
        code.push_str(&format!("/// {}\n", comment_text(&statute.title)));
        code.push_str(&format!("/// Statute ID: {}\n", comment_text(&statute.id)));
    }
    code.push_str(&format!("#[ink::contract]\nmod {module} {{\n"));
    code.push_str(&format!(
        "    #[ink(storage)]\n    #[derive(Default)]\n    pub struct {name} {{}}\n\n"
    ));
    code.push_str(&format!("    impl {name} {{\n"));
    code.push_str("        #[ink(constructor)]\n        pub fn new() -> Self {\n            Self {}\n        }\n\n");
    if comments {
        code.push_str(
            "        /// Whether the statute applies. `current_day`: days since 1970-01-01; \
             `flags`: bit mask, bit i set = flag i true.\n",
        );
        code.push_str(&flag_lines(&lowered.inputs, "        /// bit ", &|i| {
            i.to_string()
        }));
    }
    code.push_str(
        "        #[ink(message)]\n        pub fn evaluate(&self, age: u32, income: u64, current_day: u32, flags: u64) -> bool {\n",
    );
    code.push_str("            let _ = (age, income, current_day, flags);\n");
    code.push_str(&format!(
        "            {}\n        }}\n    }}\n}}\n",
        rust_expr(&lowered.expr)
    ));
    Ok(CompiledContract::new(ContractPlatform::Polkadot, code))
}

pub(crate) fn solana(
    statute: &Statute,
    lowered: &Lowered,
    comments: bool,
) -> Result<CompiledContract, CompilationError> {
    let mut code = String::from(
        "use solana_program::{\n    account_info::AccountInfo, entrypoint, entrypoint::ProgramResult, msg,\n    program_error::ProgramError, pubkey::Pubkey,\n};\n\n",
    );
    if comments {
        code.push_str(&format!("// {}\n", comment_text(&statute.title)));
        code.push_str(&format!("// Statute ID: {}\n", comment_text(&statute.id)));
        code.push_str(
            "// Instruction data (24 bytes, little-endian): age u32, income u64, \
             current_day u32 (days since 1970-01-01), flags u64 (bit i = flag i).\n",
        );
        code.push_str(&flag_lines(&lowered.inputs, "// bit ", &|i| i.to_string()));
        code.push_str("// The instruction succeeds exactly when the statute applies; otherwise it fails with Custom(1).\n");
    }
    code.push_str("entrypoint!(process_instruction);\n\n");
    code.push_str(
        "pub fn process_instruction(\n    _program_id: &Pubkey,\n    _accounts: &[AccountInfo],\n    instruction_data: &[u8],\n) -> ProgramResult {\n",
    );
    code.push_str(
        "    let data: &[u8; 24] = instruction_data\n        .try_into()\n        .map_err(|_| ProgramError::InvalidInstructionData)?;\n",
    );
    code.push_str("    let age = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);\n");
    code.push_str("    let income = u64::from_le_bytes([\n        data[4], data[5], data[6], data[7], data[8], data[9], data[10], data[11],\n    ]);\n");
    code.push_str(
        "    let current_day = u32::from_le_bytes([data[12], data[13], data[14], data[15]]);\n",
    );
    code.push_str("    let flags = u64::from_le_bytes([\n        data[16], data[17], data[18], data[19], data[20], data[21], data[22], data[23],\n    ]);\n");
    code.push_str("    if applies(age, income, current_day, flags) {\n        msg!(\"statute applies\");\n        Ok(())\n    } else {\n        Err(ProgramError::Custom(1))\n    }\n}\n\n");
    code.push_str(
        "pub fn applies(age: u32, income: u64, current_day: u32, flags: u64) -> bool {\n",
    );
    code.push_str("    let _ = (age, income, current_day, flags);\n");
    code.push_str(&format!("    {}\n}}\n", rust_expr(&lowered.expr)));
    Ok(CompiledContract::new(ContractPlatform::Solana, code))
}
