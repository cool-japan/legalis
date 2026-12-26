//! The rules of *OWL 2 Profiles*, section 4.3, tables 4 to 9, that have a
//! fixed number of premises. Those with lists are made by
//! [`super::closure`] for the lists of a graph; the names are those of the
//! recommendation.

use super::terms::{Id, Terms};
use crate::{LodError, LodResult};

/// `name: premises -> conclusions`, triples separated by ` . `.
///
/// `eq-ref` (everything is the same as itself) is not applied, as nothing
/// but such triples follows from its conclusions; where a contradiction
/// does, there is a rule of the same name for it.
const RULES: &str = "\
eq-sym: ?x owl:sameAs ?y -> ?y owl:sameAs ?x
eq-trans: ?x owl:sameAs ?y . ?y owl:sameAs ?z -> ?x owl:sameAs ?z
eq-rep-s: ?s owl:sameAs ?t . ?s ?p ?o -> ?t ?p ?o
eq-rep-p: ?p owl:sameAs ?q . ?s ?p ?o -> ?s ?q ?o
eq-rep-o: ?o owl:sameAs ?q . ?s ?p ?o -> ?s ?p ?q
prp-dom: ?p rdfs:domain ?c . ?x ?p ?y -> ?x rdf:type ?c
prp-rng: ?p rdfs:range ?c . ?x ?p ?y -> ?y rdf:type ?c
prp-fp: ?p rdf:type owl:FunctionalProperty . ?x ?p ?y . ?x ?p ?z -> ?y owl:sameAs ?z
prp-ifp: ?p rdf:type owl:InverseFunctionalProperty . ?x ?p ?y . ?z ?p ?y -> ?x owl:sameAs ?z
prp-symp: ?p rdf:type owl:SymmetricProperty . ?x ?p ?y -> ?y ?p ?x
prp-trp: ?p rdf:type owl:TransitiveProperty . ?x ?p ?y . ?y ?p ?z -> ?x ?p ?z
prp-spo1: ?p rdfs:subPropertyOf ?q . ?x ?p ?y -> ?x ?q ?y
prp-eqp1: ?p owl:equivalentProperty ?q . ?x ?p ?y -> ?x ?q ?y
prp-eqp2: ?p owl:equivalentProperty ?q . ?x ?q ?y -> ?x ?p ?y
prp-inv1: ?p owl:inverseOf ?q . ?x ?p ?y -> ?y ?q ?x
prp-inv2: ?p owl:inverseOf ?q . ?x ?q ?y -> ?y ?p ?x
cls-svf1: ?x owl:someValuesFrom ?y . ?x owl:onProperty ?p . ?u ?p ?v . ?v rdf:type ?y -> ?u rdf:type ?x
cls-svf2: ?x owl:someValuesFrom owl:Thing . ?x owl:onProperty ?p . ?u ?p ?v -> ?u rdf:type ?x
cls-avf: ?x owl:allValuesFrom ?y . ?x owl:onProperty ?p . ?u rdf:type ?x . ?u ?p ?v -> ?v rdf:type ?y
cls-hv1: ?x owl:hasValue ?y . ?x owl:onProperty ?p . ?u rdf:type ?x -> ?u ?p ?y
cls-hv2: ?x owl:hasValue ?y . ?x owl:onProperty ?p . ?u ?p ?y -> ?u rdf:type ?x
cls-maxc2: ?x owl:maxCardinality 1 . ?x owl:onProperty ?p . ?u rdf:type ?x . ?u ?p ?y . ?u ?p ?z -> ?y owl:sameAs ?z
cls-maxqc3: ?x owl:maxQualifiedCardinality 1 . ?x owl:onProperty ?p . ?x owl:onClass ?c . ?u rdf:type ?x . ?u ?p ?y . ?y rdf:type ?c . ?u ?p ?z . ?z rdf:type ?c -> ?y owl:sameAs ?z
cls-maxqc4: ?x owl:maxQualifiedCardinality 1 . ?x owl:onProperty ?p . ?x owl:onClass owl:Thing . ?u rdf:type ?x . ?u ?p ?y . ?u ?p ?z -> ?y owl:sameAs ?z
cax-sco: ?c rdfs:subClassOf ?d . ?x rdf:type ?c -> ?x rdf:type ?d
cax-eqc1: ?c owl:equivalentClass ?d . ?x rdf:type ?c -> ?x rdf:type ?d
cax-eqc2: ?c owl:equivalentClass ?d . ?x rdf:type ?d -> ?x rdf:type ?c
scm-cls: ?c rdf:type owl:Class -> ?c rdfs:subClassOf ?c . ?c owl:equivalentClass ?c . ?c rdfs:subClassOf owl:Thing . owl:Nothing rdfs:subClassOf ?c
scm-sco: ?c rdfs:subClassOf ?d . ?d rdfs:subClassOf ?e -> ?c rdfs:subClassOf ?e
scm-eqc1: ?c owl:equivalentClass ?d -> ?c rdfs:subClassOf ?d . ?d rdfs:subClassOf ?c
scm-eqc2: ?c rdfs:subClassOf ?d . ?d rdfs:subClassOf ?c -> ?c owl:equivalentClass ?d
scm-op: ?p rdf:type owl:ObjectProperty -> ?p rdfs:subPropertyOf ?p . ?p owl:equivalentProperty ?p
scm-dp: ?p rdf:type owl:DatatypeProperty -> ?p rdfs:subPropertyOf ?p . ?p owl:equivalentProperty ?p
scm-spo: ?p rdfs:subPropertyOf ?q . ?q rdfs:subPropertyOf ?r -> ?p rdfs:subPropertyOf ?r
scm-eqp1: ?p owl:equivalentProperty ?q -> ?p rdfs:subPropertyOf ?q . ?q rdfs:subPropertyOf ?p
scm-eqp2: ?p rdfs:subPropertyOf ?q . ?q rdfs:subPropertyOf ?p -> ?p owl:equivalentProperty ?q
scm-dom1: ?p rdfs:domain ?c . ?c rdfs:subClassOf ?d -> ?p rdfs:domain ?d
scm-dom2: ?q rdfs:domain ?c . ?p rdfs:subPropertyOf ?q -> ?p rdfs:domain ?c
scm-rng1: ?p rdfs:range ?c . ?c rdfs:subClassOf ?d -> ?p rdfs:range ?d
scm-rng2: ?q rdfs:range ?c . ?p rdfs:subPropertyOf ?q -> ?p rdfs:range ?c
scm-hv: ?c owl:hasValue ?i . ?c owl:onProperty ?p . ?d owl:hasValue ?i . ?d owl:onProperty ?q . ?p rdfs:subPropertyOf ?q -> ?c rdfs:subClassOf ?d
scm-svf1: ?c owl:someValuesFrom ?y . ?c owl:onProperty ?p . ?d owl:someValuesFrom ?z . ?d owl:onProperty ?p . ?y rdfs:subClassOf ?z -> ?c rdfs:subClassOf ?d
scm-svf2: ?c owl:someValuesFrom ?y . ?c owl:onProperty ?p . ?d owl:someValuesFrom ?y . ?d owl:onProperty ?q . ?p rdfs:subPropertyOf ?q -> ?c rdfs:subClassOf ?d
scm-avf1: ?c owl:allValuesFrom ?y . ?c owl:onProperty ?p . ?d owl:allValuesFrom ?z . ?d owl:onProperty ?p . ?y rdfs:subClassOf ?z -> ?c rdfs:subClassOf ?d
scm-avf2: ?c owl:allValuesFrom ?y . ?c owl:onProperty ?p . ?d owl:allValuesFrom ?y . ?d owl:onProperty ?q . ?p rdfs:subPropertyOf ?q -> ?d rdfs:subClassOf ?c";

