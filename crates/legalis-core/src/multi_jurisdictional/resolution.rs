//! The steps of conflict resolution: lex superior, lex specialis, lex
//! posterior.
//!
//! The canons are applied in this order, each to the candidates the
//! previous one left:
//!
//! 1. **Lex superior.** The candidates of the highest rank of the
//!    resolver's [`PrecedenceTable`](super::PrecedenceTable) remain. A
//!    candidate without a registered level is not ranked and cannot win.
//! 2. **Lex specialis.** Statute `A` is *more specific* than `B` when
//!    wherever `A`'s preconditions hold and its exceptions do not, `B`'s do
//!    too and not conversely (comparing preconditions and exceptions only;
//!    a later or shorter period of validity does not make a statute more
//!    specific; decided exactly by [`crate::quantum::entailment`]). If one candidate is more specific
//!    than every other, it wins.
//! 3. **Lex posterior.** The candidate with the latest date of enactment
//!    wins: its effective date, or the date of its enactment timestamp if
//!    it has no effective date. If any candidate has no date, or the latest
//!    date is shared, nothing is decided. Version numbers are not dates and
//!    are not consulted.
//!
//! When no canon decides, the result is
//! [`ConflictError::Unresolved`](super::ConflictError::Unresolved).

use crate::Statute;
use chrono::NaiveDate;

/// The date a statute is taken to have been enacted for lex posterior.
pub(crate) fn enactment_date(statute: &Statute) -> Option<NaiveDate> {
    statute
        .temporal_validity
        .effective_date
        .or_else(|| statute.temporal_validity.enacted_at.map(|t| t.date_naive()))
}
