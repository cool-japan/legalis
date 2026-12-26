//! Recursive-descent parser for Solidity 0.8, after the grammar of the
//! language documentation. Nesting is limited, so that no source can exhaust
//! the stack here or in what walks the tree.

use super::ast::*;
use super::error;
use super::lexer::{Kind, Token, tokens};
use crate::functions::ChainResult;

/// Most levels of nested statements, expressions and types.
const MAX_NESTING: usize = 96;
/// Most levels of an expression tree, which `a.b.c` also adds to.
const MAX_DEPTH: usize = 256;

/// Words that cannot be names.
const KEYWORDS: &[&str] = &[
    "abstract",
    "anonymous",
    "as",
    "assembly",
    "break",
    "catch",
    "constant",
    "constructor",
    "continue",
    "contract",
    "delete",
    "do",
    "else",
    "emit",
    "enum",
    "event",
    "external",
    "false",
    "for",
    "function",
    "if",
    "immutable",
    "import",
    "indexed",
    "interface",
    "internal",
    "is",
    "library",
    "mapping",
    "memory",
    "calldata",
    "storage",
    "modifier",
    "new",
    "override",
    "payable",
    "pragma",
    "private",
    "public",
    "pure",
    "return",
    "returns",
    "struct",
    "this",
    "true",
    "try",
    "type",
    "unchecked",
    "using",
    "view",
    "virtual",
    "while",
];

const UNITS: [&str; 8] = [
    "wei", "gwei", "ether", "seconds", "minutes", "hours", "days", "weeks",
];

/// Whether `word` names an elementary type.
pub(crate) fn is_elementary(word: &str) -> bool {
    let sized = |prefix: &str, step: u32, max: u32| {
        word.strip_prefix(prefix).is_some_and(|digits| {
            !digits.starts_with('0')
                && digits
                    .parse::<u32>()
                    .is_ok_and(|n| n > 0 && n <= max && n % step == 0)
        })
    };
    matches!(
        word,
        "address" | "bool" | "string" | "bytes" | "uint" | "int" | "fixed" | "ufixed"
    ) || sized("uint", 8, 256)
        || sized("int", 8, 256)
        || sized("bytes", 1, 32)
}

/// Whether `text` can name something in Solidity.
fn is_identifier(token: &Token<'_>) -> bool {
    token.kind == Kind::Word && !KEYWORDS.contains(&token.text) && !is_elementary(token.text)
}

/// The precedence of a binary operator; a higher one binds tighter.
fn precedence(operator: &str) -> Option<u8> {
    Some(match operator {
        "||" => 1,
        "&&" => 2,
        "==" | "!=" => 3,
        "<" | ">" | "<=" | ">=" => 4,
        "|" => 5,
        "^" => 6,
        "&" => 7,
        "<<" | ">>" | ">>>" => 8,
        "+" | "-" => 9,
        "*" | "/" | "%" => 10,
        "**" => 11,
        _ => return None,
    })
}

/// Reads a whole source.
///
/// # Errors
///
/// An error with the line of what could not be read.
pub(crate) fn parse(source: &str) -> ChainResult<SourceUnit> {
    let mut parser = Parser::new(source)?;
    let mut unit = SourceUnit::default();
    while parser.peek().is_some() {
        parser.top_level(&mut unit)?;
    }
    Ok(unit)
}

/// Reads a single expression.
///
/// # Errors
///
/// As [`parse`], also when something follows the expression.
pub(crate) fn parse_expression(source: &str) -> ChainResult<Expr> {
    let mut parser = Parser::new(source)?;
    let out = parser.expression()?;
    match parser.peek() {
        None => Ok(out),
        Some(token) => Err(error(
            token.line,
            format!("'{}' after the expression", token.text),
        )),
    }
}

struct Parser<'a> {
    tokens: Vec<Token<'a>>,
    at: usize,
    nesting: usize,
}

impl<'a> Parser<'a> {
    fn new(source: &'a str) -> ChainResult<Self> {
        Ok(Self {
            tokens: tokens(source)?,
            at: 0,
            nesting: 0,
        })
    }

