//! A precedent together with the reasons a court gave for how it applied
//! it.
//!
//! [`Precedent`] keeps the four public fields it had in 0.1.6, so code that
//! builds one with a struct literal still compiles. The reasons (the
//! factors that distinguish the cases, the modifications of a followed
//! rule) travel next to it in [`RecordedPrecedent`], and
//! [`CaseDatabase::add_recorded_precedent`] stores them with the
//! precedent.

use super::{Case, CaseDatabase, Precedent, PrecedentApplication, PrecedentWeight};

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

#[cfg(feature = "schema")]
use schemars::JsonSchema;

/// Why a precedent was applied the way it was.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct PrecedentReasons {
    /// Material differences that distinguish the cases
    /// ([`Precedent::distinguish_recorded`]); empty otherwise.
    #[cfg_attr(feature = "serde", serde(default))]
    pub distinguishing_factors: Vec<String>,
    /// Modifications or clarifications of the precedent's rule
    /// ([`Precedent::follow_recorded`] with `Some(..)`); empty otherwise.
    #[cfg_attr(feature = "serde", serde(default))]
    pub modifications: Vec<String>,
}

/// A precedent relationship and the reasons recorded for it.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct RecordedPrecedent {
    /// The relationship.
    pub precedent: Precedent,
    /// Its reasons.
    pub reasons: PrecedentReasons,
}

impl Precedent {
    /// The current case is distinguished from the precedent: the
    /// relationship (application `Distinguished`, weight `Persuasive`) and
    /// the factors that make the cases differ materially.
    #[must_use]
    pub fn distinguish_recorded(
        precedent_case: &Case,
        current_case: &Case,
        distinguishing_factors: Vec<String>,
    ) -> RecordedPrecedent {
        RecordedPrecedent {
            precedent: Self {
                case_id: precedent_case.id,
                target_case_id: current_case.id,
                weight: PrecedentWeight::Persuasive,
                application: PrecedentApplication::Distinguished,
            },
            reasons: PrecedentReasons {
                distinguishing_factors,
                modifications: Vec::new(),
            },
        }
    }

    /// The current case follows the precedent's ratio decidendi: the
    /// relationship and the modifications, if any.
    ///
    /// The weight follows the court hierarchy (`Binding` from a higher
    /// court, `StronglyPersuasive` from the same court, `Persuasive`
    /// otherwise); the application is `Limited` when modifications are
    /// given and `Followed` otherwise.
    #[must_use]
    pub fn follow_recorded(
        precedent_case: &Case,
        current_case: &Case,
        modifications: Option<Vec<String>>,
    ) -> RecordedPrecedent {
        let weight = if precedent_case.court.level() > current_case.court.level() {
            PrecedentWeight::Binding
        } else if precedent_case.court == current_case.court {
            PrecedentWeight::StronglyPersuasive
        } else {
            PrecedentWeight::Persuasive
        };
        let application = if modifications.is_some() {
            PrecedentApplication::Limited
        } else {
            PrecedentApplication::Followed
        };
        RecordedPrecedent {
            precedent: Self {
                case_id: precedent_case.id,
                target_case_id: current_case.id,
                weight,
                application,
            },
            reasons: PrecedentReasons {
                distinguishing_factors: Vec::new(),
                modifications: modifications.unwrap_or_default(),
            },
        }
    }
}

impl CaseDatabase {
    /// Adds a precedent relationship with its reasons.
    pub fn add_recorded_precedent(&mut self, recorded: RecordedPrecedent) {
        // Precedents added before without reasons get empty ones, so that
        // index i of both lists belongs to the same precedent.
        let index = self.precedents.len();
        self.precedent_reasons
            .resize_with(index, PrecedentReasons::default);
        self.precedents.push(recorded.precedent);
        self.precedent_reasons.push(recorded.reasons);
    }

    /// Every precedent with its reasons (empty reasons for precedents added
    /// with [`CaseDatabase::add_precedent`] or read from a 0.1.6 document).
    pub fn recorded_precedents(&self) -> impl Iterator<Item = (&Precedent, &PrecedentReasons)> {
        static NONE: PrecedentReasons = PrecedentReasons {
            distinguishing_factors: Vec::new(),
            modifications: Vec::new(),
        };
        self.precedents
            .iter()
            .enumerate()
            .map(|(i, p)| (p, self.precedent_reasons.get(i).unwrap_or(&NONE)))
    }
}
