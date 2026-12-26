//! The walk through two XML Schemas.
//!
//! Pairs of declarations that can describe the same element are compared,
//! starting with the global elements. Where the source is not followed
//! exactly it is taken for more than it allows, and the target for less, so
//! that a missing difference means that there is none.

use super::SchemaComparison;
use super::simple::{self, Answer, is_builtin};
use crate::schema::model::{Model, State};
use oxixml_schema::automaton::LeafTerm;
use oxixml_schema::components::{
    AttributeUse, AttributeUseKind, ComplexTypeInfo, ContentType, ElementId, ProcessContents,
    TypeId, ValueConstraint, Wildcard,
};
use oxixml_schema::value::NamespaceContext;
use oxixml_schema::{Schema, XSD_NS};
use std::collections::{HashSet, VecDeque};

/// Limits of the walk; beyond them the answer is "undecided".
const MAX_PAIRS: usize = 100_000;
const MAX_STATES: usize = 20_000;
const MAX_NOTES: usize = 200;

enum Pair {
    Elements(ElementId, ElementId),
    Types(TypeId, TypeId),
}

/// The namespace and local name of a global attribute.
type Name = (Option<String>, String);

struct Walk<'a> {
    s: &'a Schema,
    t: &'a Schema,
    /// The global attributes of the source and of the target.
    global_attributes: (Vec<Name>, Vec<Name>),
    queue: VecDeque<(Pair, String)>,
    elements: HashSet<(ElementId, ElementId)>,
    types: HashSet<(TypeId, TypeId)>,
    derived: HashSet<(TypeId, TypeId)>,
    said: HashSet<String>,
    found: SchemaComparison,
}

/// The global attributes that a schema document declares.
fn global_attributes(text: &str) -> Vec<Name> {
    let Ok(document) = oxixml_dom::build::parse_str(text) else {
        return Vec::new();
    };
    let Some(root) = document.document_element() else {
        return Vec::new();
    };
    let namespace = document
        .get_attribute(root, "targetNamespace")
        .map(String::from);
    let children = document.children(root);
    let attributes = children.filter(|child| {
        let element = document.element(*child);
        element.is_some_and(|e| e.namespace_uri() == Some(XSD_NS) && e.local_name() == "attribute")
    });
    attributes
        .filter_map(|a| {
            Some((
                namespace.clone(),
                document.get_attribute(a, "name")?.to_string(),
            ))
        })
        .collect()
}

/// Compares two compiled schemas, each with its only schema document.
pub(super) fn compare(source: (&Schema, &str), target: (&Schema, &str)) -> SchemaComparison {
    let (s, t) = (source.0, target.0);
    let mut walk = Walk {
        s,
        t,
        global_attributes: (global_attributes(source.1), global_attributes(target.1)),
        queue: VecDeque::new(),
        elements: HashSet::new(),
        types: HashSet::new(),
        derived: HashSet::new(),
        said: HashSet::new(),
        found: SchemaComparison::default(),
    };
    let mut roots: Vec<_> = s.global_elements().collect();
    roots.sort_by_key(|(name, _)| name.to_string());
    for (name, id) in roots {
        if s.element_declaration(id).abstract_ {
            continue;
        }
        match t.find_element(name.namespace(), name.local_name()) {
            Some(other) if !t.element_declaration(other).abstract_ => {
                let path = format!("/{}", name.local_name());
                walk.queue.push_back((Pair::Elements(id, other), path));
            }
            _ => walk.breaking(format!("the target has no global element '{name}'")),
        }
    }
    let mut pairs = 0;
    while let Some((pair, path)) = walk.queue.pop_front() {
        pairs += 1;
        if pairs > MAX_PAIRS {
            walk.undecided("the schemas have too many combinations of types".to_string());
            break;
        }
        match pair {
            Pair::Elements(one, other) => walk.elements(one, other, &path),
            Pair::Types(one, other) => walk.types(one, other, &path),
        }
    }
    walk.found
}

fn effective(uses: &[AttributeUse]) -> impl Iterator<Item = &AttributeUse> {
    uses.iter()
        .filter(|u| u.kind != AttributeUseKind::Prohibited)
}