    fn peek(&self) -> Option<Token<'a>> {
        self.tokens.get(self.at).copied()
    }

    fn text_at(&self, ahead: usize) -> &'a str {
        self.tokens
            .get(self.at + ahead)
            .filter(|t| t.kind != Kind::Text)
            .map_or("", |t| t.text)
    }

    fn text(&self) -> &'a str {
        self.text_at(0)
    }

    fn line(&self) -> usize {
        self.peek()
            .or(self.tokens.last().copied())
            .map_or(1, |t| t.line)
    }

    fn unexpected<T>(&self, wanted: &str) -> ChainResult<T> {
        let found = self.peek().map_or_else(
            || "the end".to_string(),
            |t| {
                let short: String = t.text.chars().take(40).collect();
                format!("'{short}'")
            },
        );
        Err(error(
            self.line(),
            format!("{wanted} expected, but {found} found"),
        ))
    }

    fn next(&mut self) -> ChainResult<Token<'a>> {
        match self.peek() {
            Some(token) => {
                self.at += 1;
                Ok(token)
            }
            None => self.unexpected("more"),
        }
    }

    fn eat(&mut self, text: &str) -> bool {
        let found = self.text() == text;
        if found {
            self.at += 1;
        }
        found
    }

    fn expect(&mut self, text: &str) -> ChainResult<()> {
        if self.eat(text) {
            Ok(())
        } else {
            self.unexpected(&format!("'{text}'"))
        }
    }

    fn identifier(&mut self) -> ChainResult<Token<'a>> {
        match self.peek() {
            Some(token) if is_identifier(&token) => {
                self.at += 1;
                Ok(token)
            }
            _ => self.unexpected("a name"),
        }
    }

    /// A name with dots.
    fn path(&mut self) -> ChainResult<String> {
        let mut out = self.identifier()?.text.to_string();
        while self.text() == "." {
            self.at += 1;
            out.push('.');
            out.push_str(self.identifier()?.text);
        }
        Ok(out)
    }

    fn string(&mut self) -> ChainResult<String> {
        match self.peek() {
            Some(token) if token.kind == Kind::Text => {
                self.at += 1;
                Ok(token.text.trim_matches(['"', '\'']).to_string())
            }
            _ => self.unexpected("a string"),
        }
    }

    fn start(&self) -> Span {
        self.peek().map_or_else(Span::default, |t| Span {
            start: t.start,
            end: t.end(),
            line: t.line,
        })
    }

    /// The range from `start` to the last token read.
    fn since(&self, start: Span) -> Span {
        let end = self
            .at
            .checked_sub(1)
            .and_then(|at| self.tokens.get(at))
            .map_or(start.end, Token::end);
        Span { end, ..start }
    }

    /// Runs `f` one level deeper.
    fn nested<T>(&mut self, f: impl FnOnce(&mut Self) -> ChainResult<T>) -> ChainResult<T> {
        if self.nesting >= MAX_NESTING {
            return Err(error(
                self.line(),
                format!("nested deeper than {MAX_NESTING} levels, which is not read"),
            ));
        }
        self.nesting += 1;
        let out = f(self);
        self.nesting -= 1;
        out
    }

    /// `item`s with commas between them, up to `close`, which is read too.
    fn list<T>(
        &mut self,
        close: &str,
        mut item: impl FnMut(&mut Self) -> ChainResult<T>,
    ) -> ChainResult<Vec<T>> {
        let mut out = Vec::new();
        if self.eat(close) {
            return Ok(out);
        }
        loop {
            out.push(item(self)?);
            if self.eat(close) {
                return Ok(out);
            }
            self.expect(",")?;
        }
    }

    // --- declarations -----------------------------------------------------

    fn top_level(&mut self, unit: &mut SourceUnit) -> ChainResult<()> {
        match self.text() {
            "pragma" => {
                while !self.eat(";") {
                    self.next()?;
                }
                Ok(())
            }
            "import" => {
                let import = self.import()?;
                unit.imports.push(import);
                Ok(())
            }
            "abstract" | "contract" | "interface" | "library" => {
                let contract = self.contract()?;
                unit.contracts.push(contract);
                Ok(())
            }
            _ => self.member(&mut unit.free),
        }
    }

    fn import(&mut self) -> ChainResult<Import> {
        let start = self.start();
        self.expect("import")?;
        let mut symbols = Vec::new();
        let mut alias = None;
        let path;
        if self.eat("{") {
            symbols = self.list("}", |p| {
                let name = p.identifier()?.text.to_string();
                let local = if p.eat("as") {
                    p.identifier()?.text.to_string()
                } else {
                    name.clone()
                };
                Ok((name, local))
            })?;
            self.expect("from")?;
            path = self.string()?;
        } else if self.eat("*") {
            self.expect("as")?;
            alias = Some(self.identifier()?.text.to_string());
            self.expect("from")?;
            path = self.string()?;
        } else {
            path = self.string()?;
            if self.eat("as") {
                alias = Some(self.identifier()?.text.to_string());
            }
        }
        self.expect(";")?;
        Ok(Import {
            path,
            symbols,
            alias,
            span: self.since(start),
        })
    }

    fn contract(&mut self) -> ChainResult<Contract> {
        let start = self.start();
        let is_abstract = self.eat("abstract");
        let kind = match self.next()?.text {
            "contract" if is_abstract => ContractKind::Abstract,
            "contract" => ContractKind::Contract,
            "interface" if !is_abstract => ContractKind::Interface,
            "library" if !is_abstract => ContractKind::Library,
            _ => {
                self.at -= 1;
                return self.unexpected("'contract'");
            }
        };
        let name = self.identifier()?.text.to_string();
        let mut bases = Vec::new();
        let mut layout_at = None;
        loop {
            if bases.is_empty() && self.eat("is") {
                loop {
                    bases.push(self.invocation()?);
                    if !self.eat(",") {
                        break;
                    }
                }
            } else if layout_at.is_none() && self.eat("layout") {
                self.expect("at")?;
                layout_at = Some(self.expression()?);
            } else {
                break;
            }
        }
        self.expect("{")?;
        let mut members = Members::default();
        while self.text() != "}" {
            self.member(&mut members)?;
        }
        let close = self.next()?.start;
        Ok(Contract {
            kind,
            name,
            bases,
            layout_at,
            members,
            close,
            span: self.since(start),
        })
    }

    fn invocation(&mut self) -> ChainResult<Invocation> {
        let name = self.path()?;
        let arguments = if self.eat("(") {
            self.arguments()?.0
        } else {
            Vec::new()
        };
        Ok(Invocation { name, arguments })
    }

    fn member(&mut self, out: &mut Members) -> ChainResult<()> {
        let start = self.start();
        let named = self
            .tokens
            .get(self.at + 1)
            .is_some_and(|next| is_identifier(next));
        match self.text() {
            "function" if named || matches!(self.text_at(1), "receive" | "fallback") => {
                self.function(out)
            }
            "constructor" | "modifier" => self.function(out),
            "receive" | "fallback" if self.text_at(1) == "(" => self.function(out),
            "struct" => {
                let namespace = self
                    .peek()
                    .and_then(|token| token.doc)
                    .and_then(|doc| doc.split("@custom:storage-location").nth(1))
                    .and_then(|rest| rest.split_whitespace().next())
                    .and_then(|location| location.strip_prefix("erc7201:"))
                    .map(ToString::to_string);
                self.at += 1;
                let name = self.identifier()?.text.to_string();
                self.expect("{")?;
                let mut members = Vec::new();
                while !self.eat("}") {
                    let kind = self.type_name()?;
                    members.push((self.identifier()?.text.to_string(), kind));
                    self.expect(";")?;
                }
                out.structs.push(Struct {
                    name,
                    members,
                    namespace,
                });
                Ok(())
            }
            "enum" => {
                self.at += 1;
                let name = self.identifier()?.text.to_string();
                self.expect("{")?;
                let values = self.list("}", |p| Ok(p.identifier()?.text.to_string()))?;
                out.enums.push(Enum { name, values });
                Ok(())
            }
            "type" => {
                self.at += 1;
                let name = self.identifier()?.text.to_string();
                self.expect("is")?;
                let kind = self.type_name()?;
                self.expect(";")?;
                out.value_types.push((name, kind));
                Ok(())
            }
            "using" => {
                self.at += 1;
                let names = if self.eat("{") {
                    self.list("}", |p| {
                        let path = p.path()?;
                        if p.eat("as") {
                            p.next()?;
                        }
                        Ok(path)
                    })?
                } else {
                    vec![self.path()?]
                };
                self.expect("for")?;
                if !self.eat("*") {
                    self.type_name()?;
                }
                self.eat("global");
                self.expect(";")?;
                out.usings.push(Using { names });
                Ok(())
            }
            "event" => {
                self.at += 1;
                let event = self.named_parameters(start)?;
                self.eat("anonymous");
                self.expect(";")?;
                out.events.push(event);
                Ok(())
            }
            "error" if named && self.text_at(2) == "(" => {
                self.at += 1;
                let declared = self.named_parameters(start)?;
                self.expect(";")?;
                out.errors.push(declared);
                Ok(())
            }
            _ => {
                let variable = self.variable()?;
                out.variables.push(variable);
                Ok(())
            }
        }
    }

    fn named_parameters(&mut self, start: Span) -> ChainResult<(String, Vec<Parameter>, Span)> {
        let name = self.identifier()?.text.to_string();
        self.expect("(")?;
        let parameters = self.list(")", Self::parameter)?;
        Ok((name, parameters, self.since(start)))
    }

    fn override_list(&mut self) -> ChainResult<()> {
        if self.eat("(") {
            self.list(")", Self::path)?;
        }
        Ok(())
    }

    fn variable(&mut self) -> ChainResult<Variable> {
        let start = self.start();
        let kind = self.type_name()?;
        let mut visibility = Visibility::Internal;
        let mut storage = Storage::Regular;
        loop {
            match self.text() {
                "public" => visibility = Visibility::Public,
                "private" => visibility = Visibility::Private,
                "internal" => visibility = Visibility::Internal,
                "constant" => storage = Storage::Constant,
                "immutable" => storage = Storage::Immutable,
                "transient" if !matches!(self.text_at(1), "=" | ";") => {
                    storage = Storage::Transient;
                }
                "override" => {
                    self.at += 1;
                    self.override_list()?;
                    continue;
                }
                _ => break,
            }
            self.at += 1;
        }
        let name = self.identifier()?;
        let value = if self.eat("=") {
            Some(self.expression()?)
        } else {
            None
        };
        self.expect(";")?;
        Ok(Variable {
            name: name.text.to_string(),
            kind,
            visibility,
            storage,
            value,
            span: self.since(start),
            name_at: name.start,
        })
    }

    fn function(&mut self, out: &mut Members) -> ChainResult<()> {
        let start = self.start();
        let keyword = self.next()?.text;
        let (kind, name) = match keyword {
            "constructor" => (FunctionKind::Constructor, keyword),
            "receive" => (FunctionKind::Receive, keyword),
            "fallback" => (FunctionKind::Fallback, keyword),
            "modifier" => (FunctionKind::Modifier, self.identifier()?.text),
            _ => (FunctionKind::Function, self.identifier()?.text),
        };
        let parameters = if self.eat("(") {
            self.list(")", Self::parameter)?
        } else if kind == FunctionKind::Modifier {
            Vec::new()
        } else {
            return self.unexpected("'('");
        };
        let mut function = Function {
            kind,
            name: name.to_string(),
            parameters,
            returns: Vec::new(),
            visibility: match kind {
                FunctionKind::Constructor => Visibility::Public,
                FunctionKind::Receive | FunctionKind::Fallback => Visibility::External,
                _ => Visibility::Internal,
            },
            mutability: Mutability::Nonpayable,
            is_virtual: false,
            is_override: false,
            modifiers: Vec::new(),
            body: None,
            span: start,
        };
        loop {
            match self.text() {
                "external" => function.visibility = Visibility::External,
                "public" => function.visibility = Visibility::Public,
                "internal" => function.visibility = Visibility::Internal,
                "private" => function.visibility = Visibility::Private,
                "pure" => function.mutability = Mutability::Pure,
                "view" => function.mutability = Mutability::View,
                "payable" => function.mutability = Mutability::Payable,
                "virtual" => function.is_virtual = true,
                "override" => {
                    self.at += 1;
                    function.is_override = true;
                    self.override_list()?;
                    continue;
                }
                "returns" => {
                    self.at += 1;
                    self.expect("(")?;
                    function.returns = self.list(")", Self::parameter)?;
                    continue;
                }
                "{" => {
                    function.body = Some(self.block()?);
                    break;
                }
                ";" => {
                    self.at += 1;
                    break;
                }
                _ => {
                    let modifier = self.invocation()?;
                    function.modifiers.push(modifier);
                    continue;
                }
            }
            self.at += 1;
        }
        function.span = self.since(start);
        out.functions.push(function);
        Ok(())
    }

    fn parameter(&mut self) -> ChainResult<Parameter> {
        let start = self.start();
        let kind = self.type_name()?;
        let mut location = None;
        let mut indexed = false;
        loop {
            match self.text() {
                "memory" => location = Some(Location::Memory),
                "calldata" => location = Some(Location::Calldata),
                "storage" => location = Some(Location::Storage),
                "indexed" => indexed = true,
                _ => break,
            }
            self.at += 1;
        }
        let name = self.optional_name();
        Ok(Parameter {
            kind,
            location,
            indexed,
            name,
            span: self.since(start),
        })
    }

    fn type_name(&mut self) -> ChainResult<TypeName> {
        self.nested(|p| {
            let mut out = match p.text() {
                "mapping" => {
                    p.at += 1;
                    p.expect("(")?;
                    let key = p.type_name()?;
                    let key_name = p.optional_name();
                    p.expect("=>")?;
                    let value = p.type_name()?;
                    let names = [key_name, p.optional_name()];
                    p.expect(")")?;
                    TypeName::Mapping(Box::new(key), Box::new(value), names)
                }
                "function" => {
                    p.at += 1;
                    p.expect("(")?;
                    p.list(")", Self::parameter)?;
                    let mut external = false;
                    loop {
                        match p.text() {
                            "external" => external = true,
                            "internal" | "pure" | "view" | "payable" => {}
                            "returns" => {
                                p.at += 1;
                                p.expect("(")?;
                                p.list(")", Self::parameter)?;
                                continue;
                            }
                            _ => break,
                        }
                        p.at += 1;
                    }
                    TypeName::Function { external }
                }
                word if is_elementary(word) => {
                    p.at += 1;
                    if word == "address" {
                        p.eat("payable");
                    }
                    TypeName::Elementary(match word {
                        "uint" => "uint256".to_string(),
                        "int" => "int256".to_string(),
                        word => word.to_string(),
                    })
                }
                _ => TypeName::User(p.path()?),
            };
            let mut levels = 0;
            while p.eat("[") {
                levels += 1;
                if levels > MAX_NESTING {
                    return p.unexpected("a type with fewer dimensions");
                }
                let length = if p.text() == "]" {
                    None
                } else {
                    Some(Box::new(p.expression()?))
                };
                p.expect("]")?;
                out = TypeName::Array(Box::new(out), length);
            }
            Ok(out)
        })
    }

    fn optional_name(&mut self) -> Option<String> {
        let token = self.peek().filter(is_identifier)?;
        self.at += 1;
        Some(token.text.to_string())
    }

    // --- statements -------------------------------------------------------

    fn block(&mut self) -> ChainResult<Vec<Statement>> {
        self.nested(|p| {
            p.expect("{")?;
            let mut out = Vec::new();
            while !p.eat("}") {
                out.push(p.statement()?);
            }
            Ok(out)
        })
    }

    fn boxed_statement(&mut self) -> ChainResult<Box<Statement>> {
        self.nested(|p| p.statement().map(Box::new))
    }

    fn statement(&mut self) -> ChainResult<Statement> {
        let start = self.start();
        let kind = match self.text() {
            "{" => StatementKind::Block(self.block()?),
            "unchecked" => {
                self.at += 1;
                StatementKind::Block(self.block()?)
            }
            "if" => {
                self.at += 1;
                self.expect("(")?;
                let condition = self.expression()?;
                self.expect(")")?;
                let yes = self.boxed_statement()?;
                let no = if self.eat("else") {
                    Some(self.boxed_statement()?)
                } else {
                    None
                };
                StatementKind::If(condition, yes, no)
            }
            "for" => self.for_loop()?,
            "while" => {
                self.at += 1;
                self.expect("(")?;
                let condition = self.expression()?;
                self.expect(")")?;
                StatementKind::While(condition, self.boxed_statement()?)
            }
            "do" => {
                self.at += 1;
                let body = self.boxed_statement()?;
                self.expect("while")?;
                self.expect("(")?;
                let condition = self.expression()?;
                self.expect(")")?;
                self.expect(";")?;
                StatementKind::While(condition, body)
            }
            "try" => self.try_statement()?,
            "assembly" => self.assembly()?,
            "return" => {
                self.at += 1;
                let value = if self.text() == ";" {
                    None
                } else {
                    Some(self.expression()?)
                };
                self.expect(";")?;
                StatementKind::Return(value)
            }
            word @ ("break" | "continue") => {
                self.at += 1;
                self.expect(";")?;
                if word == "break" {
                    StatementKind::Break
                } else {
                    StatementKind::Continue
                }
            }
            "emit" => {
                self.at += 1;
                let event = self.expression()?;
                self.expect(";")?;
                StatementKind::Emit(event)
            }
            "revert" if self.tokens.get(self.at + 1).is_some_and(is_identifier) => {
                self.at += 1;
                let reason = self.expression()?;
                self.expect(";")?;
                StatementKind::Revert(reason)
            }
            "_" if self.text_at(1) == ";" => {
                self.at += 2;
                StatementKind::Placeholder
            }
            _ => self.simple_statement()?,
        };
        Ok(Statement {
            kind,
            span: self.since(start),
        })
    }

    fn for_loop(&mut self) -> ChainResult<StatementKind> {
        self.expect("for")?;
        self.expect("(")?;
        let init = if self.eat(";") {
            None
        } else {
            let start = self.start();
            let kind = self.simple_statement()?;
            Some(Box::new(Statement {
                kind,
                span: self.since(start),
            }))
        };
        let condition = if self.text() == ";" {
            None
        } else {
            Some(self.expression()?)
        };
        self.expect(";")?;
        let step = if self.text() == ")" {
            None
        } else {
            Some(self.expression()?)
        };
        self.expect(")")?;
        Ok(StatementKind::For {
            init,
            condition,
            step,
            body: self.boxed_statement()?,
        })
    }

    fn try_statement(&mut self) -> ChainResult<StatementKind> {
        self.expect("try")?;
        let call = self.expression()?;
        let returns = if self.eat("returns") {
            self.expect("(")?;
            self.list(")", Self::parameter)?
        } else {
            Vec::new()
        };
        let body = self.block()?;
        let mut catches = Vec::new();
        while self.eat("catch") {
            self.optional_name();
            let names = if self.eat("(") {
                self.list(")", Self::parameter)?
            } else {
                Vec::new()
            };
            catches.push((names, self.block()?));
        }
        Ok(StatementKind::Try {
            call,
            returns,
            body,
            catches,
        })
    }

    fn assembly(&mut self) -> ChainResult<StatementKind> {
        self.expect("assembly")?;
        while self.peek().is_some_and(|t| t.kind == Kind::Text) {
            self.at += 1;
        }
        if self.eat("(") {
            while !self.eat(")") {
                self.next()?;
            }
        }
        self.expect("{")?;
        let mut open = 1_usize;
        let mut words = Vec::new();
        while open > 0 {
            let token = self.next()?;
            match token.text {
                "{" => open += 1,
                "}" => open -= 1,
                text if token.kind == Kind::Word => words.push(text.to_string()),
                _ => {}
            }
        }
        Ok(StatementKind::Assembly(words))
    }

    /// A declaration or an expression, with its semicolon.
    fn simple_statement(&mut self) -> ChainResult<StatementKind> {
        let before = self.at;
        if let Ok(names) = self.declaration() {
            let value = if self.eat("=") {
                Some(self.expression()?)
            } else {
                None
            };
            self.expect(";")?;
            return Ok(StatementKind::Declare(names, value));
        }
        self.at = before;
        let expression = self.expression()?;
        self.expect(";")?;
        Ok(StatementKind::Expression(expression))
    }

    /// `type name` or `(type name, , type name)`, followed by `=` or `;`. An
    /// error means that the statement is something else.
    fn declaration(&mut self) -> ChainResult<Vec<Option<Parameter>>> {
        let names = if self.eat("(") {
            let mut names = Vec::new();
            loop {
                names.push(if matches!(self.text(), "," | ")") {
                    None
                } else {
                    Some(self.parameter()?)
                });
                if self.eat(")") {
                    break;
                }
                self.expect(",")?;
            }
            names
        } else {
            vec![Some(self.parameter()?)]
        };
        let named = names.iter().flatten().all(|p| p.name.is_some());
        let some = names.iter().any(Option::is_some);
        if named && some && matches!(self.text(), "=" | ";") {
            Ok(names)
        } else {
            self.unexpected("a declaration")
        }
    }

    // --- expressions ------------------------------------------------------

    fn make(&self, kind: ExprKind, start: Span) -> ChainResult<Expr> {
        let out = Expr::new(kind, self.since(start));
        if out.depth > MAX_DEPTH {
            return Err(error(
                start.line,
                format!("an expression of more than {MAX_DEPTH} levels, which is not read"),
            ));
        }
        Ok(out)
    }

    fn expression(&mut self) -> ChainResult<Expr> {
        self.nested(|p| {
            let start = p.start();
            let left = p.binary(1)?;
            if p.eat("?") {
                let yes = p.expression()?;
                p.expect(":")?;
                let no = p.expression()?;
                return p.make(
                    ExprKind::Conditional(Box::new(left), Box::new(yes), Box::new(no)),
                    start,
                );
            }
            let operator = p.text();
            if matches!(
                operator,
                "=" | "+="
                    | "-="
                    | "*="
                    | "/="
                    | "%="
                    | "|="
                    | "&="
                    | "^="
                    | "<<="
                    | ">>="
                    | ">>>="
            ) {
                p.at += 1;
                let right = p.expression()?;
                return p.make(
                    ExprKind::Assign(operator.to_string(), Box::new(left), Box::new(right)),
                    start,
                );
            }
            Ok(left)
        })
    }

    /// Operators that bind at least as tight as `least`.
    fn binary(&mut self, least: u8) -> ChainResult<Expr> {
        let start = self.start();
        let mut left = self.unary()?;
        // Levels are read from the tightest to the loosest, so each operand
        // on the right is complete when it is joined.
        while let Some(level) = precedence(self.text()).filter(|level| *level >= least) {
            let mut rest = Vec::new();
            while precedence(self.text()) == Some(level) {
                let operator = self.next()?.text.to_string();
                // `**` binds to the right.
                let right = if level == 11 {
                    self.nested(|p| p.binary(level))?
                } else {
                    self.nested(|p| p.binary(level + 1))?
                };
                rest.push((operator, right));
            }
            left = self.make(ExprKind::Binary(Box::new(left), rest), start)?;
        }
        Ok(left)
    }

    fn unary(&mut self) -> ChainResult<Expr> {
        let start = self.start();
        let operator = self.text();
        if matches!(operator, "!" | "-" | "~" | "++" | "--" | "delete") {
            self.at += 1;
            let operand = self.nested(Self::unary)?;
            return self.make(
                ExprKind::Prefix(operator.to_string(), Box::new(operand)),
                start,
            );
        }
        let mut out = self.primary()?;
        loop {
            let kind = match self.text() {
                "." => {
                    self.at += 1;
                    // `.address`, `.selector` and the like may be keywords.
                    let member = self.next()?;
                    if member.kind != Kind::Word {
                        self.at -= 1;
                        return self.unexpected("a member");
                    }
                    ExprKind::Member(Box::new(out), member.text.to_string())
                }
                "[" => {
                    self.at += 1;
                    let mut at = Vec::new();
                    loop {
                        match self.text() {
                            "]" => {
                                self.at += 1;
                                break;
                            }
                            ":" => self.at += 1,
                            _ => at.push(self.expression()?),
                        }
                    }
                    ExprKind::Index(Box::new(out), at)
                }
                "(" => {
                    self.at += 1;
                    let (arguments, names) = self.arguments()?;
                    ExprKind::Call(Box::new(out), arguments, names)
                }
                "{" if self.text_at(2) == ":" => {
                    self.at += 1;
                    let options = self.list("}", Self::named_value)?;
                    ExprKind::Options(Box::new(out), options)
                }
                operator @ ("++" | "--") => {
                    self.at += 1;
                    ExprKind::Postfix(operator.to_string(), Box::new(out))
                }
                _ => return Ok(out),
            };
            out = self.make(kind, start)?;
        }
    }

    fn named_value(&mut self) -> ChainResult<(String, Expr)> {
        let name = self.identifier()?.text.to_string();
        self.expect(":")?;
        Ok((name, self.expression()?))
    }

    /// The arguments after `(`, up to and with `)`.
    fn arguments(&mut self) -> ChainResult<(Vec<Expr>, Option<Vec<String>>)> {
        if self.eat("{") {
            let named = self.list("}", Self::named_value)?;
            self.expect(")")?;
            let (names, values) = named.into_iter().unzip();
            return Ok((values, Some(names)));
        }
        Ok((self.list(")", Self::expression)?, None))
    }

    fn primary(&mut self) -> ChainResult<Expr> {
        let start = self.start();
        let Some(token) = self.peek() else {
            return self.unexpected("an expression");
        };
        let kind = match token.kind {
            Kind::Number => {
                self.at += 1;
                let unit = Some(self.text())
                    .filter(|word| UNITS.contains(word))
                    .map(ToString::to_string);
                if unit.is_some() {
                    self.at += 1;
                }
                ExprKind::Number(token.text.to_string(), unit)
            }
            Kind::Text => {
                let mut parts = Vec::new();
                while let Some(token) = self.peek().filter(|t| t.kind == Kind::Text) {
                    self.at += 1;
                    parts.push(token.text.to_string());
                }
                ExprKind::Text(parts)
            }
            Kind::Word if token.text == "new" => {
                self.at += 1;
                ExprKind::New(self.type_name()?)
            }
            Kind::Word
                if is_identifier(&token)
                    || is_elementary(token.text)
                    || matches!(token.text, "this" | "true" | "false" | "payable" | "type") =>
            {
                self.at += 1;
                if token.text == "address" {
                    self.eat("payable");
                }
                ExprKind::Name(token.text.to_string())
            }
            Kind::Symbol if token.text == "(" => {
                self.at += 1;
                let mut items = Vec::new();
                loop {
                    items.push(if matches!(self.text(), "," | ")") {
                        None
                    } else {
                        Some(self.expression()?)
                    });
                    if self.eat(")") {
                        break;
                    }
                    self.expect(",")?;
                }
                ExprKind::Tuple(items)
            }
            Kind::Symbol if token.text == "[" => {
                self.at += 1;
                ExprKind::Array(self.list("]", Self::expression)?)
            }
            _ => return self.unexpected("an expression"),
        };
        self.make(kind, start)
    }
}
