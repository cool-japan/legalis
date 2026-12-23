//! Statute retrieval behind [`SimpleLegalChatbot`]'s answers.
//!
//! The chatbot answers from the statutes it was given
//! ([`SimpleLegalChatbot::add_statute`]) and from nothing else: each
//! statute is indexed as one document (its id, title, jurisdiction, effect
//! and conditions in words) and the query is ranked against them with
//! Okapi BM25 ([`crate::text::ranking::Bm25Index`]). The answer cites the
//! best-matching statutes with their effects and conditions. The
//! recognised intent narrows the citations to the statutes it is about
//! (rights: grants and revocations; obligations: obligations and
//! prohibitions) when any of those match. With no statutes loaded, or none
//! matching, the answer says so instead of inventing one.

use super::{LegalIntent, SimpleLegalChatbot};
use crate::text::ranking::Bm25Index;
use crate::text::tokenize::WordTokenizer;
use crate::{EffectType, Statute};

/// At most this many statutes are cited in one answer.
pub const MAX_CITATIONS: usize = 3;

/// The text a statute is indexed under.
pub(crate) fn statute_document(statute: &Statute) -> String {
    let mut text = format!(
        "{} {} {:?} {}",
        statute.id.replace(['-', '_', '.'], " "),
        statute.title,
        statute.effect.effect_type,
        statute.effect.description
    );
    if let Some(j) = &statute.jurisdiction {
        text.push(' ');
        text.push_str(j);
    }
    for condition in &statute.preconditions {
        text.push(' ');
        text.push_str(&condition.to_string().replace('_', " "));
    }
    text
}

fn intent_matches(intent: &LegalIntent, effect: &EffectType) -> bool {
    match intent {
        LegalIntent::QueryRights => matches!(effect, EffectType::Grant | EffectType::Revoke),
        LegalIntent::QueryObligations => {
            matches!(effect, EffectType::Obligation | EffectType::Prohibition)
        }
        _ => true,
    }
}

fn describe(statute: &Statute) -> String {
    let conditions = if statute.preconditions.is_empty() {
        "applies without conditions".to_string()
    } else {
        format!(
            "applies when {}",
            statute
                .preconditions
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(" and ")
        )
    };
    let exceptions = if statute.exceptions.is_empty() {
        String::new()
    } else {
        format!(
            "; except {}",
            statute
                .exceptions
                .iter()
                .map(|x| format!("{} ({})", x.description, x.condition))
                .collect::<Vec<_>>()
                .join(", ")
        )
    };
    format!(
        "[{}] {}: {:?}: {}; {}{}",
        statute.id,
        statute.title,
        statute.effect.effect_type,
        statute.effect.description,
        conditions,
        exceptions
    )
}

impl SimpleLegalChatbot {
    /// Adds a statute the chatbot answers from.
    pub fn add_statute(&mut self, statute: Statute) {
        self.statutes.push(statute);
    }

    /// Adds statutes (builder style).
    #[must_use]
    pub fn with_statutes(mut self, statutes: impl IntoIterator<Item = Statute>) -> Self {
        self.statutes.extend(statutes);
        self
    }

    /// The statutes the chatbot answers from.
    pub fn statutes(&self) -> &[Statute] {
        &self.statutes
    }

    /// The statutes that answer `query`, best first (at most
    /// [`MAX_CITATIONS`]), narrowed to the intent's statutes when any of
    /// those match.
    pub fn relevant_statutes(&self, query: &str, intent: &LegalIntent) -> Vec<&Statute> {
        let mut index = Bm25Index::new(WordTokenizer::default());
        for (i, statute) in self.statutes.iter().enumerate() {
            index.add_document(i.to_string(), &statute_document(statute));
        }
        let ranked: Vec<&Statute> = index
            .search(query, self.statutes.len())
            .into_iter()
            .filter(|r| r.score > 0.0)
            .filter_map(|r| r.id.parse::<usize>().ok())
            .filter_map(|i| self.statutes.get(i))
            .collect();
        let narrowed: Vec<&Statute> = ranked
            .iter()
            .copied()
            .filter(|s| intent_matches(intent, &s.effect.effect_type))
            .collect();
        let chosen = if narrowed.is_empty() {
            ranked
        } else {
            narrowed
        };
        chosen.into_iter().take(MAX_CITATIONS).collect()
    }

    pub(super) fn answer(&self, query: &str, intent: &LegalIntent) -> String {
        if self.statutes.is_empty() {
            return "No statutes are loaded, so I cannot answer from the law. \
                    Load statutes with SimpleLegalChatbot::add_statute."
                .to_string();
        }
        let cited = self.relevant_statutes(query, intent);
        if cited.is_empty() {
            return format!(
                "None of the {} loaded statutes matches your question.",
                self.statutes.len()
            );
        }
        let lead = match intent {
            LegalIntent::QueryRights => "Statutes on your rights",
            LegalIntent::QueryObligations => "Statutes on your obligations",
            LegalIntent::CheckCompliance => {
                "Statutes to check compliance against (compliance depends on your facts)"
            }
            LegalIntent::RequestAdvice => {
                "General information only, not legal advice; the statutes that match"
            }
            LegalIntent::GeneralInfo | LegalIntent::Unknown => "Statutes that match your question",
        };
        let mut out = format!("{lead}:");
        for statute in cited {
            out.push_str("\n- ");
            out.push_str(&describe(statute));
        }
        out
    }
}
