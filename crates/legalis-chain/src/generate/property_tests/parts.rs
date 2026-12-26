//! Pieces of Solidity that several kinds of tests share.

use super::subject::{Record, Rule, Subject, encoded};
use crate::ident::quoted;

/// Helpers of a test contract, indented for its body.
pub(super) fn indented(code: &str) -> String {
    code.lines()
        .map(|line| {
            if line.is_empty() {
                "\n".to_string()
            } else {
                format!("    {line}\n")
            }
        })
        .collect()
}

/// `struct Facts` and the function that says what the rule expects of them.
/// It is external, so that a test can catch an overflow, for which the
/// contract refuses too.
pub(super) fn expectation(rule: &Rule) -> String {
    let members: String = rule
        .facts
        .iter()
        .map(|(name, kind)| format!("    {kind} {name};\n"))
        .collect();
    let (facts, argument, write): (String, &str, fn(&str) -> String) = if members.is_empty() {
        (String::new(), "", |name| name.to_string())
    } else {
        (
            format!("struct Facts {{\n{members}}}\n\n"),
            "Facts memory f",
            |name| match name {
                "block" => name.to_string(),
                name => format!("f.{name}"),
            },
        )
    };
    format!(
        "{facts}/// The rule of {}\n\
         function expected({argument}) external {} returns (bool) {{\n    return {};\n}}\n",
        rule.origin,
        if rule.uses_block() { "view" } else { "pure" },
        rule.condition(write)
    )
}

/// Whether a test of the rule has something to vary.
pub(super) fn varies(rule: &Rule) -> bool {
    !rule.facts.is_empty() || rule.uses_block()
}

/// The parameters of a test of the rule; `extra` is the last one, where
/// there is something to vary.
pub(super) fn fact_parameters(rule: &Rule, extra: &str) -> String {
    let mut out = Vec::new();
    if !rule.facts.is_empty() {
        out.push("Facts memory f");
    }
    if varies(rule) && !extra.is_empty() {
        out.push(extra);
    }
    out.join(", ")
}

/// Compares the answer of the contract with the expectation, as statements
/// that set `bool wanted` and `bool accepted`.
pub(super) fn comparison(rule: &Rule) -> String {
    let argument = if rule.facts.is_empty() { "" } else { "f" };
    let values: Vec<String> = rule
        .facts
        .iter()
        .map(|(name, _)| format!("f.{name}"))
        .collect();
    format!(
        "bool wanted;\n\
         try this.expected({argument}) returns (bool answer) {{\n    wanted = answer;\n}} catch {{}}\n\
         (bool accepted, bytes memory result) = address(target).call(\n    {}\n);\n\
         accepted = accepted && abi.decode(result, (bool));\n",
        encoded(&rule.call.signature, &values)
    )
}