/// Rules whose premises contradict each other.
const CONTRADICTIONS: &str = "\
eq-diff1: ?x owl:sameAs ?y . ?x owl:differentFrom ?y ->
eq-diff1: ?x owl:differentFrom ?x ->
prp-irp: ?p rdf:type owl:IrreflexiveProperty . ?x ?p ?x ->
prp-asyp: ?p rdf:type owl:AsymmetricProperty . ?x ?p ?y . ?y ?p ?x ->
prp-pdw: ?p owl:propertyDisjointWith ?q . ?x ?p ?y . ?x ?q ?y ->
prp-npa1: ?n owl:sourceIndividual ?x . ?n owl:assertionProperty ?p . ?n owl:targetIndividual ?y . ?x ?p ?y ->
prp-npa2: ?n owl:sourceIndividual ?x . ?n owl:assertionProperty ?p . ?n owl:targetValue ?y . ?x ?p ?y ->
cls-nothing2: ?x rdf:type owl:Nothing ->
cls-com: ?c owl:complementOf ?d . ?x rdf:type ?c . ?x rdf:type ?d ->
cls-maxc1: ?x owl:maxCardinality 0 . ?x owl:onProperty ?p . ?u rdf:type ?x . ?u ?p ?y ->
cls-maxqc1: ?x owl:maxQualifiedCardinality 0 . ?x owl:onProperty ?p . ?x owl:onClass ?c . ?u rdf:type ?x . ?u ?p ?y . ?y rdf:type ?c ->
cls-maxqc2: ?x owl:maxQualifiedCardinality 0 . ?x owl:onProperty ?p . ?x owl:onClass owl:Thing . ?u rdf:type ?x . ?u ?p ?y ->
cax-dw: ?c owl:disjointWith ?d . ?x rdf:type ?c . ?x rdf:type ?d ->";

