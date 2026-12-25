//! Trend forecasting for decision and compliance patterns.
//!
//! This module provides time-series forecasting capabilities to predict
//! future trends in decision-making, compliance metrics, and audit patterns.

use crate::stats::{chi_square_sf, linear_fit};
use crate::{AuditError, AuditRecord, AuditResult};
use chrono::{DateTime, Datelike, Duration, NaiveDate, NaiveTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Configuration for trend forecasting.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ForecastConfig {
    /// Historical lookback period in days
    pub lookback_days: i64,
    /// Forecast horizon in days
    pub forecast_days: i64,
    /// Confidence interval (e.g., 0.95 for 95%)
    pub confidence_interval: f64,
    /// Enable seasonal decomposition
    pub enable_seasonal: bool,
    /// Seasonal period in days. Only the weekly season (7) is modelled; any
    /// other value turns seasonality off
    pub seasonal_period: i64,
}

impl Default for ForecastConfig {
    fn default() -> Self {
        Self {
            lookback_days: 90,
            forecast_days: 30,
            confidence_interval: 0.95,
            enable_seasonal: true,
            seasonal_period: 7,
        }
    }
}

/// Trend forecast result.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrendForecast {
    /// Metric being forecasted
    pub metric_name: String,
    /// Forecast data points
    pub forecast_points: Vec<ForecastPoint>,
    /// Detected trend direction
    pub trend_direction: TrendDirection,
    /// Trend strength (0.0-1.0)
    pub trend_strength: f64,
    /// Seasonal pattern detected
    pub seasonal_pattern: Option<SeasonalPattern>,
    /// R-squared of the fitted model (line plus seasonal offsets) on the
    /// history; 1 for a history the model reproduces exactly
    pub accuracy: f64,
    /// Generated at
    pub generated_at: DateTime<Utc>,
}

/// Individual forecast point.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ForecastPoint {
    /// Point in time
    pub timestamp: DateTime<Utc>,
    /// Forecasted value
    pub value: f64,
    /// Lower bound of the prediction interval
    pub lower_bound: f64,
    /// Upper bound of confidence interval
    pub upper_bound: f64,
    /// Nominal level (normal approximation, which understates the width for
    /// short histories) of the prediction interval
    /// ([`ForecastConfig::confidence_interval`]); the growing uncertainty of
    /// later points shows in the width of the interval
    pub confidence: f64,
}

/// Trend direction.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum TrendDirection {
    Increasing,
    Decreasing,
    Stable,
    Cyclical,
}

/// Seasonal pattern information.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SeasonalPattern {
    /// Period length in days
    pub period_days: i64,
    /// Peak times
    pub peak_times: Vec<String>,
    /// Seasonal strength (0.0-1.0)
    pub strength: f64,
}

/// Metric to forecast.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum ForecastMetric {
    /// Total decision volume
    Volume,
    /// Override rate
    OverrideRate,
    /// Discretionary rate
    DiscretionaryRate,
    /// Void rate
    VoidRate,
    /// Specific statute usage
    StatuteUsage(String),
    /// A metric of yours, by name: its values come from the function given to
    /// [`TrendForecaster::forecast_custom`]
    Custom(String),
}

/// Trend forecaster.
pub struct TrendForecaster {
    config: ForecastConfig,
}

impl TrendForecaster {
    /// Creates a new trend forecaster with default configuration.
    pub fn new() -> Self {
        Self::with_config(ForecastConfig::default())
    }

    /// Creates a new trend forecaster with custom configuration.
    pub fn with_config(config: ForecastConfig) -> Self {
        Self { config }
    }

