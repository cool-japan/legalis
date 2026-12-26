//! The declarations of a Vyper contract, as this crate writes them: one
//! declaration at the start of a line, its members indented below it.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use crate::functions::ChainResult;
use crate::types_19::ChainError;

/// Most levels of a type.
const MAX_DEPTH: usize = 16;

/// What can be called and what is logged, in the order of the source.
///
/// # Errors
///
/// An error for a declaration that this reader does not know.
pub(super) fn entries(source: &str) -> ChainResult<Vec<Value>> {
    let lines = declarations(source);
    let mut reader = Reader::default();
    for (at, line) in lines.iter().enumerate() {
        reader.collect_type(line, &lines[at + 1..])?;
    }
    let mut out = Vec::new();
    let mut decorators: Vec<&str> = Vec::new();
    for (at, line) in lines.iter().enumerate() {
        if line.starts_with(' ') {
            continue;
        }
        if let Some(decorator) = line.strip_prefix('@') {
            decorators.push(decorator.split('(').next().unwrap_or_default());
        } else if let Some(name) = declared(line, "event") {
            let inputs = members(&lines[at + 1..])
                .map(|(name, kind)| {
                    let inner = wrapped(kind, "indexed");
                    let mut entry = reader.value(name, inner.unwrap_or(kind), 0)?;
                    entry["indexed"] = json!(inner.is_some());
                    Ok(entry)
                })
                .collect::<ChainResult<Vec<_>>>()?;
            out.push(
                json!({ "type": "event", "name": name, "inputs": inputs, "anonymous": false }),
            );
        } else if line.starts_with("def ") {
            if decorators.contains(&"external") {
                out.push(reader.function(line, &decorators)?);
            }
            decorators.clear();
        } else if let Some((name, kind)) = line.split_once(": ")
            && let Some(mut kind) = wrapped(kind, "public")
        {
            for constant in ["constant", "immutable"] {
                kind = wrapped(kind, constant).unwrap_or(kind);
            }
            out.push(reader.getter(name, kind)?);
        }
    }
    Ok(out)
}

/// The lines without comments, texts and empty lines; a declaration whose
/// parentheses close on a later line is joined to one.
fn declarations(source: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut open = 0_usize;
    for (index, part) in source.split("\"\"\"").enumerate() {
        // The odd parts are documentation.
        if index % 2 == 1 {
            continue;
        }
        for line in part.lines() {
            let line = without_texts(line);
            let line = line.trim_end();
            if line.is_empty() {
                continue;
            }
            match out.last_mut() {
                Some(last) if open > 0 => {
                    if !last.ends_with('(') && !last.ends_with('[') {
                        last.push(' ');
                    }
                    last.push_str(line.trim_start());
                }
                _ => out.push(line.to_string()),
            }
            for c in line.chars() {
                match c {
                    '(' | '[' | '{' => open += 1,
                    ')' | ']' | '}' => open = open.saturating_sub(1),
                    _ => {}
                }
            }
        }
    }
    out
}

/// A line without its comment and with empty string literals.
fn without_texts(line: &str) -> String {
    let mut out = String::new();
    let mut inside = false;
    let mut characters = line.chars();
    while let Some(c) = characters.next() {
        match c {
            '\\' if inside => {
                characters.next();
            }
            '"' => {
                inside = !inside;
                out.push(c);
            }
            _ if inside => {}
            '#' => break,
            _ => out.push(c),
        }
    }
    out
}

/// The name in `kind Name:`.
fn declared<'a>(line: &'a str, kind: &str) -> Option<&'a str> {
    line.strip_prefix(kind)?
        .strip_prefix(' ')?
        .strip_suffix(':')
}

/// `x` in `name(x)`, also when an assignment follows.
fn wrapped<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    let rest = text.strip_prefix(name)?.strip_prefix('(')?;
    let rest = rest.split(" = ").next().unwrap_or(rest);
    rest.trim_end().strip_suffix(')')
}

/// The indented `name: type` lines that follow a declaration.
fn members(lines: &[String]) -> impl Iterator<Item = (&str, &str)> {
    lines
        .iter()
        .take_while(|line| line.starts_with(' '))
        .filter_map(|line| line.trim().split_once(": "))
}

/// The parts of `text` between commas outside of brackets.
fn split(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0_usize;
    let mut start = 0;
    for (at, c) in text.char_indices() {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                out.push(text[start..at].trim());
                start = at + 1;
            }
            _ => {}
        }
    }
    out.push(text[start..].trim());
    out.retain(|part| !part.is_empty());
    out
}

fn unknown(what: &str) -> ChainError {
    ChainError::GenerationError(format!(
        "no ABI for the Vyper contract: '{}' is not known",
        crate::ident::comment(what)
    ))
}

#[derive(Default)]
struct Reader {
    /// Enums are `uint256`, interfaces `address`.
    simple: BTreeMap<String, &'static str>,
    structs: BTreeMap<String, Vec<(String, String)>>,
    constants: BTreeMap<String, String>,
}

