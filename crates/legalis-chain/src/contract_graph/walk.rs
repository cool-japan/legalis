//! From the syntax tree to the graph.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use super::{ContractGraph, EdgeKind, FunctionFacts, GraphEdge, GraphNode, NodeKind};
use crate::functions::ChainResult;
use crate::solidity::ast::*;
use crate::solidity::scope::{Id, Sources};
use crate::types_19::GeneratedContract;

/// A function: its unit, its contract (`None` for a free one), its number.
type Place = (usize, Option<usize>, usize);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Key {
    Function(Place),
    Variable(Id, usize),
    External(String),
}

/// What a name means inside a function.
#[derive(Debug, Clone, Copy)]
struct Local<'a> {
    kind: &'a TypeName,
    /// The state variable that a storage pointer refers to.
    stands_for: Option<usize>,
}

/// A function of the lineage: the position of its contract, where it is, and a
/// number for its [`Builder::identity`].
type Inherited = (usize, Place, usize);

/// The declarations by their names, so that no call has to look at every
/// function of the sources.
#[derive(Default)]
struct Names<'a> {
    /// Functions by unit, contract, name and number of parameters.
    functions: HashMap<(usize, Option<usize>, &'a str, usize), Vec<usize>>,
    /// Functions of the lineage, by name and number of parameters.
    inherited: HashMap<(&'a str, usize), Vec<Inherited>>,
    /// Contracts with a function of a name.
    declares: HashSet<(Id, &'a str)>,
    structs: HashMap<&'a str, &'a Struct>,
    /// Nodes of the variables of the lineage, by contract and name.
    variables: HashMap<(Id, &'a str), usize>,
    /// The nearest variable of a name that is not private.
    visible: HashMap<&'a str, usize>,
    /// The types of the variables, by node.
    kinds: HashMap<usize, &'a TypeName>,
    /// What `using` names, by unit and contract.
    usings: HashMap<(usize, Option<Id>), Vec<&'a str>>,
}

struct Builder<'a, 's> {
    sources: &'a Sources<'s>,
    order: Vec<Id>,
    nodes: Vec<GraphNode>,
    index: BTreeMap<Key, usize>,
    edges: BTreeSet<GraphEdge>,
    queue: Vec<(Place, usize)>,
    names: Names<'a>,
}

/// Members of an address that run code elsewhere.
const LOW_LEVEL: [&str; 5] = ["call", "delegatecall", "staticcall", "transfer", "send"];
/// Names with members that are part of the language.
const LANGUAGE: [&str; 8] = [
    "abi", "block", "msg", "tx", "type", "string", "bytes", "address",
];

pub(super) fn graph(
    contract: &GeneratedContract,
    dependencies: &[GeneratedContract],
) -> ChainResult<ContractGraph> {
    let sources = Sources::read(
        std::iter::once(contract).chain(dependencies),
        "a graph of the functions",
    )?;
    let main = sources.main(0)?;
    let lineage = sources.lineage(main)?;
    let mut builder = Builder {
        sources: &sources,
        order: lineage.order,
        nodes: Vec::new(),
        index: BTreeMap::new(),
        edges: BTreeSet::new(),
        queue: Vec::new(),
        names: Names::default(),
    };
    builder.name_functions();
    builder.start();
    while let Some((place, node)) = builder.queue.pop() {
        builder.function(place, node);
    }
    Ok(ContractGraph {
        contract: sources.contract(main).name.clone(),
        nodes: builder.nodes,
        edges: builder.edges.into_iter().collect(),
        missing: lineage.missing,
    })
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `uint` and `uint256` are one type.
pub(crate) fn canonical(kind: &TypeName, source: &str) -> String {
    match kind {
        TypeName::Elementary(name) if name == "uint" => "uint256".to_string(),
        TypeName::Elementary(name) if name == "int" => "int256".to_string(),
        TypeName::Elementary(name) | TypeName::User(name) => name.clone(),
        TypeName::Mapping(key, value, _) => {
            format!("{}=>{}", canonical(key, source), canonical(value, source))
        }
        TypeName::Array(of, length) => format!(
            "{}[{}]",
            canonical(of, source),
            length.as_ref().map_or("", |l| l.span.text(source))
        ),
        TypeName::Function { .. } => "function".to_string(),
    }
}

impl<'a, 's: 'a> Builder<'a, 's> {
    fn declaration(&self, (unit, owner, number): Place) -> &'a Function {
        let tree = &self.sources.units[unit].tree;
        let members = owner.map_or(&tree.free, |index| &tree.contracts[index].members);
        &members.functions[number]
    }

    /// What a function has in common with those that override it.
    fn identity(&self, place: Place) -> (String, Vec<String>) {
        let source = self.sources.units[place.0].source;
        let of = self.declaration(place);
        let kinds = of.parameters.iter().map(|p| canonical(&p.kind, source));
        (of.name.clone(), kinds.collect())
    }

    /// Every function of the lineage from `from` on, without those that a
    /// more derived contract overrides.
    fn current(&self, from: usize) -> Vec<Place> {
        let mut seen = BTreeSet::new();
        let mut out = Vec::new();
        for id in self.order.iter().skip(from) {
            for (number, function) in self
                .sources
                .contract(*id)
                .members
                .functions
                .iter()
                .enumerate()
            {
                let place = (id.unit, Some(id.index), number);
                let constructor = function.kind == FunctionKind::Constructor;
                if constructor
                    || function.visibility == Visibility::Private
                    || seen.insert(self.identity(place))
                {
                    out.push(place);
                }
            }
        }
        out
    }

    fn name_functions(&mut self) {
        let sources = self.sources;
        for (unit, u) in sources.units.iter().enumerate() {
            let contracts = u.tree.contracts.iter().enumerate();
            let contracts = contracts.map(|(index, c)| (Some(index), &c.members));
            for (owner, members) in contracts.chain([(None, &u.tree.free)]) {
                for of in &members.structs {
                    self.names.structs.entry(&of.name).or_insert(of);
                }
                for (number, of) in members.functions.iter().enumerate() {
                    let key = (unit, owner, of.name.as_str(), of.parameters.len());
                    self.names.functions.entry(key).or_default().push(number);
                    if let Some(index) = owner {
                        self.names.declares.insert((Id { unit, index }, &of.name));
                    }
                }
            }
        }
        let mut identities = HashMap::new();
        for (position, id) in self.order.iter().enumerate() {
            let functions = &sources.contract(*id).members.functions;
            for (number, of) in functions.iter().enumerate() {
                let place = (id.unit, Some(id.index), number);
                let next = identities.len();
                let identity = *identities.entry(self.identity(place)).or_insert(next);
                self.names
                    .inherited
                    .entry((&of.name, of.parameters.len()))
                    .or_default()
                    .push((position, place, identity));
            }
        }
    }

    /// What [`Self::current`] has with this name and number of parameters.
    fn inherited(&self, from: usize, name: &str, count: usize) -> Vec<Place> {
        let mut seen = HashSet::new();
        let named = self.names.inherited.get(&(name, count));
        named
            .into_iter()
            .flatten()
            .filter(|(position, place, identity)| {
                let of = self.declaration(*place);
                *position >= from
                    && (of.kind == FunctionKind::Constructor
                        || of.visibility == Visibility::Private
                        || seen.insert(*identity))
            })
            .map(|(_, place, _)| *place)
            .collect()
    }

    fn start(&mut self) {
        for place in self.current(0) {
            self.function_node(place);
        }
        for id in self.order.clone() {
            let contract = self.sources.contract(id);
            for (number, variable) in contract.members.variables.iter().enumerate() {
                let node = self.nodes.len();
                self.index.insert(Key::Variable(id, number), node);
                self.names.kinds.insert(node, &variable.kind);
                self.names
                    .variables
                    .entry((id, &variable.name))
                    .or_insert(node);
                if variable.visibility != Visibility::Private {
                    self.names.visible.entry(&variable.name).or_insert(node);
                }
                self.nodes.push(GraphNode {
                    kind: NodeKind::Variable,
                    name: variable.name.clone(),
                    owner: Some(contract.name.clone()),
                    line: Some(variable.span.line),
                    declaration: one_line(variable.span.text(self.sources.source(id))),
                    function: None,
                });
            }
        }
        self.queue.reverse();
    }

    fn function_node(&mut self, place: Place) -> usize {
        if let Some(node) = self.index.get(&Key::Function(place)) {
            return *node;
        }
        let of = self.declaration(place);
        let (unit, owner, _) = place;
        let source = self.sources.units[unit].source;
        let tree = &self.sources.units[unit].tree;
        let owner = owner.map(|index| &tree.contracts[index]);
        let outside = matches!(of.visibility, Visibility::External | Visibility::Public);
        let kind = match of.kind {
            FunctionKind::Constructor => NodeKind::Constructor,
            FunctionKind::Modifier => NodeKind::Modifier,
            _ if !outside => NodeKind::Internal,
            _ if matches!(of.mutability, Mutability::View | Mutability::Pure) => NodeKind::View,
            _ => NodeKind::Entry,
        };
        // Without the comments, and up to the body.
        let head = source.get(of.span.start..).unwrap_or_default();
        let head = &head[..head.find(['{', ';']).unwrap_or(head.len())];
        let head: Vec<&str> = head
            .lines()
            .map(|line| line.split("//").next().unwrap_or_default())
            .collect();
        let node = self.nodes.len();
        self.nodes.push(GraphNode {
            kind,
            name: of.name.clone(),
            owner: owner.map(|c| c.name.clone()),
            line: Some(of.span.line),
            declaration: one_line(&head.join(" ")),
            function: Some(FunctionFacts {
                payable: of.mutability == Mutability::Payable,
                ..FunctionFacts::default()
            }),
        });
        self.index.insert(Key::Function(place), node);
        self.queue.push((place, node));
        node
    }

    fn external(&mut self, from: usize, name: String) {
        let node = if let Some(node) = self.index.get(&Key::External(name.clone())) {
            *node
        } else {
            let node = self.nodes.len();
            self.index.insert(Key::External(name.clone()), node);
            self.nodes.push(GraphNode {
                kind: NodeKind::External,
                name: name.clone(),
                owner: None,
                line: None,
                declaration: name,
                function: None,
            });
            node
        };
        self.edge(from, node, EdgeKind::Calls);
    }

    fn edge(&mut self, from: usize, to: usize, kind: EdgeKind) {
        self.edges.insert(GraphEdge { from, to, kind });
    }

    fn calls(&mut self, from: usize, places: &[Place]) {
        for place in places {
            let to = self.function_node(*place);
            self.edge(from, to, EdgeKind::Calls);
        }
    }

    /// The functions named `name` that take `count` arguments, among
    /// `places`.
    fn matching(
        &self,
        places: Vec<Place>,
        owner: Option<Id>,
        name: &str,
        count: usize,
        kind: FunctionKind,
    ) -> Vec<Place> {
        places
            .into_iter()
            .filter(|place| {
                let of = self.declaration(*place);
                let hidden = of.visibility == Visibility::Private
                    && owner.map(|id| (id.unit, Some(id.index))) != Some((place.0, place.1));
                of.kind == kind
                    && of.name == name
                    && of.parameters.len() == count
                    && of.body.is_some()
                    && !hidden
            })
            .collect()
    }

    /// The functions of a contract, or outside of any, with this name and
    /// number of parameters.
    fn members_of(
        &self,
        unit: usize,
        owner: Option<usize>,
        name: &str,
        count: usize,
    ) -> Vec<Place> {
        let numbers = self.names.functions.get(&(unit, owner, name, count));
        let numbers = numbers.into_iter().flatten();
        numbers.map(|number| (unit, owner, *number)).collect()
    }

    fn free(&self, name: &str, count: usize) -> Vec<Place> {
        (0..self.sources.units.len())
            .flat_map(|unit| self.members_of(unit, None, name, count))
            .collect()
    }

    fn variable(&self, owner: Option<Id>, name: &str) -> Option<usize> {
        let own = self.names.variables.get(&(owner?, name));
        own.or_else(|| self.names.visible.get(name)).copied()
    }

    fn variable_type(&self, node: usize) -> Option<&'a TypeName> {
        self.names.kinds.get(&node).copied()
    }

    /// The names that `using` lists for what is written in a contract.
    fn usings(&mut self, unit: usize, owner: Option<Id>) {
        if self.names.usings.contains_key(&(unit, owner)) {
            return;
        }
        let sources = self.sources;
        let contracts = self.order.iter().chain(&owner);
        let contracts = contracts.flat_map(|id| &sources.contract(*id).members.usings);
        let all = sources.units[unit].tree.free.usings.iter().chain(contracts);
        let names: BTreeSet<&str> = all
            .flat_map(|using| &using.names)
            .map(String::as_str)
            .collect();
        let names = names.into_iter().collect();
        self.names.usings.insert((unit, owner), names);
    }

    fn function(&mut self, place: Place, node: usize) {
        let of = self.declaration(place);
        let owner = place.1.map(|index| Id {
            unit: place.0,
            index,
        });
        self.usings(place.0, owner);
        let mut walk = Walk {
            graph: self,
            unit: place.0,
            owner,
            node,
            scopes: vec![BTreeMap::new()],
            facts: FunctionFacts {
                payable: of.mutability == Mutability::Payable,
                ..FunctionFacts::default()
            },
        };
        for parameter in of.parameters.iter().chain(&of.returns) {
            walk.declare(parameter, None);
        }
        for invocation in &of.modifiers {
            for argument in &invocation.arguments {
                walk.read(argument);
            }
            walk.modifier(invocation, of.kind == FunctionKind::Constructor);
        }
        for statement in of.body.iter().flatten() {
            walk.statement(statement);
        }
        let mut facts = walk.facts;
        facts.emits.sort();
        facts.emits.dedup();
        self.nodes[node].function = Some(facts);
    }
}

struct Walk<'g, 'a, 's> {
    graph: &'g mut Builder<'a, 's>,
    unit: usize,
    owner: Option<Id>,
    node: usize,
    scopes: Vec<BTreeMap<&'a str, Local<'a>>>,
    facts: FunctionFacts,
}