/// What holds without a graph: `prp-ap`, `cls-thing` and `cls-nothing1`, and
/// what SKOS (section 8.3, S23) and GeoSPARQL say about properties that the
/// legal data of this crate uses. The datatypes of `dt-type1` are added to
/// it.
const AXIOMS: &str = "\
owl:Thing rdf:type owl:Class
owl:Nothing rdf:type owl:Class
rdfs:label rdf:type owl:AnnotationProperty
rdfs:comment rdf:type owl:AnnotationProperty
rdfs:seeAlso rdf:type owl:AnnotationProperty
rdfs:isDefinedBy rdf:type owl:AnnotationProperty
owl:deprecated rdf:type owl:AnnotationProperty
owl:versionInfo rdf:type owl:AnnotationProperty
owl:priorVersion rdf:type owl:AnnotationProperty
owl:backwardCompatibleWith rdf:type owl:AnnotationProperty
owl:incompatibleWith rdf:type owl:AnnotationProperty
skos:related rdf:type owl:SymmetricProperty
geo:sfWithin rdf:type owl:TransitiveProperty
geo:sfContains rdf:type owl:TransitiveProperty
geo:sfWithin owl:inverseOf geo:sfContains";

/// A place in a premise or conclusion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Slot {
    Term(Id),
    Variable(u16),
}

pub(super) type Pattern = [Slot; 3];

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct Rule {
    pub(super) name: &'static str,
    pub(super) premises: Vec<Pattern>,
    pub(super) conclusions: Vec<Pattern>,
    /// How many variables there are.
    pub(super) variables: usize,
}

fn broken(line: &str) -> LodError {
    LodError::SerializationError(format!("the inference rule {line:?} cannot be read"))
}

