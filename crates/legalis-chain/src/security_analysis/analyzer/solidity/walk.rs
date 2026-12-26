//! The run of a function, in the order in which it happens.

use std::collections::BTreeMap;

use super::names::Target;
use super::value::*;
use crate::functions::ChainResult;
use crate::solidity::ast::*;
use crate::solidity::scope::Id;
use crate::types::{Severity, VulnerabilityType as Kind};

impl<'a, 's: 'a> Walk<'a, 's, '_> {
    fn establish(&mut self, authority: bool) {
        for done in &mut self.run.acts[self.scope..] {
            if authority {
                done.authority = true;
            } else {
                done.once = true;
            }
        }
        if authority {
            self.state.authority = true;
        } else {
            self.state.once = true;
        }
    }

    /// The run goes on only if `value`, a condition, is `holds`.
    fn demand(&mut self, value: &Value<'a>, holds: bool) {
        for atom in &value.atoms {
            if atom.holds != holds {
                if let AtomKind::Unset(variable) = atom.kind
                    && value.kept != 0
                {
                    self.run.approved.push((variable, value.kept));
                }
                continue;
            }
            match atom.kind {
                AtomKind::Caller(variable) | AtomKind::Marked(variable) => {
                    self.roles.extend(variable);
                    self.establish(true);
                }
                AtomKind::Unset(variable) => {
                    self.unset.insert(variable);
                }
            }
        }
        if value.owned {
            self.establish(true);
        }
    }