/// `msg.sender` or `_msgSender()`.
fn is_caller(e: &Expr) -> bool {
    match &e.bare().kind {
        ExprKind::Member(of, member) => member == "sender" && of.name() == Some("msg"),
        ExprKind::Call(of, arguments, _) => arguments.is_empty() && of.name() == Some("_msgSender"),
        _ => false,
    }
}

/// Whether a condition depends on who calls: the caller is compared, is a
/// key, or is handed to a function of the contract. An amount that is taken
/// from the caller is no such question.
fn asks_caller(condition: &Expr) -> bool {
    let mut found = false;
    condition.walk(&mut |e| {
        found |= match &e.kind {
            ExprKind::Binary(first, rest) => {
                let compares = rest
                    .iter()
                    .any(|(op, _)| matches!(op.as_str(), "==" | "!="));
                compares && (is_caller(first) || rest.iter().any(|(_, e)| is_caller(e)))
            }
            ExprKind::Index(_, keys) => keys.iter().any(is_caller),
            ExprKind::Call(of, arguments, _) => {
                of.name()
                    .is_some_and(|name| !matches!(name, "require" | "assert"))
                    && arguments.iter().any(is_caller)
            }
            _ => false,
        };
    });
    found
}

/// Whether a name with arguments, which no source declares as a function, is
/// one of a source that is not here: neither a part of the language nor, by the
/// convention for their names, a type, an error or an event.
fn is_function(name: &str, count: usize) -> bool {
    const BUILT_IN: [&str; 21] = [
        "require",
        "assert",
        "revert",
        "keccak256",
        "sha256",
        "sha3",
        "ripemd160",
        "ecrecover",
        "addmod",
        "mulmod",
        "blockhash",
        "blobhash",
        "gasleft",
        "selfdestruct",
        "suicide",
        "type",
        "payable",
        "address",
        "bool",
        "string",
        "byte",
    ];
    let sized = ["uint", "int", "bytes", "ufixed", "fixed"]
        .iter()
        .any(|kind| {
            name.strip_prefix(kind)
                .is_some_and(|size| size.chars().all(|c| c.is_ascii_digit() || c == 'x'))
        });
    let mut letters = name.chars().filter(char::is_ascii_alphabetic);
    // `DOMAIN_SEPARATOR()` is a function too.
    let named = letters.next().is_some_and(|c| c.is_ascii_lowercase())
        || (count == 0 && letters.all(|c| c.is_ascii_uppercase()));
    named && !sized && !BUILT_IN.contains(&name)
}