    /// Forecasts a specific metric.
    ///
    /// The records of the last [`ForecastConfig::lookback_days`] days are
    /// reduced to one value per day; a straight line is fitted to them by
    /// least squares, with a mean offset per phase of the season when one is
    /// detected.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] with fewer than three days of data, and a
    /// not-configured error for [`ForecastMetric::Custom`], whose values only
    /// [`TrendForecaster::forecast_custom`] knows.
    pub fn forecast(
        &self,
        records: &[AuditRecord],
        metric: ForecastMetric,
    ) -> AuditResult<TrendForecast> {
        type DayValue = Box<dyn Fn(&[&AuditRecord]) -> f64>;
        let share = |matches: fn(&crate::DecisionResult) -> bool| -> DayValue {
            Box::new(move |day| {
                day.iter().filter(|r| matches(&r.result)).count() as f64 / day.len() as f64
            })
        };
        let (name, kind, value): (String, Kind, DayValue) = match metric {
            ForecastMetric::Volume => (
                "Decision Volume".to_string(),
                Kind::Count,
                Box::new(|day| day.len() as f64),
            ),
            ForecastMetric::OverrideRate => (
                "Override Rate".to_string(),
                Kind::Rate,
                share(|r| matches!(r, crate::DecisionResult::Overridden { .. })),
            ),
            ForecastMetric::DiscretionaryRate => (
                "Discretionary Rate".to_string(),
                Kind::Rate,
                share(|r| matches!(r, crate::DecisionResult::RequiresDiscretion { .. })),
            ),
            ForecastMetric::VoidRate => (
                "Void Rate".to_string(),
                Kind::Rate,
                share(|r| matches!(r, crate::DecisionResult::Void { .. })),
            ),
            ForecastMetric::StatuteUsage(statute) => (
                format!("Statute {} Usage", statute),
                Kind::Count,
                Box::new(move |day| day.iter().filter(|r| r.statute_id == statute).count() as f64),
            ),
            ForecastMetric::Custom(name) => {
                return Err(AuditError::not_configured(format!(
                    "custom forecast metric '{name}' (use TrendForecaster::forecast_custom)"
                )));
            }
        };
        self.forecast_series(records, name, kind, value)
    }

    /// Forecasts a metric of your own: `value` turns the records of one day
    /// into that day's figure. Days without records are left out.
    ///
    /// # Errors
    ///
    /// As [`TrendForecaster::forecast`], and [`AuditError::InvalidRecord`]
    /// when `value` returns a number that is not finite.
    pub fn forecast_custom(
        &self,
        records: &[AuditRecord],
        name: impl Into<String>,
        value: impl Fn(&[&AuditRecord]) -> f64,
    ) -> AuditResult<TrendForecast> {
        self.forecast_series(records, name.into(), Kind::Any, value)
    }

    fn forecast_series(
        &self,
        records: &[AuditRecord],
        metric_name: String,
        kind: Kind,
        value: impl Fn(&[&AuditRecord]) -> f64,
    ) -> AuditResult<TrendForecast> {
        if records.is_empty() {
            return Err(AuditError::InvalidRecord(
                "Cannot forecast from empty dataset".to_string(),
            ));
        }

        let time_series = self.extract_time_series(records, kind, value)?;
        let (trend_direction, trend_strength) = self.detect_trend(&time_series);
        let seasonal_pattern = if self.config.enable_seasonal {
            self.detect_seasonality(&time_series)
        } else {
            None
        };
        let Some(model) = Model::fit(
            &time_series,
            seasonal_pattern
                .as_ref()
                .and_then(|_| usize::try_from(self.config.seasonal_period).ok()),
        ) else {
            return Err(AuditError::InvalidRecord(
                "Insufficient data for forecasting: at least three days are needed".to_string(),
            ));
        };
        let forecast_points = self.generate_forecast(&model, kind)?;

        Ok(TrendForecast {
            metric_name,
            forecast_points,
            trend_direction,
            trend_strength,
            seasonal_pattern,
            accuracy: model.r_squared,
            generated_at: Utc::now(),
        })
    }

    /// Forecasts multiple metrics simultaneously. A metric without enough
    /// data is left out with a warning; a custom metric is an error, as in
    /// [`TrendForecaster::forecast`].
    pub fn forecast_multiple(
        &self,
        records: &[AuditRecord],
        metrics: Vec<ForecastMetric>,
    ) -> AuditResult<Vec<TrendForecast>> {
        let mut forecasts = Vec::new();

        for metric in metrics {
            match self.forecast(records, metric) {
                Ok(forecast) => forecasts.push(forecast),
                // A custom metric cannot be forecast here at all: say so.
                Err(e) if e.is_not_configured() => return Err(e),
                Err(e) => {
                    tracing::warn!("Failed to forecast metric: {}", e);
                }
            }
        }

        Ok(forecasts)
    }