fn patterns(
    text: &str,
    line: &str,
    variables: &mut Vec<String>,
    terms: &mut Terms,
) -> LodResult<Vec<Pattern>> {
    let mut slot = |word: &str| {
        if word.starts_with('?') {
            let place = variables
                .iter()
                .position(|known| known == word)
                .unwrap_or_else(|| {
                    variables.push(word.to_string());
                    variables.len() - 1
                });
            Slot::Variable(u16::try_from(place).unwrap_or(u16::MAX))
        } else if word.bytes().all(|b| b.is_ascii_digit()) {
            Slot::Term(terms.value(&crate::RdfValue::TypedLiteral(
                word.to_string(),
                "xsd:nonNegativeInteger".to_string(),
            )))
        } else {
            Slot::Term(terms.name(word))
        }
    };
    text.split(" . ")
        .filter(|triple| !triple.trim().is_empty())
        .map(|triple| {
            let words: Vec<_> = triple.split_whitespace().collect();
            match words.as_slice() {
                [s, p, o] => Ok([slot(s), slot(p), slot(o)]),
                _ => Err(broken(line)),
            }
        })
        .collect()
}

fn read(text: &'static str, terms: &mut Terms) -> LodResult<Vec<Rule>> {
    text.lines()
        .map(|line| {
            let (name, rest) = line.split_once(':').ok_or_else(|| broken(line))?;
            let (premises, conclusions) = rest.split_once("->").ok_or_else(|| broken(line))?;
            let mut variables = Vec::new();
            Ok(Rule {
                name,
                premises: patterns(premises, line, &mut variables, terms)?,
                conclusions: patterns(conclusions, line, &mut variables, terms)?,
                variables: variables.len(),
            })
        })
        .collect()
}

pub(super) fn standard(terms: &mut Terms) -> LodResult<Vec<Rule>> {
    read(RULES, terms)
}

pub(super) fn contradictions(terms: &mut Terms) -> LodResult<Vec<Rule>> {
    read(CONTRADICTIONS, terms)
}

pub(super) fn axioms(terms: &mut Terms) -> LodResult<Vec<[Id; 3]>> {
    let mut triples = AXIOMS
        .lines()
        .map(|line| {
            let words: Vec<_> = line.split_whitespace().collect();
            match words.as_slice() {
                [s, p, o] => Ok([terms.name(s), terms.name(p), terms.name(o)]),
                _ => Err(broken(line)),
            }
        })
        .collect::<LodResult<Vec<_>>>()?;
    let (kind, datatype) = (terms.name("rdf:type"), terms.name("rdfs:Datatype"));
    for iri in super::datatypes::all() {
        triples.push([terms.name(&iri), kind, datatype]);
    }
    Ok(triples)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn every_rule_can_be_read_and_uses_what_it_binds() {
        let mut terms = Terms::new().unwrap();
        let mut rules = standard(&mut terms).unwrap();
        assert_eq!(rules.len(), 45);
        rules.extend(contradictions(&mut terms).unwrap());
        assert_eq!(axioms(&mut terms).unwrap().len(), 15 + 32);
        let variables = |patterns: &[Pattern]| -> BTreeSet<_> {
            patterns
                .iter()
                .flatten()
                .filter_map(|slot| match slot {
                    Slot::Variable(n) => Some(*n),
                    Slot::Term(_) => None,
                })
                .collect()
        };
        for rule in &rules {
            let bound = variables(&rule.premises);
            assert!(variables(&rule.conclusions).is_subset(&bound), "{rule:?}");
            assert_eq!(bound.len(), rule.variables, "{rule:?}");
        }
        // Every rule of the tables, with the lists of `closure`.
        let mut names: BTreeSet<_> = rules.iter().map(|rule| rule.name).collect();
        names.extend(super::super::closure::LIST_RULES);
        names.extend(["eq-ref", "prp-ap", "cls-thing", "cls-nothing1"]);
        names.extend(["dt-type1", "dt-type2", "dt-eq", "dt-diff", "dt-not-type"]);
        assert_eq!(names.len(), 78, "{names:?}");
    }
}
