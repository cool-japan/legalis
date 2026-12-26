//! The patterns a [`super::PatternBasedExtractor`] starts with, and how their
//! matches are read.

use super::{ExtractedRelation, ExtractionPattern, RelationType};
use regex::{Captures, Regex};

/// A provision, with the act it belongs to when that is written after it.
const PROVISION: &str = r"(?i:articles?|art\.|sections?|sec\.|s\.|paragraphs?|para\.|chapter|part|schedule|regulation|clause|rule)\s+(?:(?i:no)\.?\s+)?\d+[A-Za-z]?(?:\.\d+)*(?:\([0-9A-Za-z]+\))*(?:\s+(?i:of)\s+(?:(?i:the)\s+)?[A-Z][A-Za-z0-9'-]*(?:\s+(?:of\s+)?[A-Z0-9][A-Za-z0-9'-]*)*)?";
/// "this Act", "this section".
const THIS: &str = r"(?i:this)\s+(?i:act|article|section|paragraph|chapter|part|regulation|provision|code|law|directive|schedule|clause|rule)\b";
/// An act named by its title.
const TITLED: &str = r"(?:[A-Z][A-Za-z'-]*\s+)+(?:Act|Code|Law|Regulation|Directive|Constitution|Treaty|Statute)(?:\s+\d{4})?\b";

/// Words that begin a sentence or clause and no title.
const LEAD_WORDS: &[&str] = &[
    "the",
    "a",
    "an",
    "if",
    "where",
    "when",
    "under",
    "in",
    "and",
    "but",
    "however",
    "nothing",
    "notwithstanding",
    "subject",
    "although",
    "unless",
    "see",
    "by",
];

/// Words that turn a statement into its opposite.
const NEGATIONS: &[&str] = &[
    "not", "never", "no", "nothing", "neither", "nor", "cannot", "without",
];

fn entity() -> String {
    format!("(?:{THIS}|{PROVISION}|{TITLED})")
}

/// The expressions that find entities around a match.
pub(super) struct Entities {
    any: Regex,
    another: Regex,
}

impl Entities {
    /// `None` only if the built-in expressions did not compile, which the
    /// tests of the module rule out.
    pub(super) fn new() -> Option<Self> {
        let entity = entity();
        Some(Self {
            any: Regex::new(&entity).ok()?,
            another: Regex::new(&format!(
                r"^(?:\s*,)?\s*(?:(?:and|or)\s+)?(?:the\s+)?(?P<more>{entity})"
            ))
            .ok()?,
        })
    }
}

/// The verbs of a relation: active forms, and the past participle of the
/// passive.
const VERBS: &[(&str, RelationType, f64, &str, Option<&str>)] = &[
    (
        "amend",
        RelationType::Amends,
        0.9,
        "amends|amended|amend",
        Some("amended"),
    ),
    (
        "repeal",
        RelationType::Repeals,
        0.95,
        "repeals|repealed|repeal",
        Some("repealed"),
    ),
    (
        "ref",
        RelationType::References,
        0.8,
        "refers to|refer to|references|pursuant to|in accordance with",
        None,
    ),
    (
        "depend",
        RelationType::DependsOn,
        0.8,
        "subject to|depends on|depend on|is dependent on",
        None,
    ),
    (
        "implement",
        RelationType::Implements,
        0.85,
        "implements|implement",
        Some("implemented"),
    ),
    (
        "conflict",
        RelationType::ConflictsWith,
        0.8,
        "conflicts with|conflict with",
        None,
    ),
    (
        "derive",
        RelationType::DerivedFrom,
        0.8,
        "is derived from|derives from|derive from",
        None,
    ),
];