    /// One value per day of the lookback period.
    fn extract_time_series(
        &self,
        records: &[AuditRecord],
        kind: Kind,
        value: impl Fn(&[&AuditRecord]) -> f64,
    ) -> AuditResult<Vec<(DateTime<Utc>, f64)>> {
        let cutoff = Utc::now() - Duration::days(self.config.lookback_days);
        let mut daily: BTreeMap<NaiveDate, Vec<&AuditRecord>> = BTreeMap::new();
        for record in records.iter().filter(|r| r.timestamp >= cutoff) {
            daily
                .entry(record.timestamp.date_naive())
                .or_default()
                .push(record);
        }
        // A day on which nothing happened counts 0.
        if matches!(kind, Kind::Count)
            && let (Some(&first), Some(&last)) = (daily.keys().next(), daily.keys().next_back())
        {
            for day in first.iter_days().take_while(|d| *d <= last) {
                daily.entry(day).or_default();
            }
        }

        daily
            .into_iter()
            .map(|(day, day_records)| {
                let figure = value(&day_records);
                if !figure.is_finite() {
                    return Err(AuditError::InvalidRecord(format!(
                        "the metric has no finite value on {day}"
                    )));
                }
                Ok((day.and_time(NaiveTime::MIN).and_utc(), figure))
            })
            .collect()
    }

    /// Detects trend in time series using linear regression.
    fn detect_trend(&self, time_series: &[(DateTime<Utc>, f64)]) -> (TrendDirection, f64) {
        if time_series.len() < 2 {
            return (TrendDirection::Stable, 0.0);
        }

        let Some(fit) = linear_fit(&by_day(time_series)) else {
            return (TrendDirection::Stable, 0.0);
        };
        let slope = fit.slope;
        let avg_value = time_series.iter().map(|(_, v)| v).sum::<f64>() / time_series.len() as f64;

        // Determine direction and strength
        let strength = if avg_value > 0.0 {
            (slope.abs() / avg_value).min(1.0)
        } else {
            0.0
        };

        let direction = if slope > 0.01 {
            TrendDirection::Increasing
        } else if slope < -0.01 {
            TrendDirection::Decreasing
        } else {
            TrendDirection::Stable
        };

        (direction, strength)
    }

    /// Detects seasonal patterns.
    fn detect_seasonality(&self, time_series: &[(DateTime<Utc>, f64)]) -> Option<SeasonalPattern> {
        // The phases are named after the days of the week.
        if self.config.seasonal_period != 7 || time_series.len() < 14 {
            return None;
        }

        // Group by day of week
        let mut day_averages = [0.0; 7];
        let mut day_counts = [0; 7];

        for (date, value) in time_series {
            let day = date.weekday().num_days_from_monday() as usize;
            day_averages[day] += value;
            day_counts[day] += 1;
        }

        for i in 0..7 {
            if day_counts[i] > 0 {
                day_averages[i] /= day_counts[i] as f64;
            }
        }

        // Find peaks
        let max_avg = day_averages
            .iter()
            .cloned()
            .fold(f64::NEG_INFINITY, f64::max);
        let min_avg = day_averages.iter().cloned().fold(f64::INFINITY, f64::min);

        if max_avg == 0.0 || (max_avg - min_avg).abs() < 0.1 {
            return None;
        }

        let strength = (max_avg - min_avg) / max_avg;

        let peak_times: Vec<String> = day_averages
            .iter()
            .enumerate()
            .filter(|&(_, &avg)| avg >= max_avg * 0.9)
            .map(|(i, _)| {
                match i {
                    0 => "Monday",
                    1 => "Tuesday",
                    2 => "Wednesday",
                    3 => "Thursday",
                    4 => "Friday",
                    5 => "Saturday",
                    6 => "Sunday",
                    _ => "Unknown",
                }
                .to_string()
            })
            .collect();

        Some(SeasonalPattern {
            period_days: self.config.seasonal_period,
            peak_times,
            strength,
        })
    }

