//! Seasonal patterns in when statutes change.

use super::TimestampedDiff;
use crate::service_error::{ServiceError, ServiceResult};
use crate::special::gamma_q;
use chrono::Datelike;
use serde::{Deserialize, Serialize};

/// Fewest months that two annual cycles need.
const MIN_MONTHS: usize = 24;
/// Longest span that is analysed (1000 years).
const MAX_MONTHS: usize = 12_000;

/// How changes are spread over the calendar.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct SeasonalityReport {
    /// Months from the first to the last event, both included.
    pub months: usize,
    /// Diffs with at least one change.
    pub events: usize,
    /// Events by calendar month, January first.
    pub by_month: [usize; 12],
    /// Events by quarter.
    pub by_quarter: [usize; 4],
    /// Pearson's statistic of `by_month` against a spread proportional to how
    /// often each calendar month occurs in the span.
    pub chi_square: f64,
    /// Probability of a statistic this large when events fall evenly (11
    /// degrees of freedom).
    pub p_value: f64,
    /// Whether every calendar month expects at least five events, so that the
    /// p-value can be relied on.
    pub expected_counts_sufficient: bool,
    /// Autocorrelation of the monthly event counts, from lag 1 to half the
    /// span.
    pub autocorrelation: Vec<f64>,
    /// The lag (at least 2) of the largest local maximum of the
    /// autocorrelation above `2 / sqrt(months)`, if there is one.
    pub period_months: Option<usize>,
}

/// Looks for a season in the changes: the spread over calendar months with a
/// chi-square test against evenness, and the period of the monthly series by
/// its autocorrelation. Each diff with changes is one event; months without
/// events count as zero.
///
/// ```
/// use chrono::{TimeZone, Utc};
/// use legalis_core::{Effect, EffectType, Statute};
/// use legalis_diff::{diff, timeseries::{TimestampedDiff, analyze_seasonality}};
///
/// let old = Statute::new("law", "Old", Effect::new(EffectType::Grant, "x"));
/// let new = Statute::new("law", "New", Effect::new(EffectType::Grant, "x"));
/// let change = diff(&old, &new)?;
/// // Every January for three years.
/// let history: Vec<_> = (2020..2023)
///     .filter_map(|year| Utc.with_ymd_and_hms(year, 1, 15, 0, 0, 0).single())
///     .map(|at| TimestampedDiff::with_timestamp(change.clone(), at))
///     .collect();
/// let report = analyze_seasonality(&history)?;
/// assert_eq!(report.period_months, Some(12));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Errors
///
/// [`ServiceError::InvalidInput`] when the events span fewer than 24 months
/// (two annual cycles) or more than 1000 years.
pub fn analyze_seasonality(diffs: &[TimestampedDiff]) -> ServiceResult<SeasonalityReport> {
    let index =
        |d: &TimestampedDiff| i64::from(d.timestamp.year()) * 12 + i64::from(d.timestamp.month0());
    let events: Vec<i64> = diffs
        .iter()
        .filter(|d| !d.diff.changes.is_empty())
        .map(index)
        .collect();
    let (Some(&first), Some(&last)) = (events.iter().min(), events.iter().max()) else {
        return Err(ServiceError::invalid("insufficient data: no changes"));
    };
    let months = usize::try_from(last - first + 1).unwrap_or(usize::MAX);
    if !(MIN_MONTHS..=MAX_MONTHS).contains(&months) {
        return Err(ServiceError::invalid(format!(
            "insufficient data: the events span {months} months, {MIN_MONTHS} to {MAX_MONTHS} \
             are needed"
        )));
    }
    let mut series = vec![0.0_f64; months];
    let mut by_month = [0usize; 12];
    for &event in &events {
        series[usize::try_from(event - first).unwrap_or(0)] += 1.0;
        by_month[usize::try_from(event.rem_euclid(12)).unwrap_or(0)] += 1;
    }
    let mut coverage = [0usize; 12];
    for month in first..=last {
        coverage[usize::try_from(month.rem_euclid(12)).unwrap_or(0)] += 1;
    }
    let total = events.len() as f64;
    let (mut chi_square, mut sufficient) = (0.0, true);
    for (observed, covered) in by_month.iter().zip(coverage) {
        let expected = total * covered as f64 / months as f64;
        chi_square += (*observed as f64 - expected).powi(2) / expected;
        sufficient &= expected >= 5.0;
    }
    let mut by_quarter = [0usize; 4];
    for (month, count) in by_month.iter().enumerate() {
        by_quarter[month / 3] += count;
    }

    let mean = total / months as f64;
    let spread: f64 = series.iter().map(|x| (x - mean).powi(2)).sum();
    let autocorrelation: Vec<f64> = (1..=months / 2)
        .map(|lag| {
            if spread == 0.0 {
                return 0.0;
            }
            let shared: f64 = series
                .iter()
                .zip(&series[lag..])
                .map(|(a, b)| (a - mean) * (b - mean))
                .sum();
            shared / spread
        })
        .collect();
    let floor = 2.0 / (months as f64).sqrt();
    let period_months = (1..autocorrelation.len())
        .filter(|&i| {
            let value = autocorrelation[i];
            value > floor
                && value > autocorrelation[i - 1]
                && autocorrelation.get(i + 1).is_none_or(|next| value >= *next)
        })
        .max_by(|&a, &b| autocorrelation[a].total_cmp(&autocorrelation[b]))
        .map(|i| i + 1);

    Ok(SeasonalityReport {
        months,
        events: events.len(),
        by_month,
        by_quarter,
        chi_square,
        p_value: gamma_q(5.5, chi_square / 2.0),
        expected_counts_sufficient: sufficient,
        autocorrelation,
        period_months,
    })
}