impl Reader {
    fn collect_type(&mut self, line: &str, below: &[String]) -> ChainResult<()> {
        if let Some(name) = declared(line, "enum") {
            self.simple.insert(name.to_string(), "uint256");
        } else if let Some(name) = declared(line, "interface") {
            self.simple.insert(name.to_string(), "address");
        } else if let Some(name) = declared(line, "struct") {
            let all = members(below).map(|(name, kind)| (name.to_string(), kind.to_string()));
            self.structs.insert(name.to_string(), all.collect());
        } else if !line.starts_with(' ')
            && let Some((name, rest)) = line.split_once(": ")
            && let Some((_, value)) = rest.split_once(" = ")
        {
            self.constants
                .insert(name.to_string(), value.trim().to_string());
        }
        Ok(())
    }

    fn length(&self, text: &str) -> ChainResult<String> {
        let text = self.constants.get(text).map_or(text, String::as_str);
        if !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()) {
            Ok(text.to_string())
        } else {
            Err(unknown(text))
        }
    }

    fn value(&self, name: &str, kind: &str, depth: usize) -> ChainResult<Value> {
        if depth > MAX_DEPTH {
            return Err(unknown(kind));
        }
        let array = |of: &str, length: &str| {
            let mut out = self.value(name, of, depth + 1)?;
            let inner = out["type"].as_str().unwrap_or_default().to_string();
            out["type"] = json!(format!("{inner}[{length}]"));
            Ok(out)
        };
        if let Some(inside) = kind
            .strip_prefix("DynArray[")
            .and_then(|k| k.strip_suffix(']'))
        {
            return match split(inside).as_slice() {
                [of, _] => array(of, ""),
                _ => Err(unknown(kind)),
            };
        }
        if let Some((of, length)) = kind.strip_suffix(']').and_then(|k| k.rsplit_once('[')) {
            return match of {
                "String" => Ok(json!({ "name": name, "type": "string" })),
                "Bytes" => Ok(json!({ "name": name, "type": "bytes" })),
                _ => array(of, &self.length(length)?),
            };
        }
        if let Some(members) = self.structs.get(kind) {
            let components = members
                .iter()
                .map(|(name, kind)| self.value(name, kind, depth + 1))
                .collect::<ChainResult<Vec<_>>>()?;
            return Ok(json!({ "name": name, "type": "tuple", "components": components }));
        }
        let kind = match self.simple.get(kind) {
            Some(simple) => simple,
            None if crate::solidity::parser::is_elementary(kind) => kind,
            None => return Err(unknown(kind)),
        };
        Ok(json!({ "name": name, "type": kind }))
    }

    fn getter(&self, name: &str, mut kind: &str) -> ChainResult<Value> {
        let mut inputs = Vec::new();
        loop {
            let mut input = |of: &str| -> ChainResult<()> {
                inputs.push(self.value(&format!("arg{}", inputs.len()), of, 0)?);
                Ok(())
            };
            if let Some(inside) = kind
                .strip_prefix("HashMap[")
                .and_then(|k| k.strip_suffix(']'))
            {
                let [key, of] = split(inside)[..] else {
                    return Err(unknown(kind));
                };
                input(key)?;
                kind = of;
            } else if let Some(inside) = kind
                .strip_prefix("DynArray[")
                .and_then(|k| k.strip_suffix(']'))
            {
                input("uint256")?;
                kind = split(inside).first().copied().unwrap_or_default();
            } else if let Some((of, _)) = kind.strip_suffix(']').and_then(|k| k.rsplit_once('['))
                && !matches!(of, "String" | "Bytes")
            {
                input("uint256")?;
                kind = of;
            } else {
                break;
            }
        }
        Ok(json!({
            "type": "function",
            "name": name,
            "inputs": inputs,
            "outputs": [self.value("", kind, 0)?],
            "stateMutability": "view",
        }))
    }

    fn function(&self, line: &str, decorators: &[&str]) -> ChainResult<Value> {
        let (head, result) = line
            .strip_prefix("def ")
            .and_then(|l| l.strip_suffix(':'))
            .and_then(|l| l.split_once('('))
            .ok_or_else(|| unknown(line))
            .map(|(name, rest)| match rest.rsplit_once(") -> ") {
                Some((list, result)) => ((name, list), Some(result)),
                None => ((name, rest.strip_suffix(')').unwrap_or(rest)), None),
            })?;
        let (name, list) = head;
        let mutability = ["view", "pure", "payable"]
            .into_iter()
            .find(|m| decorators.contains(m))
            .unwrap_or("nonpayable");
        if name == "__default__" {
            return Ok(json!({ "type": "fallback", "stateMutability": mutability }));
        }
        let inputs = split(list)
            .into_iter()
            .map(|parameter| match parameter.split_once(": ") {
                // An argument with a default value would be two functions.
                Some((name, kind)) if !kind.contains('=') => self.value(name, kind.trim(), 0),
                _ => Err(unknown(parameter)),
            })
            .collect::<ChainResult<Vec<_>>>()?;
        if name == "__init__" {
            return Ok(json!({
                "type": "constructor", "inputs": inputs, "stateMutability": mutability,
            }));
        }
        let outputs = match result {
            None => Vec::new(),
            Some(tuple) if tuple.starts_with('(') => split(
                tuple
                    .strip_prefix('(')
                    .and_then(|t| t.strip_suffix(')'))
                    .unwrap_or(tuple),
            )
            .into_iter()
            .map(|kind| self.value("", kind, 0))
            .collect::<ChainResult<_>>()?,
            Some(kind) => vec![self.value("", kind, 0)?],
        };
        Ok(json!({
            "type": "function",
            "name": name,
            "inputs": inputs,
            "outputs": outputs,
            "stateMutability": mutability,
        }))
    }
}