    fn condition(&mut self, e: &'a Expr) -> ChainResult<Value<'a>> {
        let value = self.value(e)?;
        self.run.price_checked |= value.price.is_some();
        self.run.conditioned |= value.stored || value.kept != 0;
        self.run.age_checked |= value.updated;
        self.run.own |= value.paid;
        self.run.loan = self.run.loan.or(value.loan);
        let mut names = Vec::new();
        e.walk(&mut |e| names.extend(e.name()));
        for name in names {
            if let Some(variable) = self.state_variable(name)
                && matches!(variable.kind, TypeName::Elementary(_))
                && self.state.called.is_none()
            {
                self.checked.insert(&variable.name);
            }
        }
        Ok(value)
    }

    fn act(&mut self, act: Act<'a>, line: usize) {
        if let Act::Send { target, what, .. } = &act
            && self.growing_loops > 0
            && !target.caller
            // The result of these says whether they failed.
            && !matches!(*what, "call" | "send")
        {
            self.run.stuck.push((line, what));
        }
        if let Act::Send { target, amount, .. } = &act {
            // Somebody gets what the state has for it.
            self.run.conditioned |= target.from & amount.kept != 0;
            self.run.loan = self.run.loan.or(amount.loan);
        }
        self.run.acts.push(Done {
            act,
            line,
            authority: self.state.authority,
            once: self.state.once,
        });
    }

    fn write(&mut self, e: &'a Expr, value: Value<'a>) -> ChainResult<()> {
        self.step()?;
        let line = e.span.line;
        let mut keys = Vec::new();
        let mut at = e.bare();
        let variable = loop {
            match &at.kind {
                ExprKind::Tuple(items) => {
                    for item in items.iter().flatten() {
                        self.write(item, value.clone())?;
                    }
                    return Ok(());
                }
                ExprKind::Index(of, more) => {
                    for key in more {
                        let key = self.value(key)?;
                        keys.push(key);
                    }
                    at = of.bare();
                }
                ExprKind::Member(of, _) => at = of.bare(),
                ExprKind::Name(name) => {
                    if let Some(local) = self.local(name) {
                        // A storage pointer stands for a variable.
                        let pointer = local.value.variable;
                        let plain = keys.is_empty() && at.span == e.bare().span;
                        match pointer {
                            Some(variable) if !plain => {
                                keys.push(Value {
                                    owned: local.value.owned,
                                    caller: local.value.owned,
                                    ..Value::of(Origin::State)
                                });
                                break variable;
                            }
                            _ => {
                                let frame = self.frames.last_mut();
                                let found = frame.and_then(|f| {
                                    f.locals
                                        .iter_mut()
                                        .rev()
                                        .find_map(|s| s.get_mut(name.as_str()))
                                });
                                if let Some(local) = found {
                                    local.value = if plain {
                                        value
                                    } else {
                                        local.value.clone().with(value)
                                    };
                                }
                                return Ok(());
                            }
                        }
                    }
                    match self.state_variable(name) {
                        Some(variable) => break variable.name.as_str(),
                        None => return Ok(()),
                    }
                }
                ExprKind::Call(of, arguments, _) => match (&of.kind, arguments.as_slice()) {
                    (ExprKind::Member(list, name), []) if name == "push" => at = list.bare(),
                    (ExprKind::Name(name), [only]) if name == "bytes" => at = only.bare(),
                    _ => return Ok(()),
                },
                _ => return Ok(()),
            }
        };
        self.written(variable, keys, value, line);
        Ok(())
    }

    fn written(&mut self, variable: &'a str, keys: Vec<Value<'a>>, value: Value<'a>, line: usize) {
        self.run.own |= keys.iter().any(|k| k.caller);
        self.run.loan = self.run.loan.or(value.loan);
        let fixed = value.origin == Origin::Fixed && keys.is_empty();
        match self.state.called {
            None => {
                if fixed && self.checked.contains(variable) {
                    self.latched.insert(variable);
                }
            }
            // The release of a lock.
            Some(_) if fixed && self.latched.contains(variable) => self.run.locked = true,
            Some(called) => self.run.late.push((variable, line, called)),
        }
        if self.unset.contains(variable) && !value.zero {
            self.establish(false);
        }
        self.act(
            Act::Write {
                variable,
                keys,
                value,
            },
            line,
        );
    }

    fn values(&mut self, all: &'a [Expr]) -> ChainResult<Vec<Value<'a>>> {
        all.iter().map(|e| self.value(e)).collect()
    }

    /// Follows an expression and says what is known of its value.
    fn value(&mut self, e: &'a Expr) -> ChainResult<Value<'a>> {
        self.nesting += 1;
        self.step()?;
        let out = self.expression(e);
        self.nesting -= 1;
        out
    }

    fn expression(&mut self, e: &'a Expr) -> ChainResult<Value<'a>> {
        let line = e.span.line;
        Ok(match &e.kind {
            ExprKind::Name(name) => {
                if let Some(local) = self.local(name) {
                    return Ok(local.value.clone());
                }
                match self.state_variable(name) {
                    Some(variable) => {
                        let mut out = Value::of(match variable.storage {
                            Storage::Constant => Origin::Fixed,
                            _ => Origin::State,
                        });
                        out.variable = Some(&variable.name);
                        out.fixed =
                            matches!(variable.storage, Storage::Constant | Storage::Immutable);
                        out.stored = !out.fixed;
                        if is_elementary(Some(&variable.kind), "bool") {
                            out.atoms.push(Atom {
                                kind: AtomKind::Unset(&variable.name),
                                holds: false,
                            });
                        }
                        out
                    }
                    None => Value {
                        zero: name == "false",
                        ..Value::default()
                    },
                }
            }
            ExprKind::Number(digits, _) => Value {
                zero: digits
                    .trim_start_matches("0x")
                    .chars()
                    .all(|c| matches!(c, '0' | '_')),
                ..Value::default()
            },
            ExprKind::Text(_) | ExprKind::New(_) => Value::default(),
            ExprKind::Member(of, name) => self.member(of, name)?,
            ExprKind::Index(of, keys) => {
                let base = self.value(of)?;
                let keys = self.values(keys)?;
                let caller = keys.iter().any(|k| k.caller);
                let flag = is_elementary(self.kind_of(e), "bool");
                let mut out = Value {
                    origin: base.origin,
                    variable: base.variable,
                    owned: (caller && !flag) || base.owned,
                    stored: base.stored,
                    kept: keys.iter().fold(base.kept, |all, k| all | k.from),
                    ..Value::default()
                };
                if (caller || base.owned) && flag {
                    out.owned = false;
                    out.atoms.push(Atom {
                        kind: AtomKind::Marked(base.variable),
                        holds: true,
                    });
                }
                out
            }
            ExprKind::Call(of, arguments, names) => {
                self.call(e, of, arguments, names.as_deref())?
            }
            ExprKind::Options(of, options) => {
                for (_, value) in options {
                    self.value(value)?;
                }
                self.value(of)?
            }
            ExprKind::Prefix(operator, of) => match operator.as_str() {
                "++" | "--" | "delete" => {
                    let old = self.value(of)?;
                    let mut new = old.clone();
                    new.zero = operator == "delete";
                    if new.zero {
                        new.origin = Origin::Fixed;
                    } else {
                        new.origin = new.origin.max(Origin::State);
                    }
                    self.write(of, new)?;
                    old
                }
                "!" => {
                    let mut out = self.value(of)?;
                    for atom in &mut out.atoms {
                        atom.holds = !atom.holds;
                    }
                    out.variable = None;
                    out
                }
                _ => self.value(of)?,
            },
            ExprKind::Postfix(_, of) => {
                let old = self.value(of)?;
                let mut new = old.clone();
                new.origin = new.origin.max(Origin::State);
                self.write(of, new)?;
                old
            }
            ExprKind::Binary(first, rest) => {
                let mut left = self.value(first)?;
                for (operator, right) in rest {
                    let right = self.value(right)?;
                    // What arrived in between is no holding of the moment.
                    let both = left.loan.is_some() && right.loan.is_some();
                    let compares = !matches!(operator.as_str(), "&&" | "||");
                    left = match operator.as_str() {
                        "==" | "!=" => self.comparison(left, right, operator == "==", line),
                        "<" | ">" | "<=" | ">=" => {
                            // The caller is asked for something of its own.
                            let mut out = left.with(right);
                            out.atoms.clear();
                            out
                        }
                        _ => left.with(right),
                    };
                    if both && compares {
                        left.loan = None;
                    }
                }
                left
            }
            ExprKind::Assign(operator, left, right) => {
                let mut value = self.value(right)?;
                if operator != "=" {
                    let old = self.value(left)?;
                    let own = old.owned;
                    value = value.with(old);
                    value.origin = value.origin.max(Origin::State);
                    value.owned |= own;
                }
                self.write(left, value.clone())?;
                value
            }
            ExprKind::Conditional(condition, yes, no) => {
                let asked = self.condition(condition)?;
                let before = self.state;
                self.demand(&asked, true);
                let yes = self.value(yes)?;
                let after = std::mem::replace(&mut self.state, before);
                let no = self.value(no)?;
                self.state = self.state.merge(after);
                yes.with(no)
            }
            ExprKind::Tuple(items) => match items.as_slice() {
                [Some(only)] => self.value(only)?,
                items => {
                    let mut out = Value::default();
                    for item in items.iter().flatten() {
                        out = out.with(self.value(item)?);
                    }
                    out
                }
            },
            ExprKind::Array(items) => {
                let mut out = Value::default();
                for item in items {
                    out = out.with(self.value(item)?);
                }
                out
            }
        })
    }

    fn comparison(
        &mut self,
        left: Value<'a>,
        right: Value<'a>,
        equal: bool,
        line: usize,
    ) -> Value<'a> {
        let mut atoms = Vec::new();
        let mut set = false;
        for (a, b) in [(&left, &right), (&right, &left)] {
            if a.tx_origin && !b.caller && !b.zero {
                self.out.add(
                    Kind::PrivilegeEscalation,
                    Severity::High,
                    line,
                    "A decision by tx.origin: a contract that the right account calls can act in its name",
                    "Compare msg.sender",
                );
            }
            if a.caller && !b.zero && !b.tx_origin && !b.caller {
                atoms.push(Atom {
                    kind: AtomKind::Caller(b.variable),
                    holds: equal,
                });
            }
            if b.zero {
                // Whether an address has been set is no term of the contract.
                set |= a.variable.is_some_and(|name| {
                    self.state_variable(name)
                        .is_some_and(|v| is_elementary(Some(&v.kind), "address"))
                });
                atoms.extend(a.variable.map(|variable| Atom {
                    kind: AtomKind::Unset(variable),
                    holds: equal,
                }));
                // `marked[caller] == false`.
                atoms.extend(
                    a.atoms
                        .iter()
                        .filter(|x| !matches!(x.kind, AtomKind::Unset(_)))
                        .map(|atom| Atom {
                            kind: atom.kind.clone(),
                            holds: atom.holds != equal,
                        }),
                );
            }
            if a.secret && b.origin == Origin::State && self.run.secret.is_none() {
                self.run.secret = Some((line, a.from));
            }
        }
        let mut out = left.with(right);
        out.atoms = atoms;
        out.stored &= !set;
        out
    }

    fn member(&mut self, of: &'a Expr, name: &'a str) -> ChainResult<Value<'a>> {
        if let Some(base) = of.name()
            && self.local(base).is_none()
            && self.state_variable(base).is_none()
        {
            let mut out = Value::default();
            match (base, name) {
                ("msg", "sender") => {
                    out.origin = Origin::Caller;
                    out.caller = true;
                }
                ("msg", "value") => {
                    out.origin = Origin::Caller;
                    out.paid = true;
                }
                ("msg", "data") => out.origin = Origin::Given,
                ("tx", "origin") => {
                    out.origin = Origin::Caller;
                    out.tx_origin = true;
                }
                ("block", "timestamp" | "number") => out.now = true,
                _ => {
                    if self.sources.find(self.unit(), base).is_some()
                        && let Some(variable) = self.state_variable(name)
                    {
                        out.origin = Origin::State;
                        out.variable = Some(&variable.name);
                    }
                }
            }
            return Ok(out);
        }
        let growing = name == "length"
            && matches!(self.kind_of(of), Some(TypeName::Array(_, None)))
            && self.root(of);
        let this = |e: &Expr| match &e.bare().kind {
            ExprKind::Call(called, arguments, _) => {
                called.name() == Some("address")
                    && arguments.first().and_then(|a| a.name()) == Some("this")
            }
            _ => false,
        };
        let whole = name == "balance" && this(of);
        let base = self.value(of)?;
        Ok(Value {
            origin: base.origin,
            owned: base.owned,
            kept: base.kept,
            stored: base.stored,
            whole,
            growing,
            // A part of a variable is still that variable for a pointer, but
            // no role.
            variable: None,
            argument: None,
            loan: base.loan,
            price: base.price,
            updated: base.updated || text_has(name, &["updatedat", "publishtime"]),
            ..Value::default()
        })
    }

    /// Whether an expression is a part of the state.
    fn root(&self, e: &Expr) -> bool {
        match &e.bare().kind {
            ExprKind::Name(name) => match self.local(name) {
                Some(local) => local.value.variable.is_some(),
                None => self.state_variable(name).is_some(),
            },
            ExprKind::Index(of, _) | ExprKind::Member(of, _) => self.root(of),
            _ => false,
        }
    }

    fn call(
        &mut self,
        whole: &'a Expr,
        called: &'a Expr,
        arguments: &'a [Expr],
        names: Option<&[String]>,
    ) -> ChainResult<Value<'a>> {
        let line = whole.span.line;
        let mut called = called.bare();
        let mut sent = None;
        while let ExprKind::Options(of, options) = &called.kind {
            for (name, value) in options {
                let value = self.value(value)?;
                if name == "value" {
                    sent = Some(value);
                }
            }
            called = of.bare();
        }
        match &called.kind {
            ExprKind::Name(name) => self.plain_call(name, arguments, names, line),
            ExprKind::Member(of, name) => self.member_call(of, name, arguments, names, sent, line),
            ExprKind::New(_) => {
                self.values(arguments)?;
                Ok(Value::default())
            }
            _ => {
                self.value(called)?;
                let mut out = Value::default();
                for value in self.values(arguments)? {
                    out = out.with(value);
                }
                Ok(out)
            }
        }
    }

    fn plain_call(
        &mut self,
        name: &'a str,
        arguments: &'a [Expr],
        names: Option<&[String]>,
        line: usize,
    ) -> ChainResult<Value<'a>> {
        match name {
            "require" | "assert" => {
                let Some((condition, rest)) = arguments.split_first() else {
                    return Ok(Value::default());
                };
                let value = self.condition(condition)?;
                self.values(rest)?;
                self.demand(&value, true);
                return Ok(Value::default());
            }
            "revert" => {
                self.values(arguments)?;
                self.state.dead = true;
                return Ok(Value::default());
            }
            "_msgSender" if arguments.is_empty() => {
                return Ok(Value {
                    caller: true,
                    ..Value::of(Origin::Caller)
                });
            }
            "selfdestruct" | "suicide" => {
                self.values(arguments)?;
                self.act(Act::Destroy, line);
                return Ok(Value::default());
            }
            _ => {}
        }
        // Named arguments stand in any order; types are written with them too.
        let values = self.values(arguments)?;
        if self.local(name).is_none()
            && let Some((owner, function)) =
                self.function(name, arguments.len(), 0, FunctionKind::Function)
        {
            let values = in_order(function, values, names);
            return self.enter(owner, function, values);
        }
        // The type of an argument that is only converted stays known.
        let cast = matches!(name, "payable" | "address")
            || ["uint", "int", "bytes"].iter().any(|t| name.starts_with(t))
            || name.starts_with(|c: char| c.is_ascii_uppercase());
        if cast && arguments.len() == 1 {
            return Ok(values.into_iter().next().unwrap_or_default());
        }
        let mut out = Value::default();
        let caller = values.iter().any(|v| v.caller || v.owned);
        let first = values.first().is_some_and(|v| v.caller);
        let last = values.get(1).cloned().unwrap_or_default();
        for value in values {
            out = out.with(value);
        }
        match name {
            "keccak256" | "sha256" | "ripemd160" => {
                out.secret = out.origin == Origin::Given && !caller;
            }
            "ecrecover" => out.owned = true,
            _ if name.starts_with(|c: char| c.is_ascii_uppercase()) => {}
            _ if self.is_built_in(name) => {}
            _ => {
                // A function of a base that is not here.
                if text_has(name, &["_check", "_only", "_auth", "_enforce"])
                    && !checks_a_proof(name)
                {
                    self.establish(true);
                } else if checks_a_proof(name) {
                    out.owned = true;
                    self.establish(true);
                } else if matches!(name, "_mint" | "_safeMint") {
                    self.act(
                        Act::Mint {
                            amount: last.clone(),
                        },
                        line,
                    );
                    self.late_base(line);
                } else if matches!(name, "_burn" | "_transfer" | "_update" | "_approve") {
                    self.run.own |= first;
                    self.late_base(line);
                } else {
                    self.run.unknown = true;
                }
                if matches!(name, "_safeMint" | "_safeTransfer") {
                    self.leave(name, line, false, &Value::of(Origin::Caller));
                }
                if caller {
                    out.atoms = vec![Atom {
                        kind: AtomKind::Marked(None),
                        holds: true,
                    }];
                }
            }
        }
        Ok(out)
    }