/// `_aim`, and what it needs. Random facts hardly ever meet the edge of a
/// condition, or all conditions but one: it looks for a case that the rule
/// accepts and changes one fact of it. `clock` can `warp`.
pub(super) fn aim(rule: &Rule, clock: &str) -> String {
    if !varies(rule) {
        return String::new();
    }
    let mut cases = String::new();
    let mut near = false;
    for (at, (name, kind)) in rule.facts.iter().enumerate() {
        if kind.starts_with("uint") {
            near = true;
            cases.push_str(&format!(
                "    if (which == {at}) {{\n{}        f.{name} = {kind}(_near(seed, near));\n    }}\n",
                numbers(rule, name)
            ));
        } else if kind == "bool" {
            cases.push_str(&format!(
                "    if (which == {at}) f.{name} = seed % 2 == 0;\n"
            ));
        } else if let Some(texts) = rule.texts_of(name).filter(|_| kind == "string") {
            cases.push_str(&format!(
                "    if (which == {at}) {{\n        f.{name} = \"\";\n"
            ));
            for (pick, text) in texts.iter().enumerate() {
                cases.push_str(&format!(
                    "        if (seed % {} == {pick}) f.{name} = {};\n",
                    texts.len() + 1,
                    literal(text)
                ));
            }
            cases.push_str("    }\n");
        }
    }
    let count = rule.facts.len() + usize::from(rule.uses_block());
    if rule.uses_block() {
        near = true;
        cases.push_str(&format!(
            "    if (which == {}) {{\n{}        {clock}.warp(_near(seed, near));\n    }}\n",
            rule.facts.len(),
            numbers(rule, "block")
        ));
    }
    let mut out = String::new();
    for name in rule.unknown_texts() {
        out.push_str(&format!(
            "// The source has only hashes of the texts for {name}, and random texts do not meet\n\
             // them. Pass the statute to generate_property_tests, or set f.{name} in _vary.\n"
        ));
    }
    let (parameter, argument) = if rule.facts.is_empty() {
        ("", "")
    } else {
        ("Facts memory f, ", "f, ")
    };
    let conditions = rule.conditions(|name| match name {
        "block" => name.to_string(),
        name => format!("f.{name}"),
    });
    let met: String = conditions
        .iter()
        .map(|c| format!("    if ({c}) count++;\n"))
        .collect();
    let warps = rule.uses_block();
    let bare = argument.trim_end_matches(", ");
    out.push_str(&format!(
        "/// Looks for facts that the rule accepts, and changes one of them. A change that\n\
         /// meets fewer conditions than before is taken back.\n\
         function _aim({parameter}uint256 seed) private{} {{\n    \
         uint256[] memory seeds = new uint256[]({count});\n    \
         for (uint256 i = 0; i < {count}; i++) {{\n        \
         seeds[i] = uint256(keccak256(abi.encode(seed, i)));\n        \
         _vary({argument}i, seeds[i]);\n    }}\n    \
         uint256 best = _met({bare});\n    \
         for (uint256 step = {count}; step < 128 && best < {}; step++) {{\n        \
         uint256 which = step % {count};\n        \
         uint256 next = uint256(keccak256(abi.encode(seed, step)));\n        \
         _vary({argument}which, next);\n        \
         uint256 count = _met({bare});\n        \
         if (count < best) {{\n            _vary({argument}which, seeds[which]);\n        }} else {{\n            \
         best = count;\n            seeds[which] = next;\n        }}\n    }}\n    \
         _vary({argument}seed % {count}, uint256(keccak256(abi.encode(seed))));\n}}\n\n\
         function _met({}) private view returns (uint256) {{\n    \
         try this.conditionsMet({bare}) returns (uint256 count) {{\n        return count;\n    }} catch {{\n        \
         return 0;\n    }}\n}}\n\n\
         /// How many conditions of the rule the facts meet\n\
         function conditionsMet({}) external {} returns (uint256 count) {{\n{met}}}\n\n\
         function _vary({parameter}uint256 which, uint256 seed) private{} {{\n{cases}}}\n\n",
        if warps { "" } else { " view" },
        conditions.len(),
        parameter.trim_end_matches(", "),
        parameter.trim_end_matches(", "),
        if warps { "view" } else { "pure" },
        if warps { "" } else { " pure" },
    ));
    if near {
        out.push_str(
            "/// One of the numbers, one more or less, or any other number\n\
             function _near(uint256 seed, uint256[] memory near) private pure returns (uint256) {\n    \
             uint256 pick = seed % (4 * near.length);\n    \
             if (pick >= 3 * near.length) return seed >> 128;\n    \
             uint256 number = near[pick / 3] + pick % 3;\n    \
             return number == 0 ? 0 : number - 1;\n}\n\n",
        );
    }
    out
}

fn numbers(rule: &Rule, name: &str) -> String {
    let all = rule.numbers_of(name);
    let mut out = format!(
        "        uint256[] memory near = new uint256[]({});\n",
        all.len()
    );
    for (at, number) in all.iter().enumerate().skip(1) {
        out.push_str(&format!("        near[{at}] = {number};\n"));
    }
    out
}

/// A string literal: `unicode".."` where the text needs it.
pub(super) fn literal(text: &str) -> String {
    if text.is_ascii() {
        format!("\"{}\"", quoted(text))
    } else {
        // Every byte as an escape is valid in any literal.
        let bytes: String = text.bytes().map(|b| format!("{b:02x}")).collect();
        format!("string(hex\"{bytes}\")")
    }
}

/// `_isRefusal`, where some call needs it.
pub(super) fn refusal_helper(subject: &Subject) -> &'static str {
    if subject.guarded().any(|c| c.refusal.is_some()) {
        "function _isRefusal(bytes memory answer, string memory text) private pure returns (bool) {\n    \
         return keccak256(answer) == keccak256(abi.encodeWithSignature(\"Error(string)\", text));\n}\n\n"
    } else {
        ""
    }
}

/// The token for a contract that pays in one.
pub(super) fn token(subject: &Subject) -> &'static str {
    if !pays_token(subject) {
        return "";
    }
    "contract TestToken {
    uint8 public constant decimals = 18;
    mapping(address => uint256) public balanceOf;
    mapping(address => mapping(address => uint256)) public allowance;

    constructor(address holder) {
        balanceOf[holder] = type(uint256).max;
    }

    function approve(address spender, uint256 amount) external returns (bool) {
        allowance[msg.sender][spender] = amount;
        return true;
    }

    function transferFrom(address from, address to, uint256 amount) external returns (bool) {
        allowance[from][msg.sender] -= amount;
        balanceOf[from] -= amount;
        balanceOf[to] += amount;
        return true;
    }
}

"
}

pub(super) fn pays_token(subject: &Subject) -> bool {
    subject
        .effect
        .as_ref()
        .is_some_and(|e| e.record == Record::PaidToken)
}