impl<'a> Walk<'_, 'a, '_> {
    fn declare(&mut self, parameter: &'a Parameter, stands_for: Option<usize>) {
        if let (Some(name), Some(scope)) = (&parameter.name, self.scopes.last_mut()) {
            scope.insert(
                name,
                Local {
                    kind: &parameter.kind,
                    stands_for,
                },
            );
        }
    }

    fn local(&self, name: &str) -> Option<Local<'a>> {
        self.scopes.iter().rev().find_map(|s| s.get(name)).copied()
    }

    /// The state variable that a name stands for.
    fn state(&self, name: &str) -> Option<usize> {
        match self.local(name) {
            Some(local) => local.stands_for,
            None => self.graph.variable(self.owner, name),
        }
    }

    /// The state variable that an expression is a part of.
    fn root(&self, e: &Expr) -> Option<usize> {
        match &e.bare().kind {
            ExprKind::Name(name) => self.state(name),
            ExprKind::Index(of, _) => self.root(of),
            ExprKind::Member(of, name) => match of.name() {
                Some(base) if self.contract(base).is_some() => {
                    let id = self.contract(base);
                    self.graph.variable(id, name)
                }
                _ => self.root(of),
            },
            // `bytes(text)`, and `list.push()` as a place.
            ExprKind::Call(of, arguments, _) => match (&of.kind, arguments.as_slice()) {
                (ExprKind::Name(name), [only]) if name == "bytes" => self.root(only),
                (ExprKind::Member(list, name), []) if name == "push" => self.root(list),
                _ => None,
            },
            _ => None,
        }
    }

    /// A contract, interface or library of the sources with this name, unless
    /// something nearer has it.
    fn contract(&self, name: &str) -> Option<Id> {
        if self.local(name).is_some() || self.graph.variable(self.owner, name).is_some() {
            return None;
        }
        self.graph.sources.find(self.unit, name)
    }

    fn use_variable(&mut self, node: Option<usize>, kind: EdgeKind) {
        if let Some(to) = node {
            self.graph.edge(self.node, to, kind);
        }
    }

    fn scoped(&mut self, statements: &'a [Statement]) {
        self.scopes.push(BTreeMap::new());
        for statement in statements {
            self.statement(statement);
        }
        self.scopes.pop();
    }

    fn condition(&mut self, e: &'a Expr) {
        self.facts.asks_caller |= asks_caller(e);
        self.read(e);
    }

    fn statement(&mut self, statement: &'a Statement) {
        match &statement.kind {
            StatementKind::Block(all) => self.scoped(all),
            StatementKind::If(condition, yes, no) => {
                self.condition(condition);
                self.scoped(std::slice::from_ref(yes));
                if let Some(no) = no {
                    self.scoped(std::slice::from_ref(no));
                }
            }
            StatementKind::For {
                init,
                condition,
                step,
                body,
            } => {
                self.facts.loops = true;
                self.scopes.push(BTreeMap::new());
                if let Some(init) = init {
                    self.statement(init);
                }
                if let Some(condition) = condition {
                    self.condition(condition);
                }
                self.scoped(std::slice::from_ref(body));
                if let Some(step) = step {
                    self.read(step);
                }
                self.scopes.pop();
            }
            StatementKind::While(condition, body) => {
                self.facts.loops = true;
                self.condition(condition);
                self.scoped(std::slice::from_ref(body));
            }
            StatementKind::Declare(names, value) => {
                if let Some(value) = value {
                    self.read(value);
                }
                let place = value.as_ref().and_then(|value| self.root(value));
                for parameter in names.iter().flatten() {
                    let pointer = parameter.location == Some(Location::Storage);
                    self.declare(parameter, place.filter(|_| pointer));
                }
            }
            StatementKind::Expression(e) => self.read(e),
            StatementKind::Return(e) => e.iter().for_each(|e| self.read(e)),
            StatementKind::Emit(e) => {
                if let ExprKind::Call(event, arguments, _) = &e.kind {
                    let name = match &event.kind {
                        ExprKind::Name(name) | ExprKind::Member(_, name) => name.clone(),
                        _ => String::new(),
                    };
                    self.facts.emits.push(name);
                    arguments.iter().for_each(|a| self.read(a));
                }
            }
            StatementKind::Revert(e) => {
                if let ExprKind::Call(_, arguments, _) = &e.kind {
                    arguments.iter().for_each(|a| self.read(a));
                }
            }
            StatementKind::Try {
                call,
                returns,
                body,
                catches,
            } => {
                self.read(call);
                let returned = std::iter::once((returns, body));
                for (names, body) in returned.chain(catches.iter().map(|(n, b)| (n, b))) {
                    self.scopes.push(BTreeMap::new());
                    for name in names {
                        self.declare(name, None);
                    }
                    self.scoped(body);
                    self.scopes.pop();
                }
            }
            StatementKind::Assembly(words) => self.assembly(words),
            StatementKind::Break | StatementKind::Continue | StatementKind::Placeholder => {}
        }
    }

    fn assembly(&mut self, words: &[String]) {
        self.facts.assembly = true;
        let stores = words.iter().any(|w| w == "sstore");
        for word in words {
            let name = word.split('.').next().unwrap_or(word);
            let node = self.state(name);
            self.use_variable(node, EdgeKind::Reads);
            if stores {
                self.use_variable(node, EdgeKind::Writes);
            }
            if matches!(
                word.as_str(),
                "call" | "delegatecall" | "staticcall" | "callcode" | "create" | "create2"
            ) {
                self.graph.external(self.node, format!("assembly.{word}"));
            }
        }
    }

    /// `e` is written to.
    fn write(&mut self, e: &'a Expr) {
        let node = self.root(e);
        self.use_variable(node, EdgeKind::Writes);
        let mut at = e.bare();
        loop {
            match &at.kind {
                ExprKind::Tuple(items) => {
                    items.iter().flatten().for_each(|item| self.write(item));
                    return;
                }
                ExprKind::Index(of, keys) => {
                    keys.iter().for_each(|key| self.read(key));
                    at = of.bare();
                }
                ExprKind::Member(of, _) => at = of.bare(),
                ExprKind::Name(_) => return,
                _ => return self.read(at),
            }
        }
    }

    fn read(&mut self, e: &'a Expr) {
        match &e.kind {
            ExprKind::Name(name) => {
                let node = self.state(name);
                self.use_variable(node, EdgeKind::Reads);
            }
            ExprKind::Member(of, name) => {
                self.facts.uses_origin |= name == "origin" && of.name() == Some("tx");
                match of.name() {
                    Some(base) if self.contract(base).is_some() => {
                        let id = self.contract(base);
                        let node = self.graph.variable(id, name);
                        self.use_variable(node, EdgeKind::Reads);
                    }
                    _ => self.read(of),
                }
            }
            ExprKind::Assign(operator, left, right) => {
                self.read(right);
                self.write(left);
                if operator != "=" {
                    let node = self.root(left);
                    self.use_variable(node, EdgeKind::Reads);
                }
            }
            ExprKind::Prefix(operator, of)
                if matches!(operator.as_str(), "++" | "--" | "delete") =>
            {
                self.write(of);
                if operator != "delete" {
                    let node = self.root(of);
                    self.use_variable(node, EdgeKind::Reads);
                }
            }
            ExprKind::Postfix(_, of) => {
                self.write(of);
                let node = self.root(of);
                self.use_variable(node, EdgeKind::Reads);
            }
            ExprKind::Call(of, arguments, _) => self.call(of, arguments),
            _ => e.children().into_iter().for_each(|child| self.read(child)),
        }
    }

    fn call(&mut self, called: &'a Expr, arguments: &'a [Expr]) {
        for argument in arguments {
            self.read(argument);
        }
        let mut called = called.bare();
        while let ExprKind::Options(of, options) = &called.kind {
            options.iter().for_each(|(_, value)| self.read(value));
            called = of.bare();
        }
        let count = arguments.len();
        match &called.kind {
            ExprKind::Name(name) => {
                if self.local(name).is_some() {
                    return;
                }
                if matches!(name.as_str(), "require" | "assert")
                    && let Some(condition) = arguments.first()
                {
                    self.facts.asks_caller |= asks_caller(condition);
                }
                let found = self.own(name, count, 0, FunctionKind::Function);
                self.graph.calls(self.node, &found);
                if found.is_empty() && self.state(name).is_none() && is_function(name, count) {
                    self.unresolved(name.clone());
                }
            }
            ExprKind::Member(of, name) => self.member_call(of, name, count),
            ExprKind::New(TypeName::User(name)) => {
                self.graph.external(self.node, format!("new {name}"));
            }
            _ => self.read(called),
        }
    }

    fn unresolved(&mut self, name: String) {
        if !self.facts.unresolved.contains(&name) {
            self.facts.unresolved.push(name);
        }
    }

    /// The functions of the contract that a plain name can mean, from the
    /// position `from` of the lineage on.
    fn own(&self, name: &str, count: usize, from: usize, kind: FunctionKind) -> Vec<Place> {
        let graph = &*self.graph;
        let inherited = self.owner.is_some_and(|owner| graph.order.contains(&owner));
        let places = match self.owner {
            Some(_) if inherited => graph.inherited(from, name, count),
            Some(owner) => graph.members_of(owner.unit, Some(owner.index), name, count),
            None => Vec::new(),
        };
        let found = graph.matching(places, self.owner, name, count, kind);
        if found.is_empty() && kind == FunctionKind::Function {
            graph.matching(graph.free(name, count), None, name, count, kind)
        } else {
            found
        }
    }

    fn modifier(&mut self, invocation: &'a Invocation, constructor: bool) {
        let name = &invocation.name;
        let count = invocation.arguments.len();
        let plain = name.rsplit('.').next().unwrap_or(name);
        let found = self.own(plain, count, 0, FunctionKind::Modifier);
        // A constructor names the bases whose constructors it runs.
        let base = self.graph.sources.find(self.unit, name);
        if found.is_empty()
            && constructor
            && let Some(id) = base
        {
            let functions = &self.graph.sources.contract(id).members.functions;
            let found: Vec<Place> = (0..functions.len())
                .map(|number| (id.unit, Some(id.index), number))
                .filter(|p| self.graph.declaration(*p).kind == FunctionKind::Constructor)
                .collect();
            self.graph.calls(self.node, &found);
            return;
        }
        // Another name in a constructor is a base that is not here.
        if !constructor || !found.is_empty() {
            self.facts.modifiers.push(plain.to_string());
        }
        self.graph.calls(self.node, &found);
    }

    fn member_call(&mut self, of: &'a Expr, name: &'a str, count: usize) {
        if self.is_list_method(of, name, count) {
            return self.write(of);
        }
        if let Some(base) = of.name() {
            if base == "super" {
                let at = self
                    .graph
                    .order
                    .iter()
                    .position(|id| Some(*id) == self.owner);
                let from = at.map_or(0, |at| at + 1);
                let found = self.own(name, count, from, FunctionKind::Function);
                // The nearest base; with several, the first in the order.
                self.graph.calls(self.node, &found[..found.len().min(1)]);
                if found.is_empty() {
                    self.graph.external(self.node, format!("super.{name}"));
                    self.unresolved(format!("super.{name}"));
                }
                return;
            }
            if base == "this" {
                let found = self.own(name, count, 0, FunctionKind::Function);
                self.graph.calls(self.node, &found);
                if found.is_empty() {
                    self.graph.external(self.node, format!("this.{name}"));
                }
                return;
            }
            if let Some(id) = self.contract(base) {
                let places = self.graph.members_of(id.unit, Some(id.index), name, count);
                let found =
                    self.graph
                        .matching(places, Some(id), name, count, FunctionKind::Function);
                if found.is_empty() {
                    self.graph.external(self.node, format!("{base}.{name}"));
                }
                self.graph.calls(self.node, &found);
                return;
            }
            let known = self.local(base).is_some() || self.state(base).is_some();
            if !known && LANGUAGE.contains(&base) {
                return;
            }
            if !known {
                // A library, a base or a file that was not supplied, or a
                // type with a value.
                self.graph.external(self.node, format!("{base}.{name}"));
                if !matches!(name, "wrap" | "unwrap") {
                    self.unresolved(format!("{base}.{name}"));
                }
                return;
            }
        }
        self.read(of);
        let kind = self.type_of(of);
        let attached = self.attached(name, count + 1);
        // A function that a contract type has itself comes first.
        let own = kind.as_deref().is_some_and(|kind| {
            self.graph
                .sources
                .find(self.unit, kind)
                .is_some_and(|id| self.graph.names.declares.contains(&(id, name)))
        });
        if !attached.is_empty() && !own {
            self.graph.calls(self.node, &attached);
            return;
        }
        let low = LOW_LEVEL.contains(&name) && kind.as_deref().is_none_or(|k| k == "address");
        let target = if low {
            format!("address.{name}")
        } else {
            format!("{}.{name}", kind.as_deref().unwrap_or("?"))
        };
        self.graph.external(self.node, target);
    }

    /// Whether this is the `push` or `pop` of the language on state, not a
    /// function of a library with the same name.
    fn is_list_method(&self, of: &Expr, name: &str, count: usize) -> bool {
        let list = match self.written_type(of) {
            Some(TypeName::Array(..)) | None => true,
            Some(TypeName::Elementary(name)) => name == "bytes",
            Some(_) => false,
        };
        let plain = matches!((name, count), ("push", 0 | 1) | ("pop", 0));
        list && plain && self.root(of).is_some()
    }

    /// The functions that `using` attaches to a type: found by name, the type
    /// is not compared.
    fn attached(&self, name: &str, count: usize) -> Vec<Place> {
        let graph = &*self.graph;
        let mut places = Vec::new();
        let usings = graph.names.usings.get(&(self.unit, self.owner));
        for written in usings.into_iter().flatten() {
            if let Some(id) = graph.sources.find(self.unit, written) {
                places.extend(graph.members_of(id.unit, Some(id.index), name, count));
            } else if written.rsplit('.').next() == Some(name) {
                places.extend(graph.free(name, count));
            }
        }
        places.sort_unstable();
        places.dedup();
        graph.matching(places, None, name, count, FunctionKind::Function)
    }

    /// The name of the type of an expression, as far as it is plain.
    fn type_of(&self, e: &Expr) -> Option<String> {
        if is_caller(e) {
            return Some("address".to_string());
        }
        match &e.bare().kind {
            ExprKind::Call(of, arguments, _) => match (&of.bare().kind, arguments.len()) {
                (ExprKind::Name(name), 1) if name == "payable" || name == "address" => {
                    Some("address".to_string())
                }
                // `IERC20(token)`: a type, unless a function has the name.
                (ExprKind::Name(name), 1)
                    if self.own(name, 1, 0, FunctionKind::Function).is_empty() =>
                {
                    Some(name.clone())
                }
                _ => None,
            },
            _ => self.written_type(e).and_then(type_label),
        }
    }

    fn written_type(&self, e: &Expr) -> Option<&'a TypeName> {
        match &e.bare().kind {
            ExprKind::Name(name) => match self.local(name) {
                Some(local) => Some(local.kind),
                None => self
                    .graph
                    .variable(self.owner, name)
                    .and_then(|node| self.graph.variable_type(node)),
            },
            ExprKind::Index(of, keys) => {
                let mut kind = self.written_type(of)?;
                for _ in keys {
                    kind = match kind {
                        TypeName::Mapping(_, value, _) => value,
                        TypeName::Array(item, _) => item,
                        _ => return None,
                    };
                }
                Some(kind)
            }
            ExprKind::Member(of, member) => {
                let TypeName::User(name) = self.written_type(of)? else {
                    return None;
                };
                let name = name.rsplit('.').next().unwrap_or(name);
                self.graph
                    .names
                    .structs
                    .get(name)?
                    .members
                    .iter()
                    .find(|(name, _)| name == member)
                    .map(|(_, kind)| kind)
            }
            _ => None,
        }
    }
}

fn type_label(kind: &TypeName) -> Option<String> {
    match kind {
        TypeName::Elementary(name) if name.starts_with("address") => Some("address".to_string()),
        TypeName::Elementary(name) | TypeName::User(name) => Some(name.clone()),
        TypeName::Array(of, _) => type_label(of).map(|of| format!("{of}[]")),
        TypeName::Mapping(..) | TypeName::Function { .. } => None,
    }
}