/// The built-in patterns.
pub(super) fn patterns() -> Vec<ExtractionPattern> {
    let entity = entity();
    let adverbs = r"(?:(?i:hereby|also|further|expressly|shall|will|is|are|applies)\s+)*";
    let mut patterns = Vec::new();
    let mut add = |id: String, pattern: String, relation: &RelationType, confidence| {
        patterns.push(ExtractionPattern {
            id,
            pattern,
            relation_type: relation.clone(),
            confidence,
        });
    };
    for (id, relation, confidence, active, participle) in VERBS {
        add(
            format!("{id}-active"),
            format!(
                r"(?P<subject>{entity})\s*,?\s+{adverbs}(?i:{active})\s+(?:(?i:the)\s+)?(?P<object>{entity})"
            ),
            relation,
            *confidence,
        );
        if let Some(participle) = participle {
            add(
                format!("{id}-passive"),
                format!(
                    r"(?P<object>{entity})\s*,?\s+(?i:is|are|was|were|has been|have been|shall be|is to be)(?:\s+(?i:hereby|also|further|expressly))*\s+(?i:{participle})\s+(?i:by)\s+(?:(?i:the)\s+)?(?P<subject>{entity})"
                ),
                relation,
                *confidence,
            );
        }
        add(
            format!("{id}-bare"),
            format!(r"\b(?i:{active})\s+(?:(?i:the)\s+)?(?P<object>{entity})"),
            relation,
            *confidence,
        );
    }
    // "Section 2 is referred to in Article 5": Article 5 refers.
    add(
        "ref-passive".to_string(),
        format!(
            r"(?P<object>{entity})\s*,?\s+(?i:is|are|was|were|shall be)(?:\s+(?i:also|further|expressly))*\s+(?i:referred to in)\s+(?:(?i:the)\s+)?(?P<subject>{entity})"
        ),
        &RelationType::References,
        0.8,
    );
    // "persons referred to in Article 5"
    add(
        "ref-cited".to_string(),
        format!(r"\b(?P<cited>(?i:referred to in))\s+(?:(?i:the)\s+)?(?P<object>{entity})"),
        &RelationType::References,
        0.8,
    );
    // "Section 2 is hereby repealed": no agent, so the provision itself.
    for (id, participle, relation, confidence) in [
        ("amend", "amended", RelationType::Amends, 0.9),
        ("repeal", "repealed", RelationType::Repeals, 0.95),
    ] {
        add(
            format!("{id}-agentless"),
            format!(
                r"(?P<object>{entity})\s*,?\s+(?P<agentless>(?i:(?:is|are)\s+hereby|shall\s+be(?:\s+hereby)?))\s+(?i:{participle})\b"
            ),
            &relation,
            confidence,
        );
    }
    add(
        "define".to_string(),
        r#"["'“‘](?P<object>[^"'“”‘’]{1,80})["'”’]\s+(?i:means|shall mean|is defined as|has the meaning)\b"#
            .to_string(),
        &RelationType::Defines,
        0.85,
    );
    patterns
}

/// Without the words before a title that do not belong to it.
fn trimmed(mut name: &str) -> &str {
    while let Some((first, rest)) = name.split_once(char::is_whitespace) {
        if !LEAD_WORDS.contains(&first.to_lowercase().as_str()) {
            break;
        }
        name = rest.trim_start();
    }
    name
}

/// Whether one of the five words before the match, or one inside of it,
/// negates what follows.
fn is_negated(sentence: &str, start: usize, end: usize) -> bool {
    let negates = |words: &[&str]| {
        words.iter().enumerate().any(|(i, word)| {
            let word = word
                .trim_matches(|c: char| !c.is_alphanumeric())
                .to_lowercase();
            // "Regulation No 5" is a number.
            let numbering = word == "no"
                && words
                    .get(i + 1)
                    .is_some_and(|next| next.starts_with(|c: char| c.is_ascii_digit()));
            !numbering
                && (NEGATIONS.contains(&word.as_str())
                    || word.ends_with("n't")
                    || word.ends_with("n’t"))
        })
    };
    let before = &sentence[..start];
    // "without prejudice to" and the like stand before the previous comma.
    let clause = before.rsplit(',').next().unwrap_or(before);
    let clause: Vec<&str> = clause.split_whitespace().collect();
    let inside: Vec<&str> = sentence[start..end].split_whitespace().collect();
    negates(&clause[clause.len().saturating_sub(5)..]) || negates(&inside)
}

