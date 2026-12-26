//! What the names in a Solidity source mean.

use super::value::*;
use crate::functions::ChainResult;
use crate::solidity::ast::*;
use crate::solidity::scope::Id;

/// What a called expression with a dot leads to.
pub(super) enum Target<'a> {
    /// A member of an address.
    Address,
    /// Another contract, declared here or not.
    Contract(Option<Id>),
    /// A function of the source; `true` when what is before the dot is its
    /// first argument.
    Function(Id, &'a Function, bool),
    /// A library that is not here.
    Library,
    /// The language, or something that is not known.
    Nothing,
}

impl<'a, 's: 'a> Walk<'a, 's, '_> {
    pub(super) fn step(&mut self) -> ChainResult<()> {
        *self.steps += 1;
        if *self.steps > MAX_STEPS || self.nesting > MAX_NESTING {
            return Err(too_large());
        }
        Ok(())
    }

    pub(super) fn unit(&self) -> usize {
        self.frames
            .last()
            .and_then(|f| f.owner)
            .map_or(0, |id| id.unit)
    }

    pub(super) fn local(&self, name: &str) -> Option<&Local<'a>> {
        let frame = self.frames.last()?;
        frame.locals.iter().rev().find_map(|s| s.get(name))
    }

    pub(super) fn declare(
        &mut self,
        name: Option<&'a str>,
        kind: Option<&'a TypeName>,
        value: Value<'a>,
    ) {
        let scope = self.frames.last_mut().and_then(|f| f.locals.last_mut());
        if let (Some(name), Some(scope)) = (name, scope) {
            scope.insert(name, Local { kind, value });
        }
    }

    pub(super) fn state_variable(&self, name: &str) -> Option<&'a Variable> {
        let find = |id: &Id| {
            let members = &self.sources.contract(*id).members;
            members.variables.iter().find(|v| v.name == name)
        };
        self.order.iter().find_map(find).or_else(|| {
            self.sources.units[self.unit()]
                .tree
                .free
                .variables
                .iter()
                .find(|v| v.name == name)
        })
    }

    /// The function that a plain name means, from a place of the lineage on.
    pub(super) fn function(
        &self,
        name: &str,
        count: usize,
        from: usize,
        kind: FunctionKind,
    ) -> Option<(Option<Id>, &'a Function)> {
        let sources = self.sources;
        let fits = |f: &&Function| f.kind == kind && f.name == name && f.parameters.len() == count;
        let owner = self.frames.last().and_then(|f| f.owner);
        let outside = owner.filter(|id| !self.order.contains(id));
        let of = |id: &Id| {
            let members = &sources.contract(*id).members;
            members
                .functions
                .iter()
                .filter(|f| f.body.is_some())
                .find(fits)
                .map(|f| (Some(*id), f))
        };
        if let Some(id) = outside {
            // The code of a library.
            if let Some(found) = of(&id) {
                return Some(found);
            }
        } else if let Some(found) = self.order.iter().skip(from).find_map(of) {
            return Some(found);
        }
        let mut units = sources.units.iter();
        units.find_map(|u| u.tree.free.functions.iter().find(fits).map(|f| (None, f)))
    }

    pub(super) fn kind_of(&self, e: &Expr) -> Option<&'a TypeName> {
        match &e.bare().kind {
            ExprKind::Name(name) => match self.local(name) {
                Some(local) => local.kind,
                None => self.state_variable(name).map(|v| &v.kind),
            },
            ExprKind::Index(of, keys) => {
                let mut kind = self.kind_of(of)?;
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
                let TypeName::User(name) = self.kind_of(of)? else {
                    return None;
                };
                let name = name.rsplit('.').next().unwrap_or(name);
                self.members()
                    .flat_map(|m| &m.structs)
                    .find(|s| s.name == name)?
                    .members
                    .iter()
                    .find(|(name, _)| name == member)
                    .map(|(_, kind)| kind)
            }
            _ => None,
        }
    }

    pub(super) fn members(&self) -> impl Iterator<Item = &'a Members> + use<'a> {
        let sources = self.sources;
        sources.units.iter().flat_map(|u| {
            let contracts = u.tree.contracts.iter().map(|c| &c.members);
            contracts.chain([&u.tree.free])
        })
    }

    /// Whether a name of a type is one of data, not of a contract.
    pub(super) fn is_data(&self, name: &str) -> bool {
        let name = name.rsplit('.').next().unwrap_or(name);
        self.members().any(|m| {
            m.structs.iter().any(|s| s.name == name)
                || m.enums.iter().any(|e| e.name == name)
                || m.value_types.iter().any(|(n, _)| n == name)
        })
    }

    pub(super) fn in_contract(&self, id: Id, name: &str, count: usize) -> Option<&'a Function> {
        let sources = self.sources;
        let functions = &sources.contract(id).members.functions;
        functions
            .iter()
            .find(|f| f.name == name && f.parameters.len() == count)
    }

    /// A function that `using` attaches, found by its name.
    pub(super) fn attached(&self, name: &str, count: usize) -> Option<(Id, &'a Function)> {
        let sources = self.sources;
        let unit = &sources.units[self.unit()].tree;
        let own = self.order.iter().map(|id| &sources.contract(*id).members);
        own.chain([&unit.free])
            .flat_map(|m| &m.usings)
            .flat_map(|u| &u.names)
            .filter_map(|library| sources.find(self.unit(), library))
            .find_map(|id| {
                let found = self.in_contract(id, name, count + 1)?;
                found.body.is_some().then_some((id, found))
            })
    }

    pub(super) fn target(&self, of: &'a Expr, name: &str, count: usize) -> Target<'a> {
        if let Some(base) = of.name()
            && self.local(base).is_none()
            && self.state_variable(base).is_none()
        {
            match base {
                "super" => {
                    let owner = self.frames.last().and_then(|f| f.owner);
                    let at = self.order.iter().position(|id| Some(*id) == owner);
                    let from = at.map_or(0, |at| at + 1);
                    return match self.function(name, count, from, FunctionKind::Function) {
                        Some((Some(id), f)) => Target::Function(id, f, false),
                        _ => Target::Library,
                    };
                }
                "this" => {
                    return match self.function(name, count, 0, FunctionKind::Function) {
                        Some((Some(id), f)) => Target::Function(id, f, false),
                        _ => Target::Library,
                    };
                }
                "abi" | "block" | "msg" | "tx" | "type" | "string" | "bytes"
                    if base != "msg" || name == "sender" =>
                {
                    return Target::Nothing;
                }
                _ => {}
            }
            if let Some(id) = self.sources.find(self.unit(), base) {
                return match self.in_contract(id, name, count) {
                    Some(f) if f.body.is_some() => Target::Function(id, f, false),
                    _ => Target::Library,
                };
            }
            if base.starts_with(|c: char| c.is_ascii_uppercase()) {
                return Target::Library;
            }
            return Target::Contract(None);
        }
        let kind = self.kind_of(of);
        let cast = match &of.bare().kind {
            ExprKind::Call(called, arguments, _) if arguments.len() == 1 => called
                .name()
                .filter(|n| n.starts_with(|c: char| c.is_ascii_uppercase())),
            _ => None,
        };
        let written = match kind {
            Some(TypeName::User(name)) => Some(name.as_str()),
            _ => cast,
        };
        if let Some(written) = written
            && !self.is_data(written)
        {
            let id = self.sources.find(self.unit(), written);
            let own = id.is_some_and(|id| {
                let members = &self.sources.contract(id).members;
                members.functions.iter().any(|f| f.name == name)
            });
            if !own && let Some((id, f)) = self.attached(name, count) {
                return Target::Function(id, f, true);
            }
            return Target::Contract(id);
        }
        if let Some((id, f)) = self.attached(name, count) {
            return Target::Function(id, f, true);
        }
        let low = [
            "call",
            "delegatecall",
            "staticcall",
            "send",
            "sendValue",
            "functionCall",
            "functionCallWithValue",
            "functionDelegateCall",
        ];
        let address = kind.is_none() || is_elementary(kind, "address");
        if address && (low.contains(&name) || (name == "transfer" && count == 1)) {
            Target::Address
        } else {
            Target::Nothing
        }
    }
}