    /// The model's values for the days after the history, with the
    /// prediction interval of the least-squares line.
    fn generate_forecast(&self, model: &Model, kind: Kind) -> AuditResult<Vec<ForecastPoint>> {
        let level = self.config.confidence_interval;
        if !(level > 0.0 && level < 1.0) {
            return Err(AuditError::InvalidRecord(format!(
                "the confidence interval must be between 0 and 1, not {level}"
            )));
        }
        let z = normal_two_sided(level);
        Ok((1..=self.config.forecast_days)
            .map(|i| {
                let timestamp = model.last_day + Duration::days(i);
                let x = model.last_x + i as f64;
                let value = model.value(timestamp, x);
                let margin = z
                    * model.residual_std_dev
                    * (1.0 + 1.0 / model.points + (x - model.mean_x).powi(2) / model.spread_x)
                        .sqrt();
                ForecastPoint {
                    timestamp,
                    value: kind.limit(value),
                    lower_bound: kind.limit(value - margin),
                    upper_bound: kind.limit(value + margin),
                    confidence: level,
                }
            })
            .collect())
    }

    /// Returns the configuration.
    pub fn config(&self) -> &ForecastConfig {
        &self.config
    }
}

/// What values a metric can take.
#[derive(Debug, Clone, Copy)]
enum Kind {
    /// Not negative; a day without records is 0.
    Count,
    /// Between 0 and 1.
    Rate,
    /// Anything finite.
    Any,
}

impl Kind {
    fn limit(self, value: f64) -> f64 {
        match self {
            Kind::Count => value.max(0.0),
            Kind::Rate => value.clamp(0.0, 1.0),
            Kind::Any => value,
        }
    }
}

/// The series with the day offset from its first day as x.
fn by_day(series: &[(DateTime<Utc>, f64)]) -> Vec<(f64, f64)> {
    let Some(&(first, _)) = series.first() else {
        return Vec::new();
    };
    series
        .iter()
        .map(|&(day, v)| ((day - first).num_seconds() as f64 / 86_400.0, v))
        .collect()
}

/// `z` with `P(|Z| <= z) = level` for a standard normal `Z`, by bisection
/// (`P(|Z| > z)` is the chi-square tail of `z^2` with one degree of freedom).
fn normal_two_sided(level: f64) -> f64 {
    let (mut low, mut high) = (0.0f64, 40.0f64);
    for _ in 0..100 {
        let mid = (low + high) / 2.0;
        if chi_square_sf(mid * mid, 1) > 1.0 - level {
            low = mid;
        } else {
            high = mid;
        }
    }
    (low + high) / 2.0
}

/// A least-squares line with a mean residual per weekday.
struct Model {
    slope: f64,
    intercept: f64,
    offsets: Option<[f64; 7]>,
    residual_std_dev: f64,
    r_squared: f64,
    points: f64,
    mean_x: f64,
    spread_x: f64,
    last_x: f64,
    last_day: DateTime<Utc>,
}

impl Model {
    /// `None` for fewer than three days: a line through two points leaves
    /// nothing to estimate its uncertainty from.
    fn fit(series: &[(DateTime<Utc>, f64)], season: Option<usize>) -> Option<Self> {
        let xy = by_day(series);
        if xy.len() < 3 {
            return None;
        }
        let line = linear_fit(&xy)?;
        let n = xy.len() as f64;
        let residual = |i: usize| xy[i].1 - (line.intercept + line.slope * xy[i].0);
        let offsets = (season == Some(7)).then(|| {
            let mut sums = [0.0; 7];
            let mut counts = [0u32; 7];
            for (i, (day, _)) in series.iter().enumerate() {
                let weekday = day.weekday().num_days_from_monday() as usize;
                sums[weekday] += residual(i);
                counts[weekday] += 1;
            }
            std::array::from_fn(|d| sums[d] / f64::from(counts[d].max(1)))
        });
        let mean_y = xy.iter().map(|p| p.1).sum::<f64>() / n;
        let mean_x = xy.iter().map(|p| p.0).sum::<f64>() / n;
        let spread_x = xy.iter().map(|p| (p.0 - mean_x).powi(2)).sum::<f64>();
        let total = xy.iter().map(|p| (p.1 - mean_y).powi(2)).sum::<f64>();
        let unexplained = series
            .iter()
            .enumerate()
            .map(|(i, (day, _))| {
                let offset = offsets.map_or(0.0, |o: [f64; 7]| {
                    o[day.weekday().num_days_from_monday() as usize]
                });
                (residual(i) - offset).powi(2)
            })
            .sum::<f64>();
        let parameters = 2.0 + if offsets.is_some() { 6.0 } else { 0.0 };
        Some(Self {
            slope: line.slope,
            intercept: line.intercept,
            offsets,
            residual_std_dev: (unexplained / (n - parameters).max(1.0)).sqrt(),
            r_squared: if total == 0.0 {
                1.0
            } else {
                (1.0 - unexplained / total).clamp(0.0, 1.0)
            },
            points: n,
            mean_x,
            spread_x,
            last_x: xy.last()?.0,
            last_day: series.last()?.0,
        })
    }