fn same_value(one: Option<&ValueConstraint>, other: &ValueConstraint) -> bool {
    one.is_some_and(|one| {
        one.fixed
            && match (&one.value, &other.value) {
                (Some(a), Some(b)) => a == b,
                _ => one.lexical == other.lexical,
            }
    })
}

impl Walk<'_> {
    fn breaking(&mut self, note: String) {
        if self.found.breaking.len() < MAX_NOTES && self.said.insert(note.clone()) {
            self.found.breaking.push(note);
        }
    }

    fn undecided(&mut self, note: String) {
        if self.found.undecided.len() < MAX_NOTES && self.said.insert(note.clone()) {
            self.found.undecided.push(note);
        }
    }

    fn elements(&mut self, one: ElementId, other: ElementId, path: &str) {
        if !self.elements.insert((one, other)) {
            return;
        }
        let (s, t) = (self.s, self.t);
        let (e, f) = (s.element_declaration(one), t.element_declaration(other));
        if f.abstract_ {
            self.breaking(format!("{path}: the element is abstract now"));
        }
        if e.nillable && !f.nillable {
            self.breaking(format!("{path}: xsi:nil is no longer allowed"));
        }
        let (default, new_default) = (e.value_constraint.as_ref(), f.value_constraint.as_ref());
        if let Some(value) = new_default.filter(|v| v.fixed)
            && !same_value(default, value)
        {
            self.breaking(format!(
                "{path}: only the value '{}' is allowed",
                value.lexical
            ));
        }
        if default.is_some()
            && new_default.is_none()
            && let Some(content) = match t.complex_type(f.type_id).map(|c| &c.content) {
                None => Some(f.type_id),
                Some(ContentType::Simple(id)) => Some(*id),
                Some(_) => None,
            }
            && oxixml_schema::simple::validate(t, content, "", &NamespaceContext::new()).is_err()
        {
            self.undecided(format!(
                "{path}: an empty element has no default value any more"
            ));
        }
        for &constraint in &f.identity_constraints {
            let new = t.identity_constraint(constraint);
            let form = |c: &oxixml_schema::components::IdentityConstraintDefinition| {
                let refer = c.refer_name.as_ref().map(ToString::to_string);
                format!("{:?} {:?} {:?} {refer:?}", c.category, c.selector, c.fields)
            };
            let known = e.identity_constraints.iter();
            if !known
                .map(|&c| form(s.identity_constraint(c)))
                .any(|c| c == form(new))
            {
                self.undecided(format!("{path}: the constraint '{}' is new", new.name));
            }
        }
        if !e.alternatives.is_empty() || !f.alternatives.is_empty() {
            self.undecided(format!(
                "{path}: the type depends on a condition (xs:alternative)"
            ));
        }
        let (ts, tt) = (e.type_id, f.type_id);
        let is_abstract =
            |schema: &Schema, id| schema.complex_type(id).is_some_and(|c| c.abstract_);
        if !is_abstract(s, ts) {
            if is_abstract(t, tt) {
                self.breaking(format!(
                    "{path}: the type is abstract, so xsi:type is required"
                ));
            } else {
                self.queue
                    .push_back((Pair::Types(ts, tt), path.to_string()));
            }
        }
        self.derived_types(ts, tt, path);
        let blocks = |schema: &Schema, d: &oxixml_schema::components::ElementDeclaration| {
            d.block.union_with(schema.type_definition(d.type_id).block)
        };
        if !blocks(t, f).is_empty() && blocks(t, f) != blocks(s, e) {
            self.undecided(format!(
                "{path}: 'block' restricts xsi:type or substitution"
            ));
        }
    }

    /// The types that `xsi:type` can select in place of `ts`.
    fn derived_types(&mut self, ts: TypeId, tt: TypeId, path: &str) {
        if !self.derived.insert((ts, tt)) {
            return;
        }
        let (s, t) = (self.s, self.t);
        let same_builtin = is_builtin(s, ts).is_some_and(|n| is_builtin(t, tt) == Some(n));
        let mut selectable: Vec<_> = s
            .global_types()
            .filter(|(_, id)| *id != ts && s.is_derived_from(*id, ts))
            .filter(|(_, id)| !s.complex_type(*id).is_some_and(|c| c.abstract_))
            .filter(|(_, id)| !(same_builtin && is_builtin(s, *id).is_some()))
            .collect();
        selectable.sort_by_key(|(name, _)| name.to_string());
        for (name, id) in selectable {
            match t.find_type(name.namespace(), name.local_name()) {
                None => self.breaking(format!(
                    "the target has no type '{name}', which xsi:type can select"
                )),
                Some(new) if t.is_derived_from(new, tt) => {
                    if t.complex_type(new).is_some_and(|c| c.abstract_) {
                        self.breaking(format!("the type '{name}' is now abstract"));
                    }
                    let path = format!("{path}[xsi:type={}]", name.local_name());
                    self.queue.push_back((Pair::Types(id, new), path));
                }
                Some(_) => self.breaking(format!(
                    "{path}: xsi:type can no longer select '{name}', which has another base type"
                )),
            }
        }
    }

    fn values(&mut self, ts: TypeId, tt: TypeId, path: &str) {
        match simple::compare(self.s, ts, self.t, tt) {
            Answer::Included => {}
            Answer::Refused(value, why) => {
                self.breaking(format!("{path}: '{value}' is refused: {why}"));
            }
            Answer::Undecided => {
                let (one, other) = (self.s.type_name(ts), self.t.type_name(tt));
                self.undecided(format!(
                    "{path}: whether every value of the type {one} is one of {other}"
                ));
            }
        }
    }

    fn types(&mut self, one: TypeId, other: TypeId, path: &str) {
        if !self.types.insert((one, other)) {
            return;
        }
        let (s, t) = (self.s, self.t);
        match (s.complex_type(one), t.complex_type(other)) {
            (None, None) => self.values(one, other, path),
            (None, Some(new)) => {
                if effective(&new.attribute_uses).any(|u| u.kind == AttributeUseKind::Required) {
                    self.breaking(format!("{path}: an attribute is required now"));
                }
                self.assertions(None, new, path);
                match &new.content {
                    ContentType::Simple(id) => self.values(one, *id, path),
                    ContentType::Mixed(_) => {
                        let model = Model::of(new);
                        if !model.accepts(&model.start()) {
                            self.breaking(format!("{path}: child elements are required now"));
                        }
                    }
                    ContentType::Empty | ContentType::ElementOnly(_) => {
                        self.breaking(format!("{path}: text is no longer allowed"));
                    }
                }
            }
            (Some(old), None) => {
                if effective(&old.attribute_uses).next().is_some()
                    || old.attribute_wildcard.is_some()
                {
                    self.breaking(format!("{path}: attributes are no longer allowed"));
                }
                self.text_only(old, other, path);
            }
            (Some(old), Some(new)) => {
                self.assertions(Some(old), new, path);
                self.attributes(old, new, path);
                match &new.content {
                    ContentType::Simple(id) => self.text_only(old, *id, path),
                    _ => self.children(old, new, path),
                }
            }
        }
    }

    fn assertions(&mut self, old: Option<&ComplexTypeInfo>, new: &ComplexTypeInfo, path: &str) {
        for assertion in &new.assertions {
            let known =
                old.is_some_and(|old| old.assertions.iter().any(|a| a.test == assertion.test));
            if !known {
                self.undecided(format!("{path}: the assertion '{}' is new", assertion.test));
            }
        }
    }

    /// The content of a complex type where the target has text.
    fn text_only(&mut self, old: &ComplexTypeInfo, new: TypeId, path: &str) {
        let empty = oxixml_schema::simple::validate(self.t, new, "", &NamespaceContext::new());
        match &old.content {
            ContentType::Simple(id) => self.values(*id, new, path),
            ContentType::Empty => {
                if empty.is_err() {
                    self.breaking(format!("{path}: the element cannot be empty any more"));
                }
            }
            ContentType::ElementOnly(_) | ContentType::Mixed(_) => {
                let model = Model::of(old);
                if !model.moves(&model.start()).is_empty() {
                    self.breaking(format!("{path}: child elements are no longer allowed"));
                } else {
                    self.undecided(format!("{path}: text without child elements"));
                }
            }
        }
    }

    fn attributes(&mut self, old: &ComplexTypeInfo, new: &ComplexTypeInfo, path: &str) {
        let (s, t) = (self.s, self.t);
        let find = |of: &AttributeUse| {
            let name = &s.attribute_declaration(of.attribute).name;
            let mut uses = effective(&new.attribute_uses);
            uses.find(|u| t.attribute_declaration(u.attribute).name == *name)
        };
        for use_ in effective(&old.attribute_uses) {
            let declaration = s.attribute_declaration(use_.attribute);
            let name = &declaration.name;
            let place = format!("{path}/@{}", name.local_name());
            let value = use_
                .value_constraint
                .as_ref()
                .or(declaration.value_constraint.as_ref());
            if let Some(found) = find(use_) {
                let other = t.attribute_declaration(found.attribute);
                let fixed = found
                    .value_constraint
                    .as_ref()
                    .or(other.value_constraint.as_ref());
                if let Some(fixed) = fixed.filter(|v| v.fixed)
                    && !same_value(value, fixed)
                {
                    let only = &fixed.lexical;
                    self.breaking(format!("{place}: only the value '{only}' is allowed"));
                }
                self.values(declaration.type_id, other.type_id, &place);
                continue;
            }
            let global = t.find_attribute(name.namespace(), name.local_name());
            let wildcard = new.attribute_wildcard.as_ref();
            let wildcard = wildcard
                .filter(|w| w.matches(name.namespace(), name.local_name(), global.is_some()));
            match (wildcard.map(|w| w.process_contents), global) {
                (None, _) | (Some(ProcessContents::Strict), None) => {
                    self.breaking(format!("{place}: the attribute is no longer allowed"));
                }
                (Some(ProcessContents::Skip), _) | (Some(ProcessContents::Lax), None) => {}
                (Some(_), Some(global)) => {
                    let other = t.attribute_declaration(global);
                    if other.value_constraint.as_ref().is_some_and(|v| v.fixed) {
                        self.undecided(format!("{place}: the attribute has a fixed value now"));
                    }
                    self.values(declaration.type_id, other.type_id, &place);
                }
            }
        }
        for use_ in effective(&new.attribute_uses) {
            let declaration = t.attribute_declaration(use_.attribute);
            let place = format!("{path}/@{}", declaration.name.local_name());
            let known = effective(&old.attribute_uses)
                .find(|u| s.attribute_declaration(u.attribute).name == declaration.name);
            let required = |u: &AttributeUse| u.kind == AttributeUseKind::Required;
            if required(use_) && !known.is_some_and(required) {
                self.breaking(format!("{place}: the attribute is required now"));
            } else if known.is_none()
                && let Some(wildcard) = &old.attribute_wildcard
                && wildcard.namespace.allows(declaration.name.namespace())
            {
                self.undecided(format!("{place}: a wildcard allowed the attribute before"));
            }
            let default = use_
                .value_constraint
                .as_ref()
                .or(declaration.value_constraint.as_ref());
            if default.is_some() && !simple::references(t, declaration.type_id, 0).is_empty() {
                self.undecided(format!("{place}: a default value refers to the document"));
            }
        }
        if let Some(wildcard) = &old.attribute_wildcard {
            match &new.attribute_wildcard {
                None => self.breaking(format!("{path}: other attributes are no longer allowed")),
                Some(other) => self.wildcards(wildcard, &[other], true, path),
            }
        }
    }

    /// Whether one of `others` matches whatever `wildcard` does.
    fn wildcards(
        &mut self,
        wildcard: &Wildcard,
        others: &[&Wildcard],
        attributes: bool,
        path: &str,
    ) {
        use ProcessContents::{Lax, Skip, Strict};
        let covers = |other: &&&Wildcard| {
            let disallowed = &other.disallowed;
            other.namespace.is_superset_of(&wildcard.namespace)
                && (disallowed.is_empty()
                    || (*disallowed == wildcard.disallowed && !disallowed.defined))
        };
        let Some(other) = others.iter().find(covers) else {
            self.undecided(format!("{path}: the wildcard allows other names"));
            return;
        };
        let (s, t) = (self.s, self.t);
        match (wildcard.process_contents, other.process_contents) {
            (_, Skip) => {}
            // The global declarations are compared on their own.
            (Strict, Strict | Lax) if !attributes => {}
            (Lax, Lax) if !attributes => {
                for (name, _) in t.global_elements() {
                    let known = s
                        .find_element(name.namespace(), name.local_name())
                        .is_some();
                    if !known && wildcard.namespace.allows(name.namespace()) {
                        self.undecided(format!(
                            "{path}: a wildcard allowed the element '{name}', which is declared now"
                        ));
                    }
                }
                let pair = Pair::Types(s.any_type(), t.any_type());
                self.queue.push_back((pair, path.to_string()));
            }
            (Strict, Strict | Lax) | (Lax, Lax) => {
                let (old, new) = self.global_attributes.clone();
                let strict = other.process_contents == Strict;
                for (namespace, name) in new.iter().chain(old.iter().filter(|_| strict)) {
                    let namespace = namespace.as_deref();
                    if !wildcard.namespace.allows(namespace) {
                        continue;
                    }
                    let one = s.find_attribute(namespace, name);
                    match (one, t.find_attribute(namespace, name)) {
                        (Some(one), Some(other)) => self.values(
                            s.attribute_declaration(one).type_id,
                            t.attribute_declaration(other).type_id,
                            &format!("{path}/@{name}"),
                        ),
                        (None, _) if wildcard.process_contents == Strict => {}
                        _ => self.undecided(format!(
                            "{path}: a wildcard allowed the attribute '{name}', whose global \
                             declaration differs"
                        )),
                    }
                }
            }
            _ => self.undecided(format!("{path}: a wildcard checks what it matches")),
        }
    }

    fn children(&mut self, old: &ComplexTypeInfo, new: &ComplexTypeInfo, path: &str) {
        match (&old.content, &new.content) {
            (ContentType::Mixed(_), ContentType::ElementOnly(_) | ContentType::Empty)
            | (ContentType::Simple(_), ContentType::ElementOnly(_) | ContentType::Empty) => {
                self.breaking(format!("{path}: text is no longer allowed"));
            }
            _ => {}
        }
        if old.open_content.is_some() {
            self.undecided(format!("{path}: open content"));
        }
        let (one, other) = (Model::of(old), Model::of(new));
        if one.approximate || other.approximate {
            self.undecided(format!("{path}: a repetition is too long to be counted"));
        }
        let start = (one.start(), other.start());
        let mut seen = HashSet::from([start.clone()]);
        let mut queue = VecDeque::from([(start, None)]);
        while let Some(((at, new_at), after)) = queue.pop_front() {
            let after: Option<String> = after;
            if one.accepts(&at) && !other.accepts(&new_at) {
                let missing = other.expected(self.t, &new_at);
                let after = after
                    .as_ref()
                    .map_or(String::new(), |a| format!(" after '{a}'"));
                self.breaking(format!("{path}: {missing} is required now{after}"));
            }
            let moves = one.moves(&at);
            let beside: Vec<&LeafTerm> = moves.iter().map(|(leaf, _)| *leaf).collect();
            for (leaf, next) in moves {
                let after = after.as_deref();
                for (name, new_next) in self.step(leaf, &beside, &other, &new_at, after, path) {
                    let state = (next.clone(), new_next);
                    if seen.len() >= MAX_STATES {
                        self.undecided(format!("{path}: the content has too many combinations"));
                        return;
                    }
                    if seen.insert(state.clone()) {
                        queue.push_back((state, Some(name)));
                    }
                }
            }
        }
    }

    /// The children that `leaf` stands for, with the state of the target
    /// after each. Those that the target refuses are reported.
    /// Whether `leaf` of the old schema is an element with the name of the
    /// declaration `new`, or one that an element of that name can replace.
    fn declares(&self, leaf: &LeafTerm, new: ElementId) -> bool {
        let LeafTerm::Element(id) = leaf else {
            return false;
        };
        let name = &self.t.element_declaration(new).name;
        let members = self.s.element_declaration(*id).substitutable_by.iter();
        std::iter::once(id)
            .chain(members)
            .any(|&id| self.s.element_declaration(id).name == *name)
    }

    fn step(
        &mut self,
        leaf: &LeafTerm,
        beside: &[&LeafTerm],
        model: &Model<'_>,
        at: &State,
        after: Option<&str>,
        path: &str,
    ) -> Vec<(String, State)> {
        let (s, t) = (self.s, self.t);
        let moves = model.moves(at);
        let head = match leaf {
            LeafTerm::Element(id) => *id,
            LeafTerm::Wildcard(wildcard) => {
                let mut others = Vec::new();
                let mut states = Vec::new();
                for (leaf, state) in moves {
                    match leaf {
                        LeafTerm::Wildcard(other) => {
                            others.push(other);
                            states.push(state);
                        }
                        // It takes the elements of its name from the
                        // wildcard beside it (XML Schema 1.1).
                        LeafTerm::Element(id) => {
                            let members = t.element_declaration(*id).substitutable_by.iter();
                            let named = std::iter::once(id).chain(members).find(|&&id| {
                                let name = &t.element_declaration(id).name;
                                wildcard.namespace.allows(name.namespace())
                                    && !beside.iter().any(|leaf| self.declares(leaf, id))
                            });
                            if let Some(&named) = named {
                                let name = &t.element_declaration(named).name;
                                self.undecided(format!(
                                    "{path}: a wildcard allowed the element '{}', which is \
                                     declared now",
                                    name.local_name()
                                ));
                            }
                        }
                    }
                }
                if others.is_empty() {
                    self.undecided(format!("{path}: a wildcard stands for named elements now"));
                    return Vec::new();
                }
                self.wildcards(wildcard, &others, false, path);
                let next = Model::join(states).map(|state| ("any element".to_string(), state));
                return next.into_iter().collect();
            }
        };
        let mut result = Vec::new();
        let members = s.element_declaration(head).substitutable_by.iter().copied();
        for id in std::iter::once(head).chain(members) {
            let declaration = s.element_declaration(id);
            if declaration.abstract_ {
                continue;
            }
            let name = &declaration.name;
            let place = format!("{path}/{}", name.local_name());
            let mut declared = Vec::new();
            let mut wild = Vec::new();
            let global = t.find_element(name.namespace(), name.local_name());
            for (leaf, state) in &moves {
                match leaf {
                    LeafTerm::Element(other) => {
                        let members = t.element_declaration(*other).substitutable_by.iter();
                        let found = std::iter::once(other)
                            .chain(members)
                            .find(|&&m| t.element_declaration(m).name == *name);
                        if let Some(&found) = found {
                            let top = t.element_declaration(*other);
                            let block = top.block.union_with(t.type_definition(top.type_id).block);
                            if found != *other && !block.is_empty() {
                                self.undecided(format!("{place}: 'block' restricts substitution"));
                            }
                            declared.push((found, state.clone()));
                        }
                    }
                    LeafTerm::Wildcard(w) => {
                        if w.matches(name.namespace(), name.local_name(), global.is_some()) {
                            wild.push((w.process_contents, state.clone()));
                        }
                    }
                }
            }
            let states = if declared.is_empty() {
                match (wild.first().map(|(process, _)| *process), global) {
                    (None, _) | (Some(ProcessContents::Strict), None) => {
                        let after = after.map_or(String::new(), |a| format!(" after '{a}'"));
                        self.breaking(format!("{place}: the element is not allowed{after} now"));
                        continue;
                    }
                    (Some(ProcessContents::Skip), _) => {}
                    (Some(_), Some(other)) => {
                        self.queue.push_back((Pair::Elements(id, other), place));
                    }
                    (Some(ProcessContents::Lax), None) => {
                        if declaration.nillable {
                            self.undecided(format!("{place}: xsi:nil without a declaration"));
                        }
                        let any = t.any_type();
                        self.derived_types(declaration.type_id, any, &place);
                        self.queue
                            .push_back((Pair::Types(declaration.type_id, any), place));
                    }
                }
                wild.into_iter().map(|(_, state)| state).collect()
            } else {
                for (other, _) in &declared {
                    self.queue
                        .push_back((Pair::Elements(id, *other), place.clone()));
                }
                declared.into_iter().map(|(_, state)| state).collect()
            };
            if let Some(state) = Model::join(states) {
                result.push((name.local_name().to_string(), state));
            }
        }
        result
    }
}