    fn is_built_in(&self, name: &str) -> bool {
        matches!(
            name,
            "gasleft" | "addmod" | "mulmod" | "blockhash" | "blobhash" | "type" | "string" | "bool"
        ) || self.local(name).is_some()
    }

    fn late_base(&mut self, line: usize) {
        if let Some(called) = self.state.called {
            self.run
                .late
                .push(("the balances of its base", line, called));
        }
    }

    /// Another contract gets control.
    fn leave(&mut self, what: &'a str, line: usize, weak: bool, to: &Value<'a>) {
        let foreign = to.origin >= Origin::Caller;
        let new = Called {
            line,
            what,
            weak,
            foreign,
            fixed: to.fixed,
        };
        let stronger = self.state.called.is_none_or(|old| {
            !weak && (old.weak || (foreign && !old.foreign) || (old.fixed && !to.fixed))
        });
        if stronger {
            self.state.called = Some(new);
        }
    }

    fn member_call(
        &mut self,
        of: &'a Expr,
        name: &'a str,
        arguments: &'a [Expr],
        names: Option<&[String]>,
        sent: Option<Value<'a>>,
        line: usize,
    ) -> ChainResult<Value<'a>> {
        // `push` and `pop` of a list of the state.
        if matches!((name, arguments.len()), ("push", 0 | 1) | ("pop", 0))
            && !matches!(self.kind_of(of), Some(TypeName::User(_)))
        {
            let mut value = Value::of(Origin::State);
            for argument in arguments {
                value = self.value(argument)?;
            }
            if self.root(of) {
                self.write(of, value)?;
            }
            return Ok(Value::default());
        }
        let target = self.target(of, name, arguments.len());
        let receiver = match target {
            Target::Library | Target::Function(_, _, false) => Value::default(),
            _ => self.value(of)?,
        };
        if of.name() == Some("abi")
            && let Some((name, list)) = encoded(name, arguments)
        {
            let values: Vec<Value<'a>> = list
                .into_iter()
                .map(|e| self.value(e))
                .collect::<ChainResult<_>>()?;
            let mut out = Value::default();
            for value in &values {
                out = out.with(value.clone());
            }
            out.message = Some((name, values));
            return Ok(out);
        }
        let values = self.values(arguments)?;
        match target {
            Target::Function(id, function, attached) => {
                let mut all = Vec::new();
                if attached {
                    all.push(receiver);
                }
                all.extend(in_order(function, values, names));
                return self.enter(Some(id), function, all);
            }
            Target::Nothing => {
                let mut out = receiver;
                let caller = values.iter().any(|v| v.caller || v.owned);
                for value in values {
                    out = out.with(value);
                }
                // `abi.encode(msg.sender, x)` belongs to the caller.
                out.owned |= caller && of.name() == Some("abi");
                return Ok(out);
            }
            _ => {}
        }
        if let Target::Address = target {
            return Ok(self.low_level(name, receiver, values, arguments, sent, line));
        }
        let library = matches!(target, Target::Library);
        // `SafeERC20.safeTransfer(token, to, amount)` and the like name the
        // receiver first.
        let (receiver, values) = if library && !values.is_empty() {
            let mut values = values.into_iter();
            (values.next().unwrap_or_default(), values.collect())
        } else {
            (receiver, values)
        };
        if library && matches!(name, "sendValue" | "functionCall" | "functionCallWithValue") {
            return Ok(self.low_level(name, receiver, values, &[], sent, line));
        }
        self.swap(name, arguments, names, line);
        let get = |at: usize| values.get(at).cloned().unwrap_or_default();
        let mut out = Value::of(Origin::State);
        out.owned = false;
        if self.token_moves(name, &values, line) {
            self.leave(name, line, false, &receiver);
            return Ok(out);
        }
        if matches!(name, "mint" | "safeMint" | "mintTo") && !values.is_empty() {
            let amount = get(1);
            self.act(Act::Mint { amount }, line);
        }
        let caller = receiver.caller || values.iter().any(|v| v.caller || v.owned);
        if checks_a_proof(name) {
            // It says whether a proof holds, or reverts.
            out.owned = true;
            if !library {
                self.establish(true);
            }
        } else if matches!(name, "balanceOf" | "getVotes" | "getCurrentVotes") {
            let first = values.first();
            if first.is_some_and(|v| v.caller) {
                out.loan = Some(line);
            }
            let this = arguments.last().is_some_and(|a| match &a.bare().kind {
                ExprKind::Call(_, inner, _) => inner.first().and_then(|e| e.name()) == Some("this"),
                _ => false,
            });
            out.whole = this;
        } else if name == "latestRoundData" {
            self.run.rounds.push(line);
        } else if matches!(name, "getReserves" | "slot0") {
            self.out.add(
                Kind::OracleManipulation,
                Severity::High,
                line,
                format!("{name} gives the price of this moment, which one trade can move"),
                "Use an average over time or a price feed",
            );
        } else if name == "latestAnswer" || (text_has(name, &["price"]) && !name.starts_with("set"))
        {
            out.price = Some(line);
            self.run.prices.push(line);
        } else if caller {
            out.atoms.push(Atom {
                kind: AtomKind::Marked(None),
                holds: true,
            });
        }
        let known = match target {
            Target::Contract(Some(id)) => self.in_contract(id, name, arguments.len()),
            _ => None,
        };
        let reads = match known {
            Some(f) => matches!(f.mutability, Mutability::View | Mutability::Pure),
            None => reads_only(name) || library,
        };
        if !reads {
            if let Some(amount) = sent {
                self.act(
                    Act::Send {
                        target: receiver.clone(),
                        amount,
                        what: name,
                    },
                    line,
                );
            }
            self.leave(name, line, false, &receiver);
        }
        Ok(out)
    }

    /// The transfer of a token: from the contract, or from who allowed it.
    fn token_moves(&mut self, name: &'a str, values: &[Value<'a>], line: usize) -> bool {
        let (from, to, amount) = match (name, values) {
            ("transfer" | "safeTransfer", [to, amount]) => (None, to, amount),
            ("transferFrom" | "safeTransferFrom", [from, to, amount, ..]) => {
                (Some(from), to, amount)
            }
            _ => return false,
        };
        match from {
            Some(from) if from.caller => self.run.own = true,
            Some(from) if from.origin == Origin::Given => self.act(Act::Take, line),
            _ => self.act(
                Act::Send {
                    target: to.clone(),
                    amount: amount.clone(),
                    what: name,
                },
                line,
            ),
        }
        true
    }

    fn low_level(
        &mut self,
        name: &'a str,
        target: Value<'a>,
        values: Vec<Value<'a>>,
        arguments: &[Expr],
        sent: Option<Value<'a>>,
        line: usize,
    ) -> Value<'a> {
        let mut out = Value::of(Origin::State);
        let to = target.clone();
        match name {
            "staticcall" => return out,
            "delegatecall" | "functionDelegateCall" => {
                if target.origin == Origin::Given {
                    self.act(Act::Delegate, line);
                }
                self.leave(name, line, false, &to);
                return out;
            }
            "transfer" | "send" => {
                let amount = values.into_iter().next().unwrap_or_default();
                self.act(
                    Act::Send {
                        target,
                        amount,
                        what: name,
                    },
                    line,
                );
                self.leave(name, line, true, &to);
                return out;
            }
            _ => {}
        }
        // `token.call(abi.encodeWithSelector(IERC20.transfer.selector, ...))`.
        if let Some((what, inner)) = values.first().and_then(|v| v.message.clone())
            && target.origin != Origin::Given
            && self.token_moves(what, &inner, line)
        {
            self.leave(what, line, false, &to);
            return out;
        }
        let empty = matches!(
            arguments.first().map(|a| &a.bare().kind),
            Some(ExprKind::Text(parts)) if parts.iter().all(|p| p.len() <= 2)
        );
        let amount = match name {
            "sendValue" => values.into_iter().next(),
            "functionCallWithValue" => values.into_iter().nth(1),
            _ => sent,
        };
        if amount.is_some() || !empty {
            self.act(
                Act::Send {
                    target,
                    amount: amount.unwrap_or(Value::of(Origin::Given)),
                    what: name,
                },
                line,
            );
        }
        self.leave(name, line, false, &to);
        out.price = None;
        out
    }

    /// A swap in another contract: whether it has a lower limit and an end.
    fn swap(&mut self, name: &str, arguments: &'a [Expr], names: Option<&[String]>, line: usize) {
        let swaps = ["swap", "exactInput", "addLiquidity", "removeLiquidity"];
        if name == "swap" || !swaps.iter().any(|s| name.starts_with(s)) {
            return;
        }
        let is_zero = |e: &Expr| matches!(&e.bare().kind, ExprKind::Number(n, _) if n.chars().all(|c| c == '0'));
        let is_now = |e: &Expr| matches!(&e.bare().kind, ExprKind::Member(of, m) if m == "timestamp" && of.name() == Some("block"));
        let mut zero = false;
        let mut now = false;
        let mut look = |e: &'a Expr, name: Option<&String>| {
            zero |= is_zero(e) && name.is_none_or(|n| text_has(n, &["min"]));
            now |= is_now(e);
        };
        for (at, argument) in arguments.iter().enumerate() {
            look(argument, names.and_then(|n| n.get(at)));
            // The parameters as one struct.
            if let ExprKind::Call(_, inner, names) = &argument.bare().kind {
                for (at, e) in inner.iter().enumerate() {
                    look(e, names.as_ref().and_then(|n| n.get(at)));
                }
            }
        }
        if zero {
            self.out.add(
                Kind::Mev,
                Severity::High,
                line,
                format!("{name} accepts any amount in return, so others can trade around it"),
                "Pass the smallest amount that the caller accepts",
            );
        } else if now {
            self.out.add(
                Kind::Mev,
                Severity::Low,
                line,
                format!("The deadline of {name} is the time of its block, so it never expires"),
                "Let the caller pass the deadline",
            );
        }
    }

    /// Runs a function of the source with the values of its arguments.
    pub(super) fn enter(
        &mut self,
        owner: Option<Id>,
        function: &'a Function,
        values: Vec<Value<'a>>,
    ) -> ChainResult<Value<'a>> {
        self.step()?;
        let active = |f: &Frame<'a>| {
            f.inner
                .is_some_and(|(inner, _)| std::ptr::eq(inner, function))
        };
        if self.frames.iter().any(active) {
            return Ok(Value::of(Origin::State));
        }
        if self.frames.len() > MAX_CALLS {
            return Err(too_large());
        }
        let mut scope = BTreeMap::new();
        for (parameter, value) in function.parameters.iter().zip(values) {
            if let Some(name) = &parameter.name {
                let kind = Some(&parameter.kind);
                scope.insert(name.as_str(), Local { kind, value });
            }
        }
        self.frames.push(Frame {
            owner,
            locals: vec![scope],
            exits: None,
            returns: None,
            inner: Some((function, 0)),
        });
        let done = self.around(function, 0);
        let frame = self.frames.pop();
        done?;
        let Some(frame) = frame else {
            return Ok(Value::default());
        };
        if let Some(exits) = frame.exits {
            self.state = self.state.merge(exits);
        }
        let named = function.returns.iter().filter_map(|r| {
            let name = r.name.as_deref()?;
            Some(frame.locals.first()?.get(name)?.value.clone())
        });
        Ok(frame
            .returns
            .into_iter()
            .chain(named)
            .reduce(Value::with_result)
            .unwrap_or_default())
    }

    /// The body of a function within its modifiers from `from` on.
    fn around(&mut self, function: &'a Function, from: usize) -> ChainResult<()> {
        self.nesting += 1;
        self.step()?;
        let done = self.wrapped(function, from);
        self.nesting -= 1;
        done
    }

    fn wrapped(&mut self, function: &'a Function, from: usize) -> ChainResult<()> {
        let Some(invocation) = function.modifiers.get(from) else {
            if from == function.modifiers.len() {
                for result in &function.returns {
                    self.declare(result.name.as_deref(), Some(&result.kind), Value::default());
                }
            }
            return self.block(function.body.as_deref().unwrap_or_default());
        };
        let name = invocation.name.rsplit('.').next().unwrap_or_default();
        let values = self.values(&invocation.arguments)?;
        let found = self.function(name, values.len(), 0, FunctionKind::Modifier);
        let Some((owner, modifier)) = found else {
            if name.starts_with("nonReentrant") {
                self.run.locked = true;
            } else if text_has(name, &["initializer"]) {
                self.establish(false);
            } else if name.starts_with("only") || name.starts_with("auth") || name == "requiresAuth"
            {
                self.establish(true);
            } else if !matches!(name, "whenNotPaused" | "whenPaused") {
                self.run.unknown = true;
            }
            return self.around(function, from + 1);
        };
        let mut scope = BTreeMap::new();
        for (parameter, value) in modifier.parameters.iter().zip(values) {
            if let Some(name) = &parameter.name {
                let kind = Some(&parameter.kind);
                scope.insert(name.as_str(), Local { kind, value });
            }
        }
        self.frames.push(Frame {
            owner,
            locals: vec![scope],
            exits: None,
            returns: None,
            inner: Some((function, from + 1)),
        });
        let done = self.block(modifier.body.as_deref().unwrap_or_default());
        let frame = self.frames.pop();
        done?;
        if let Some(exits) = frame.and_then(|f| f.exits) {
            self.state = self.state.merge(exits);
        }
        Ok(())
    }

    fn block(&mut self, statements: &'a [Statement]) -> ChainResult<()> {
        if let Some(frame) = self.frames.last_mut() {
            frame.locals.push(BTreeMap::new());
        }
        for statement in statements {
            if self.state.dead {
                break;
            }
            self.nesting += 1;
            self.step()?;
            let done = self.statement(statement);
            self.nesting -= 1;
            done?;
        }
        // The results of the function are kept below its body.
        if let Some(frame) = self.frames.last_mut() {
            frame.locals.pop();
        }
        Ok(())
    }

    /// Runs a branch that is taken when a condition is `holds`.
    fn branch(
        &mut self,
        asked: &Value<'a>,
        holds: bool,
        statement: Option<&'a Statement>,
    ) -> ChainResult<()> {
        let scope = std::mem::replace(&mut self.scope, self.run.acts.len());
        self.demand(asked, holds);
        let done = match statement {
            Some(statement) => self.block(std::slice::from_ref(statement)),
            None => Ok(()),
        };
        self.scope = scope;
        done
    }

    fn statement(&mut self, statement: &'a Statement) -> ChainResult<()> {
        match &statement.kind {
            StatementKind::Block(all) => self.block(all)?,
            StatementKind::If(condition, yes, no) => {
                let asked = self.condition(condition)?;
                let before = self.state;
                self.branch(&asked, true, Some(yes))?;
                let after_yes = std::mem::replace(&mut self.state, before);
                self.branch(&asked, false, no.as_deref())?;
                let after_no = self.state;
                self.state = after_yes.merge(after_no);
                // What is left when the other branch gives up holds for all.
                if after_yes.dead && !after_no.dead {
                    self.demand(&asked, false);
                } else if after_no.dead && !after_yes.dead {
                    self.demand(&asked, true);
                }
            }
            StatementKind::For {
                init,
                condition,
                step,
                body,
            } => {
                if let Some(frame) = self.frames.last_mut() {
                    frame.locals.push(BTreeMap::new());
                }
                if let Some(init) = init {
                    self.statement(init)?;
                }
                self.looped(condition.as_ref(), step.as_ref(), body)?;
                if let Some(frame) = self.frames.last_mut() {
                    frame.locals.pop();
                }
            }
            StatementKind::While(condition, body) => self.looped(Some(condition), None, body)?,
            StatementKind::Declare(names, value) => self.declaration(names, value.as_ref())?,
            StatementKind::Expression(e) => {
                self.dropped(e);
                self.value(e)?;
            }
            StatementKind::Emit(e) => {
                if let ExprKind::Call(_, arguments, _) = &e.kind {
                    self.values(arguments)?;
                }
            }
            StatementKind::Revert(e) => {
                if let ExprKind::Call(_, arguments, _) = &e.kind {
                    self.values(arguments)?;
                }
                self.state.dead = true;
            }
            StatementKind::Return(e) => {
                let value = match e {
                    Some(e) => self.value(e)?,
                    None => Value::default(),
                };
                let state = self.state;
                if let Some(frame) = self.frames.last_mut() {
                    frame.exits = Some(frame.exits.map_or(state, |old| old.merge(state)));
                    if e.is_some() {
                        frame.returns = Some(match frame.returns.take() {
                            Some(old) => old.with_result(value),
                            None => value,
                        });
                    }
                }
                self.state.dead = true;
            }
            StatementKind::Try {
                call,
                returns,
                body,
                catches,
            } => {
                let value = self.value(call)?;
                let before = self.state;
                let mut after = State {
                    dead: true,
                    ..State::default()
                };
                let all = std::iter::once((returns, body));
                for (names, body) in all.chain(catches.iter().map(|(n, b)| (n, b))) {
                    self.state = before;
                    if let Some(frame) = self.frames.last_mut() {
                        frame.locals.push(BTreeMap::new());
                    }
                    for name in names {
                        self.declare(name.name.as_deref(), Some(&name.kind), value.clone());
                    }
                    let scope = std::mem::replace(&mut self.scope, self.run.acts.len());
                    self.block(body)?;
                    self.scope = scope;
                    if let Some(frame) = self.frames.last_mut() {
                        frame.locals.pop();
                    }
                    after = after.merge(self.state);
                }
                self.state = after;
            }
            StatementKind::Assembly(words) => self.assembly(words, statement.span.line),
            StatementKind::Placeholder => {
                // The rest runs in the scope of the function itself.
                let Some(frame) = self.frames.pop() else {
                    return Ok(());
                };
                let done = match frame.inner {
                    Some((function, from)) => self.around(function, from),
                    None => Ok(()),
                };
                // A `return` of the function goes on after the `_`.
                if let Some(exits) = self.frames.last_mut().and_then(|f| f.exits.take()) {
                    self.state = self.state.merge(exits);
                }
                self.frames.push(frame);
                done?;
            }
            StatementKind::Break | StatementKind::Continue => {}
        }
        Ok(())
    }

    fn looped(
        &mut self,
        condition: Option<&'a Expr>,
        step: Option<&'a Expr>,
        body: &'a Statement,
    ) -> ChainResult<()> {
        let asked = match condition {
            Some(condition) => self.condition(condition)?,
            None => Value::default(),
        };
        let before = self.state;
        self.growing_loops += usize::from(asked.growing);
        self.branch(&asked, true, Some(body))?;
        if let Some(step) = step {
            self.value(step)?;
        }
        self.growing_loops -= usize::from(asked.growing);
        self.state = before.merge(self.state);
        Ok(())
    }

    fn declaration(
        &mut self,
        names: &'a [Option<Parameter>],
        value: Option<&'a Expr>,
    ) -> ChainResult<()> {
        let known = match value {
            Some(e) => self.value(e)?,
            None => Value::default(),
        };
        if let Some(e) = value
            && matches!(low_level_call(e), Some("call" | "send" | "delegatecall"))
            && names.first().is_none_or(|first| first.is_none())
        {
            self.unchecked(e, "the success value");
        }
        let round = value.is_some_and(|e| {
            matches!(&e.bare().kind, ExprKind::Call(of, ..)
                if matches!(&of.bare().kind, ExprKind::Member(_, m) if m == "latestRoundData"))
        });
        for (at, parameter) in names.iter().enumerate() {
            let Some(parameter) = parameter else { continue };
            let mut own = known.clone();
            if round {
                own.updated = at == 3;
            }
            let pointer = parameter.location == Some(Location::Storage);
            if pointer {
                let root = value.and_then(|e| self.pointed(e));
                own.variable = root;
            } else {
                // A copy is no longer the variable, but its value was in it.
                own.variable = own.variable.filter(|_| names.len() == 1);
            }
            self.declare(parameter.name.as_deref(), Some(&parameter.kind), own);
        }
        Ok(())
    }

    /// The state variable that a storage pointer leads to.
    fn pointed(&self, e: &Expr) -> Option<&'a str> {
        match &e.bare().kind {
            ExprKind::Name(name) => match self.local(name) {
                Some(local) => local.value.variable,
                None => self.state_variable(name).map(|v| v.name.as_str()),
            },
            ExprKind::Index(of, _) | ExprKind::Member(of, _) => self.pointed(of),
            ExprKind::Call(of, ..) => match &of.kind {
                ExprKind::Member(of, name) if name == "push" => self.pointed(of),
                _ => None,
            },
            _ => None,
        }
    }

    fn unchecked(&mut self, e: &Expr, what: &str) {
        self.out.add(
            Kind::UncheckedExternalCall,
            Severity::Medium,
            e.span.line,
            format!("Nobody looks at {what} of a call, so its failure goes unnoticed"),
            "Require that the call succeeded",
        );
    }

    /// A call whose result the statement drops.
    fn dropped(&mut self, e: &'a Expr) {
        match low_level_call(e) {
            Some("call" | "send" | "delegatecall" | "staticcall") => {
                let attached = match &e.bare().kind {
                    ExprKind::Call(of, arguments, _) => match &stripped(of).kind {
                        ExprKind::Member(of, name) => {
                            matches!(self.target(of, name, arguments.len()), Target::Address)
                        }
                        _ => false,
                    },
                    _ => false,
                };
                if attached {
                    self.unchecked(e, "the success value");
                }
            }
            Some("transfer" | "transferFrom") => {
                let ExprKind::Call(of, arguments, _) = &e.bare().kind else {
                    return;
                };
                let ExprKind::Member(of, name) = &stripped(of).kind else {
                    return;
                };
                let Target::Contract(id) = self.target(of, name, arguments.len()) else {
                    return;
                };
                let answers = match id {
                    Some(id) => self
                        .in_contract(id, name, arguments.len())
                        .is_some_and(|f| !f.returns.is_empty()),
                    // The transfer of ERC-721 has no answer.
                    None => {
                        let kind = match (self.kind_of(of), &of.bare().kind) {
                            (Some(TypeName::User(kind)), _) => kind.as_str(),
                            (_, ExprKind::Call(cast, ..)) => cast.name().unwrap_or_default(),
                            _ => "",
                        };
                        arguments.len() < 4 && !kind.contains("721")
                    }
                };
                if answers {
                    self.unchecked(e, "the answer");
                }
            }
            _ => {}
        }
    }

    fn assembly(&mut self, words: &'a [String], line: usize) {
        let anyone = Value::of(Origin::Given);
        for word in words {
            match word.as_str() {
                "call" | "callcode" => self.leave("call in assembly", line, false, &anyone),
                "delegatecall" => self.leave("delegatecall in assembly", line, false, &anyone),
                "caller" => {
                    // A comparison in assembly is not followed.
                    self.run.unknown = true;
                }
                "sstore" => {
                    self.written("a storage slot", Vec::new(), Value::of(Origin::State), line)
                }
                "selfdestruct" => self.act(Act::Destroy, line),
                _ => {}
            }
        }
    }
}

