//! Least-squares capacity forecasting for [`super::CapacityPlanner`].
//!
//! The load of the most recent [`CAPACITY_REGRESSION_WINDOW`] observations
//! is regressed on time (hours since the earliest of them) by ordinary least
//! squares; the forecast at the requested time comes with the 95 % Student-t
//! prediction interval of a new observation, and the trend is the two-sided
//! t test of the slope at the 5 % level (see [`super::stats`] for the
//! sources). The node count is forecast from a second regression of the
//! demand in busy node-equivalents (`average_load × node_count`) divided by
//! the target utilisation.

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

use super::stats::{LinearFit, student_t_cdf, student_t_quantile};
use super::{CapacityDataPoint, CapacityPrediction, Trend};

/// How many of the most recent observations a forecast regresses on.
pub const CAPACITY_REGRESSION_WINDOW: usize = 100;
/// Fewest observations (with a finite load) a forecast needs.
pub const MIN_CAPACITY_SAMPLES: usize = 10;
/// Default half-width, in load units, of the band whose probability
/// [`CapacityPrediction::confidence`] reports.
pub const DEFAULT_LOAD_TOLERANCE: f64 = 0.05;
/// Default utilisation per node that the forecast node count aims at.
pub const DEFAULT_TARGET_UTILIZATION: f64 = 0.7;

/// A capacity forecast with the statistics behind it.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[non_exhaustive]
pub struct CapacityForecast {
    /// The forecast in the 0.1.6 shape. `predicted_load` is the regression
    /// value clamped to 0–1; `confidence` is the probability, under the
    /// fitted model, that the load at that time lies within the tolerance
    /// of the regression value; `trend` is `Stable` unless the slope differs
    /// from zero at the 5 % level.
    pub prediction: CapacityPrediction,
    /// Fitted change of the load per hour.
    pub slope_per_hour: f64,
    /// Fitted load at the earliest observation used.
    pub intercept: f64,
    /// Residual standard deviation of the load regression.
    pub residual_std: f64,
    /// Unclamped regression value at the forecast time.
    pub expected_load: f64,
    /// 95 % prediction interval of the load at the forecast time.
    pub prediction_interval: (f64, f64),
    /// t statistic of the slope (±∞ for a perfect non-flat fit).
    pub slope_t_statistic: f64,
    /// Residual degrees of freedom (observations − 2).
    pub degrees_of_freedom: f64,
    /// Observations the regression used.
    pub sample_size: usize,
    /// Forecast demand in busy node-equivalents.
    pub predicted_demand: f64,
}

/// Settings of a forecast.
#[derive(Debug, Clone, Copy)]
pub(super) struct ForecastSettings {
    pub(super) tolerance: f64,
    pub(super) target_utilization: f64,
}

impl Default for ForecastSettings {
    fn default() -> Self {
        Self {
            tolerance: DEFAULT_LOAD_TOLERANCE,
            target_utilization: DEFAULT_TARGET_UTILIZATION,
        }
    }
}

fn hours_between(from: DateTime<Utc>, to: DateTime<Utc>) -> f64 {
    let delta = to - from;
    match delta.num_microseconds() {
        Some(us) => us as f64 / 3.6e9,
        None => delta.num_seconds() as f64 / 3600.0,
    }
}

/// The forecast for `hours_ahead` after `now` from `history` (oldest
/// first); `None` with fewer than [`MIN_CAPACITY_SAMPLES`] usable
/// observations, when they all share one timestamp, or when the forecast
/// time cannot be represented.
pub(super) fn forecast(
    history: &[CapacityDataPoint],
    now: DateTime<Utc>,
    hours_ahead: i64,
    settings: ForecastSettings,
) -> Option<CapacityForecast> {
    let usable: Vec<&CapacityDataPoint> = history
        .iter()
        .filter(|p| p.average_load.is_finite())
        .collect();
    let recent = &usable[usable.len().saturating_sub(CAPACITY_REGRESSION_WINDOW)..];
    if recent.len() < MIN_CAPACITY_SAMPLES {
        return None;
    }
    let origin = recent.iter().map(|p| p.timestamp).min()?;
    let load_points: Vec<(f64, f64)> = recent
        .iter()
        .map(|p| (hours_between(origin, p.timestamp), p.average_load))
        .collect();
    let demand_points: Vec<(f64, f64)> = recent
        .iter()
        .map(|p| {
            (
                hours_between(origin, p.timestamp),
                p.average_load * p.node_count as f64,
            )
        })
        .collect();
    let load_fit = LinearFit::fit(&load_points)?;
    let demand_fit = LinearFit::fit(&demand_points)?;

    let target_time = now.checked_add_signed(Duration::try_hours(hours_ahead)?)?;
    let x = hours_between(origin, target_time);
    let dof = load_fit.dof();
    let t_crit = student_t_quantile(0.975, dof);

    let expected_load = load_fit.predict(x);
    let se = load_fit.prediction_std_error(x);
    let half_width = t_crit * se;
    let confidence = if se > 0.0 {
        (2.0 * student_t_cdf(settings.tolerance / se, dof) - 1.0).clamp(0.0, 1.0)
    } else {
        1.0
    };

    let se_slope = load_fit.slope_std_error();
    let slope_t = if se_slope > 0.0 {
        load_fit.slope / se_slope
    } else if load_fit.slope == 0.0 {
        0.0
    } else {
        load_fit.slope.signum() * f64::INFINITY
    };
    let trend = if slope_t > t_crit {
        Trend::Increasing
    } else if slope_t < -t_crit {
        Trend::Decreasing
    } else {
        Trend::Stable
    };

    let predicted_demand = demand_fit.predict(x);
    let nodes = if settings.target_utilization > 0.0 && predicted_demand.is_finite() {
        (predicted_demand.max(0.0) / settings.target_utilization).ceil()
    } else {
        1.0
    };
    // `as` saturates for floats out of range.
    let predicted_nodes = (nodes as usize).max(1);

    Some(CapacityForecast {
        prediction: CapacityPrediction {
            for_timestamp: target_time,
            predicted_nodes,
            predicted_load: if expected_load.is_finite() {
                expected_load.clamp(0.0, 1.0)
            } else {
                0.0
            },
            confidence,
            trend,
        },
        slope_per_hour: load_fit.slope,
        intercept: load_fit.intercept,
        residual_std: load_fit.residual_std,
        expected_load,
        prediction_interval: (expected_load - half_width, expected_load + half_width),
        slope_t_statistic: slope_t,
        degrees_of_freedom: dof,
        sample_size: load_fit.n,
        predicted_demand,
    })
}