    fn value(&self, day: DateTime<Utc>, x: f64) -> f64 {
        let offset = self
            .offsets
            .map_or(0.0, |o| o[day.weekday().num_days_from_monday() as usize]);
        self.intercept + self.slope * x + offset
    }
}

impl Default for TrendForecaster {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Actor, DecisionContext, DecisionResult, EventType};
    use std::collections::HashMap;
    use uuid::Uuid;

    fn create_test_record(days_ago: i64) -> AuditRecord {
        let timestamp = Utc::now() - Duration::days(days_ago);

        AuditRecord {
            id: Uuid::new_v4(),
            timestamp,
            event_type: EventType::AutomaticDecision,
            actor: Actor::System {
                component: "test".to_string(),
            },
            statute_id: "test-statute".to_string(),
            subject_id: Uuid::new_v4(),
            context: DecisionContext::default(),
            result: DecisionResult::Deterministic {
                effect_applied: "approved".to_string(),
                parameters: HashMap::new(),
            },
            previous_hash: None,
            record_hash: String::new(),
        }
    }

    #[test]
    fn test_trend_forecaster_creation() {
        let forecaster = TrendForecaster::new();
        assert_eq!(forecaster.config().lookback_days, 90);
        assert_eq!(forecaster.config().forecast_days, 30);
    }

    #[test]
    fn test_forecast_volume() {
        let forecaster = TrendForecaster::new();

        // Create records with increasing volume
        let records: Vec<_> = (0..60)
            .flat_map(|i| (0..i).map(move |_| create_test_record(60 - i)))
            .collect();

        let forecast = forecaster
            .forecast(&records, ForecastMetric::Volume)
            .unwrap();

        assert_eq!(forecast.metric_name, "Decision Volume");
        assert!(!forecast.forecast_points.is_empty());
        assert_eq!(forecast.forecast_points.len(), 30);
    }

    #[test]
    fn test_detect_trend() {
        let forecaster = TrendForecaster::new();

        // Increasing trend
        let increasing: Vec<_> = (0..10)
            .map(|i| (Utc::now() + Duration::days(i), i as f64 * 2.0))
            .collect();
        let (direction, strength) = forecaster.detect_trend(&increasing);
        assert_eq!(direction, TrendDirection::Increasing);
        assert!(strength > 0.0);

        // Decreasing trend
        let decreasing: Vec<_> = (0..10)
            .map(|i| (Utc::now() + Duration::days(i), 20.0 - i as f64 * 2.0))
            .collect();
        let (direction, _) = forecaster.detect_trend(&decreasing);
        assert_eq!(direction, TrendDirection::Decreasing);

        // Stable trend
        let stable: Vec<_> = (0..10)
            .map(|i| (Utc::now() + Duration::days(i), 10.0))
            .collect();
        let (direction, _) = forecaster.detect_trend(&stable);
        assert_eq!(direction, TrendDirection::Stable);
    }

    #[test]
    fn test_detect_seasonality() {
        let forecaster = TrendForecaster::new();

        // Create data with weekly pattern
        let mut time_series = Vec::new();
        for i in 0..30 {
            let date = Utc::now() - Duration::days(30 - i);
            let value = if date.weekday().num_days_from_monday() < 5 {
                10.0 // Weekdays
            } else {
                5.0 // Weekends
            };
            time_series.push((date, value));
        }

        let seasonal = forecaster.detect_seasonality(&time_series);
        assert!(seasonal.is_some());

        if let Some(pattern) = seasonal {
            assert_eq!(pattern.period_days, 7);
            assert!(!pattern.peak_times.is_empty());
        }
    }

    #[test]
    fn test_forecast_multiple() {
        let forecaster = TrendForecaster::new();

        let records: Vec<_> = (0..30).map(create_test_record).collect();

        let metrics = vec![ForecastMetric::Volume, ForecastMetric::OverrideRate];

        let forecasts = forecaster.forecast_multiple(&records, metrics).unwrap();
        assert!(!forecasts.is_empty());
    }

    #[test]
    fn test_empty_records() {
        let forecaster = TrendForecaster::new();
        let records: Vec<AuditRecord> = Vec::new();

        let result = forecaster.forecast(&records, ForecastMetric::Volume);
        assert!(result.is_err());
    }

    #[test]
    fn test_forecast_confidence() {
        let forecaster = TrendForecaster::new();

        let records: Vec<_> = (0..30).map(create_test_record).collect();

        let forecast = forecaster
            .forecast(&records, ForecastMetric::Volume)
            .unwrap();

        // Check that confidence decreases over time
        let first_confidence = forecast.forecast_points.first().unwrap().confidence;
        let last_confidence = forecast.forecast_points.last().unwrap().confidence;
        assert!(first_confidence >= last_confidence);
    }

    /// One record on the day `days_ago` days back, `count` times.
    fn day(days_ago: i64, count: i64) -> Vec<AuditRecord> {
        (0..count).map(|_| create_test_record(days_ago)).collect()
    }

    #[test]
    fn a_straight_history_is_continued_exactly() {
        // 1, 2, ... 10 decisions on ten consecutive days.
        let records: Vec<_> = (1..=10).flat_map(|n| day(11 - n, n)).collect();
        let forecast = TrendForecaster::new()
            .forecast(&records, ForecastMetric::Volume)
            .expect("forecast");
        assert!((forecast.accuracy - 1.0).abs() < 1e-9);
        for (i, point) in forecast.forecast_points.iter().enumerate() {
            let expected = 11.0 + i as f64;
            assert!((point.value - expected).abs() < 1e-9, "{}", point.value);
            assert!((point.upper_bound - point.lower_bound).abs() < 1e-6);
        }
    }

    #[test]
    fn a_noisy_history_has_widening_intervals() {
        assert!((normal_two_sided(0.95) - 1.959_963_984_540_054).abs() < 1e-9);
        let records: Vec<_> = [3, 9, 2, 8, 4, 7, 5, 9, 3, 10]
            .iter()
            .enumerate()
            .flat_map(|(i, &n)| day(10 - i as i64, n))
            .collect();
        let forecast = TrendForecaster::new()
            .forecast(&records, ForecastMetric::Volume)
            .expect("forecast");
        assert!(forecast.accuracy < 0.5);
        let width = |p: &ForecastPoint| p.upper_bound - p.value;
        let points = &forecast.forecast_points;
        assert!(width(&points[29]) > width(&points[0]) && width(&points[0]) > 0.0);
    }

    #[test]
    fn custom_metrics_need_their_function() {
        let records: Vec<_> = (1..=10).flat_map(|n| day(11 - n, n)).collect();
        let forecaster = TrendForecaster::new();
        let err = forecaster
            .forecast(&records, ForecastMetric::Custom("twice".to_string()))
            .expect_err("unregistered");
        assert!(err.is_not_configured(), "{err}");
        let forecast = forecaster
            .forecast_custom(&records, "twice", |day| 2.0 * day.len() as f64)
            .expect("forecast");
        assert!((forecast.forecast_points[0].value - 22.0).abs() < 1e-9);
        assert!(
            forecaster
                .forecast_custom(&records, "nan", |_| f64::NAN)
                .is_err()
        );
        let two_days: Vec<_> = [day(2, 1), day(1, 3)].concat();
        for short in [day(1, 3), two_days] {
            assert!(
                forecaster.forecast(&short, ForecastMetric::Volume).is_err(),
                "too short"
            );
        }
        // A falling metric of one's own may go below zero.
        let falling = forecaster
            .forecast_custom(&records, "balance", |day| -(day.len() as f64))
            .expect("forecast");
        assert!((falling.forecast_points[0].value + 11.0).abs() < 1e-9);
        let custom = vec![ForecastMetric::Custom("x".to_string())];
        assert!(forecaster.forecast_multiple(&records, custom).is_err());
    }
}