/// The transfer of a token that `abi.encodeWithSelector` and the like put
/// into bytes.
fn encoded<'a>(how: &str, arguments: &'a [Expr]) -> Option<(&'static str, Vec<&'a Expr>)> {
    let (first, rest) = arguments.split_first()?;
    let (name, list) = match (how, &first.bare().kind) {
        ("encodeWithSignature", ExprKind::Text(parts)) => {
            let text = parts.first()?.trim_matches(['"', '\'']);
            (text.split('(').next()?, rest.iter().collect())
        }
        ("encodeWithSelector", ExprKind::Member(of, selector)) if selector == "selector" => {
            let ExprKind::Member(_, name) = &of.bare().kind else {
                return None;
            };
            (name.as_str(), rest.iter().collect())
        }
        // The selectors of ERC-20 as numbers.
        ("encodeWithSelector", ExprKind::Number(number, _)) => {
            let name = match number.to_ascii_lowercase().as_str() {
                "0xa9059cbb" => "transfer",
                "0x23b872dd" => "transferFrom",
                _ => return None,
            };
            (name, rest.iter().collect())
        }
        ("encodeCall", ExprKind::Member(_, name)) => {
            let ExprKind::Tuple(items) = &rest.first()?.kind else {
                return None;
            };
            (name.as_str(), items.iter().flatten().collect())
        }
        _ => return None,
    };
    let name = ["transfer", "transferFrom", "safeTransferFrom"]
        .into_iter()
        .find(|n| *n == name)?;
    Some((name, list))
}

/// Values in the order of the parameters.
fn in_order<'a>(
    function: &Function,
    values: Vec<Value<'a>>,
    names: Option<&[String]>,
) -> Vec<Value<'a>> {
    let Some(names) = names else { return values };
    function
        .parameters
        .iter()
        .map(|p| {
            let at = names.iter().position(|n| p.name.as_ref() == Some(n));
            at.and_then(|at| values.get(at).cloned())
                .unwrap_or_default()
        })
        .collect()
}

/// A called expression without `{value: x}`.
fn stripped(called: &Expr) -> &Expr {
    match &called.bare().kind {
        ExprKind::Options(of, _) => stripped(of),
        _ => called.bare(),
    }
}

/// The member that a call expression calls.
fn low_level_call(e: &Expr) -> Option<&str> {
    match &e.bare().kind {
        ExprKind::Call(of, ..) => match &stripped(of).kind {
            ExprKind::Member(_, name) => Some(name),
            _ => None,
        },
        _ => None,
    }
}