/// The subjects and objects a match of a built-in pattern stands for.
pub(super) fn ends(
    sentence: &str,
    captures: &Captures<'_>,
    relation: &RelationType,
    so_far: &[ExtractedRelation],
    provision: &str,
    entities: Option<&Entities>,
) -> Vec<(String, String)> {
    let (Some(whole), Some(object), Some(entities)) =
        (captures.get(0), captures.name("object"), entities)
    else {
        return Vec::new();
    };
    if is_negated(sentence, whole.start(), whole.end()) {
        return Vec::new();
    }
    let before = &sentence[..whole.start()];
    if captures.name("agentless").is_some() {
        let lower = sentence.to_lowercase();
        let conditional = ["if ", "where ", "when ", "unless "]
            .iter()
            .any(|word| lower.starts_with(word));
        // "... repealed by the Minister" names an agent that is not known.
        let by = sentence[whole.end()..].trim_start().starts_with("by ");
        if conditional || by {
            return Vec::new();
        }
        return vec![(provision.to_string(), trimmed(object.as_str()).to_string())];
    }
    // "Section 2 referred to in Article 5" leaves open who refers.
    if captures.name("cited").is_some() {
        return if entities.any.is_match(before) {
            Vec::new()
        } else {
            vec![(provision.to_string(), trimmed(object.as_str()).to_string())]
        };
    }
    let subject = match captures.name("subject") {
        Some(subject) => Some(trimmed(subject.as_str()).to_string()),
        None => unnamed_subject(
            &sentence[..whole.start()],
            relation,
            so_far,
            provision,
            entities,
        ),
    };
    let Some(subject) = subject else {
        return Vec::new();
    };
    if *relation == RelationType::Defines {
        return vec![(subject, object.as_str().to_string())];
    }
    let mut objects = vec![trimmed(object.as_str())];
    // "repeals Section 1, Section 2 and Section 3"
    if object.end() == whole.end() {
        let mut rest = &sentence[whole.end()..];
        while let Some(more) = entities.another.captures(rest).and_then(|c| c.name("more")) {
            let after = &rest[more.end()..];
            if begins_a_clause(after) {
                break;
            }
            objects.push(trimmed(more.as_str()));
            rest = after;
        }
    }
    objects
        .into_iter()
        .filter(|object| *object != subject)
        .map(|object| (subject.clone(), object.to_string()))
        .collect()
}

/// Whether an entity before this text is the subject of a clause of its own.
fn begins_a_clause(after: &str) -> bool {
    let word = after.split_whitespace().next().unwrap_or_default();
    matches!(
        word,
        "is" | "are" | "was" | "were" | "shall" | "will" | "does" | "do" | "has" | "have" | "may"
    ) || VERBS
        .iter()
        .flat_map(|verb| verb.3.split('|'))
        .any(|verb| verb.split(' ').next() == Some(word))
}

/// The subject of a match that names none itself.
fn unnamed_subject(
    before: &str,
    relation: &RelationType,
    so_far: &[ExtractedRelation],
    provision: &str,
    entities: &Entities,
) -> Option<String> {
    let before = before.trim_end();
    // "Article 5 amends Section 2 and repeals Section 3"
    if before.ends_with(" and") {
        return so_far.last().map(|r| r.subject.clone());
    }
    let mut named = entities.any.find_iter(before);
    match (named.next(), named.next()) {
        (None, _) => {
            let changes = matches!(
                relation,
                RelationType::Amends | RelationType::Repeals | RelationType::Implements
            );
            // Who changes something has to be told apart from an unknown
            // one: "The Minister repeals ...".
            let lead = before.is_empty()
                || before.ends_with(',')
                || before.to_lowercase().ends_with("hereby");
            (!changes || lead).then(|| provision.to_string())
        }
        // A single provision before the verb is its subject, unless it is
        // only set apart, as in "Under Article 1, ...".
        (Some(only), None) => {
            let subject = trimmed(only.as_str()).to_string();
            let apart = before[only.end()..].contains(',');
            let changes = matches!(
                relation,
                RelationType::Amends | RelationType::Repeals | RelationType::Implements
            );
            (!apart && !changes).then_some(subject)
        }
        _ => None,
    }
}
