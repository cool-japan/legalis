//! The syntax tree of a Solidity source.

/// A range of bytes of the source, and the line where it starts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Span {
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) line: usize,
}

impl Span {
    /// The text of the range.
    pub(crate) fn text<'s>(&self, source: &'s str) -> &'s str {
        source.get(self.start..self.end).unwrap_or_default()
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct SourceUnit {
    pub(crate) imports: Vec<Import>,
    pub(crate) contracts: Vec<Contract>,
    /// What is declared outside contracts.
    pub(crate) free: Members,
}

#[derive(Debug, Clone)]
pub(crate) struct Import {
    pub(crate) path: String,
    /// `(name, local name)` of `import {name as local} from "path"`.
    pub(crate) symbols: Vec<(String, String)>,
    /// The local name of the whole file.
    pub(crate) alias: Option<String>,
    pub(crate) span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ContractKind {
    Contract,
    Abstract,
    Interface,
    Library,
}

#[derive(Debug, Clone)]
pub(crate) struct Contract {
    pub(crate) kind: ContractKind,
    pub(crate) name: String,
    pub(crate) bases: Vec<Invocation>,
    /// The expression of `layout at`.
    pub(crate) layout_at: Option<Expr>,
    pub(crate) members: Members,
    /// Offset of the closing brace.
    pub(crate) close: usize,
    pub(crate) span: Span,
}

/// Declarations of a contract or of a file.
#[derive(Debug, Clone, Default)]
pub(crate) struct Members {
    pub(crate) variables: Vec<Variable>,
    pub(crate) functions: Vec<Function>,
    pub(crate) structs: Vec<Struct>,
    pub(crate) enums: Vec<Enum>,
    /// `type name is elementary`.
    pub(crate) value_types: Vec<(String, TypeName)>,
    pub(crate) usings: Vec<Using>,
    /// Events and errors: `(name, parameters, span)`.
    pub(crate) events: Vec<(String, Vec<Parameter>, Span)>,
    pub(crate) errors: Vec<(String, Vec<Parameter>, Span)>,
}

#[derive(Debug, Clone)]
pub(crate) struct Using {
    /// The library, or the functions between braces.
    pub(crate) names: Vec<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct Struct {
    pub(crate) name: String,
    pub(crate) members: Vec<(String, TypeName)>,
    /// The namespace of `@custom:storage-location erc7201:<id>`.
    pub(crate) namespace: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct Enum {
    pub(crate) name: String,
    pub(crate) values: Vec<String>,
}

/// A base contract or a modifier with its arguments.
#[derive(Debug, Clone)]
pub(crate) struct Invocation {
    pub(crate) name: String,
    pub(crate) arguments: Vec<Expr>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Visibility {
    External,
    Public,
    Internal,
    Private,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Storage {
    Regular,
    Transient,
    Constant,
    Immutable,
}

#[derive(Debug, Clone)]
pub(crate) struct Variable {
    pub(crate) name: String,
    pub(crate) kind: TypeName,
    pub(crate) visibility: Visibility,
    pub(crate) storage: Storage,
    pub(crate) value: Option<Expr>,
    pub(crate) span: Span,
    /// Offset of the name.
    pub(crate) name_at: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FunctionKind {
    Function,
    Constructor,
    Receive,
    Fallback,
    Modifier,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mutability {
    Pure,
    View,
    Nonpayable,
    Payable,
}

#[derive(Debug, Clone)]
pub(crate) struct Function {
    pub(crate) kind: FunctionKind,
    pub(crate) name: String,
    pub(crate) parameters: Vec<Parameter>,
    pub(crate) returns: Vec<Parameter>,
    pub(crate) visibility: Visibility,
    pub(crate) mutability: Mutability,
    pub(crate) is_virtual: bool,
    pub(crate) is_override: bool,
    /// Modifiers, and the base constructors of a constructor.
    pub(crate) modifiers: Vec<Invocation>,
    pub(crate) body: Option<Vec<Statement>>,
    pub(crate) span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Location {
    Memory,
    Calldata,
    Storage,
}

#[derive(Debug, Clone)]
pub(crate) struct Parameter {
    pub(crate) kind: TypeName,
    pub(crate) location: Option<Location>,
    /// Whether a parameter of an event is a topic.
    pub(crate) indexed: bool,
    pub(crate) name: Option<String>,
    pub(crate) span: Span,
}

#[derive(Debug, Clone)]
pub(crate) enum TypeName {
    Elementary(String),
    /// A name, possibly with dots.
    User(String),
    /// The types and the names of the key and the value.
    Mapping(Box<TypeName>, Box<TypeName>, [Option<String>; 2]),
    Array(Box<TypeName>, Option<Box<Expr>>),
    Function {
        external: bool,
    },
}

#[derive(Debug, Clone)]
pub(crate) struct Statement {
    pub(crate) kind: StatementKind,
    pub(crate) span: Span,
}

#[derive(Debug, Clone)]
pub(crate) enum StatementKind {
    Block(Vec<Statement>),
    If(Expr, Box<Statement>, Option<Box<Statement>>),
    For {
        init: Option<Box<Statement>>,
        condition: Option<Expr>,
        step: Option<Expr>,
        body: Box<Statement>,
    },
    While(Expr, Box<Statement>),
    /// A declaration of local variables.
    Declare(Vec<Option<Parameter>>, Option<Expr>),
    Expression(Expr),
    Emit(Expr),
    Revert(Expr),
    Return(Option<Expr>),
    Try {
        call: Expr,
        returns: Vec<Parameter>,
        body: Vec<Statement>,
        catches: Vec<(Vec<Parameter>, Vec<Statement>)>,
    },
    Break,
    Continue,
    /// `_;` in a modifier.
    Placeholder,
    /// Every word of an assembly block.
    Assembly(Vec<String>),
}

#[derive(Debug, Clone)]
pub(crate) struct Expr {
    pub(crate) kind: ExprKind,
    pub(crate) span: Span,
    /// Levels of the tree below and including this node.
    pub(crate) depth: usize,
}

#[derive(Debug, Clone)]
pub(crate) enum ExprKind {
    /// A name, `true`, `false` or the name of an elementary type.
    Name(String),
    /// A number and its unit (`1 ether`).
    Number(String, Option<String>),
    /// String literals, as written.
    Text(Vec<String>),
    Member(Box<Expr>, String),
    Index(Box<Expr>, Vec<Expr>),
    /// The arguments, with their names in `f({name: value})`.
    Call(Box<Expr>, Vec<Expr>, Option<Vec<String>>),
    /// `f{value: 1}`.
    Options(Box<Expr>, Vec<(String, Expr)>),
    New(TypeName),
    /// A prefix operator: `!`, `-`, `~`, `++`, `--`, `delete`.
    Prefix(String, Box<Expr>),
    /// `++` or `--` after the operand.
    Postfix(String, Box<Expr>),
    /// Operators of one precedence, evaluated from the left (`**` from the
    /// right, with a single operator per node).
    Binary(Box<Expr>, Vec<(String, Expr)>),
    Assign(String, Box<Expr>, Box<Expr>),
    Conditional(Box<Expr>, Box<Expr>, Box<Expr>),
    Tuple(Vec<Option<Expr>>),
    Array(Vec<Expr>),
}

impl Expr {
    pub(crate) fn new(kind: ExprKind, span: Span) -> Self {
        let mut out = Self {
            kind,
            span,
            depth: 0,
        };
        out.depth = 1 + out.children().iter().map(|c| c.depth).max().unwrap_or(0);
        out
    }

    pub(crate) fn name(&self) -> Option<&str> {
        match &self.kind {
            ExprKind::Name(name) => Some(name),
            _ => None,
        }
    }

    /// The expressions directly below this one.
    pub(crate) fn children(&self) -> Vec<&Expr> {
        match &self.kind {
            ExprKind::Name(_) | ExprKind::Number(..) | ExprKind::Text(_) | ExprKind::New(_) => {
                Vec::new()
            }
            ExprKind::Member(of, _) | ExprKind::Prefix(_, of) | ExprKind::Postfix(_, of) => {
                vec![of]
            }
            ExprKind::Index(of, more) | ExprKind::Call(of, more, _) => {
                std::iter::once(&**of).chain(more).collect()
            }
            ExprKind::Options(of, more) => std::iter::once(&**of)
                .chain(more.iter().map(|(_, value)| value))
                .collect(),
            ExprKind::Binary(first, rest) => std::iter::once(&**first)
                .chain(rest.iter().map(|(_, value)| value))
                .collect(),
            ExprKind::Assign(_, left, right) => vec![left, right],
            ExprKind::Conditional(a, b, c) => vec![a, b, c],
            ExprKind::Tuple(items) => items.iter().flatten().collect(),
            ExprKind::Array(items) => items.iter().collect(),
        }
    }

    /// Calls `f` for this expression and all below it, from the outside in.
    pub(crate) fn walk<'a>(&'a self, f: &mut dyn FnMut(&'a Expr)) {
        f(self);
        for child in self.children() {
            child.walk(f);
        }
    }

    /// The expression without parentheses around it.
    pub(crate) fn bare(&self) -> &Expr {
        match &self.kind {
            ExprKind::Tuple(items) => match items.as_slice() {
                [Some(only)] => only.bare(),
                _ => self,
            },
            _ => self,
        }
    }
}

impl Statement {
    /// The statements directly below this one.
    pub(crate) fn statements(&self) -> Vec<&Statement> {
        match &self.kind {
            StatementKind::Block(all) => all.iter().collect(),
            StatementKind::If(_, yes, no) => std::iter::once(&**yes).chain(no.as_deref()).collect(),
            StatementKind::For { init, body, .. } => {
                init.as_deref().into_iter().chain([&**body]).collect()
            }
            StatementKind::While(_, body) => vec![body],
            StatementKind::Try { body, catches, .. } => body
                .iter()
                .chain(catches.iter().flat_map(|(_, body)| body))
                .collect(),
            _ => Vec::new(),
        }
    }

    /// The expressions that belong to this statement itself.
    pub(crate) fn expressions(&self) -> Vec<&Expr> {
        match &self.kind {
            StatementKind::If(e, ..)
            | StatementKind::While(e, _)
            | StatementKind::Expression(e)
            | StatementKind::Emit(e)
            | StatementKind::Revert(e)
            | StatementKind::Try { call: e, .. } => vec![e],
            StatementKind::For {
                condition, step, ..
            } => condition.iter().chain(step).collect(),
            StatementKind::Declare(_, value) | StatementKind::Return(value) => {
                value.iter().collect()
            }
            _ => Vec::new(),
        }
    }

    /// The local variables that this statement itself declares.
    pub(crate) fn declared(&self) -> Vec<&Parameter> {
        match &self.kind {
            StatementKind::Declare(names, _) => names.iter().flatten().collect(),
            StatementKind::Try {
                returns, catches, ..
            } => returns
                .iter()
                .chain(catches.iter().flat_map(|(names, _)| names))
                .collect(),
            _ => Vec::new(),
        }
    }

    /// Calls `f` for this statement and all below it.
    pub(crate) fn walk<'a>(&'a self, f: &mut dyn FnMut(&'a Statement)) {
        f(self);
        for statement in self.statements() {
            statement.walk(f);
        }
    }
}

/// Calls `f` for every expression in `body`, from the outside in.
pub(crate) fn walk_expressions<'a>(body: &'a [Statement], f: &mut dyn FnMut(&'a Expr)) {
    for statement in body {
        statement.walk(&mut |statement| {
            for expression in statement.expressions() {
                expression.walk(f);
            }
        });
    }
}
