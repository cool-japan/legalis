//! Capacity forecasting is a least-squares regression on time; reference
//! values computed with NumPy 2.4 / SciPy 1.17 (`numpy.polyfit`,
//! `scipy.stats.t`).

use super::*;
use chrono::Duration;
use chrono::TimeZone;
use legalis_core::clock::FixedClock;

fn base() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 3, 1, 0, 0, 0)
        .single()
        .unwrap_or(DateTime::<Utc>::MIN_UTC)
}

fn point(hours: f64, load: f64, nodes: usize) -> CapacityDataPoint {
    CapacityDataPoint {
        timestamp: base() + Duration::milliseconds((hours * 3_600_000.0) as i64),
        node_count: nodes,
        total_requests: 0,
        average_load: load,
        peak_load: load,
    }
}

#[test]
fn zero_load_history_gives_a_number_not_nan() {
    let planner = CapacityPlanner::new();
    for i in 0..12 {
        planner.record(point(i as f64, 0.0, 3));
    }
    let prediction = planner.predict(24).unwrap_or_else(|| panic!("enough data"));
    assert!(prediction.predicted_load.is_finite());
    assert_eq!(prediction.predicted_load, 0.0);
    assert!(prediction.confidence.is_finite());
    assert_eq!(prediction.trend, Trend::Stable);
}

#[test]
fn the_trend_follows_the_timestamps_not_the_insertion_order() {
    // Recorded newest first: the load rises in insertion order but falls
    // in time.
    let planner = CapacityPlanner::new();
    for i in 0..20 {
        planner.record(point(f64::from(20 - i), 0.3 + f64::from(i) * 0.01, 3));
    }
    let prediction = planner.predict(24).unwrap_or_else(|| panic!("enough data"));
    assert_eq!(prediction.trend, Trend::Decreasing);
}

#[test]
fn a_flat_noisy_series_is_stable_and_one_timestamp_gives_no_forecast() {
    let planner = CapacityPlanner::new();
    for i in 0..30 {
        let noise = if i % 2 == 0 { 0.02 } else { -0.02 };
        planner.record(point(f64::from(i), 0.5 + noise, 3));
    }
    let prediction = planner.predict(1).unwrap_or_else(|| panic!("enough data"));
    assert_eq!(prediction.trend, Trend::Stable);

    let same_time = CapacityPlanner::new();
    for _ in 0..20 {
        same_time.record(point(0.0, 0.4, 3));
    }
    assert!(same_time.predict(24).is_none());
}

#[test]
fn forecast_matches_numpy_and_scipy() {
    let n = 30;
    let last_hours = (n - 1) as f64 * 1.5;
    let clock = Arc::new(FixedClock::new(
        base() + Duration::milliseconds((last_hours * 3_600_000.0) as i64),
    ));
    let planner = CapacityPlanner::new()
        .with_clock(clock)
        .with_load_tolerance(0.01);
    for i in 0..n {
        let x = i as f64 * 1.5;
        let y = 0.3 + 0.004 * x + 0.01 * (i as f64 * 1.7).sin();
        planner.record(point(x, y, 3 + i / 10));
    }
    let forecast = planner
        .forecast(24)
        .unwrap_or_else(|| panic!("enough data"));
    let close = |a: f64, b: f64| (a - b).abs() < 1e-9;
    assert!(
        close(forecast.intercept, 0.300_978_892_989_94),
        "{forecast:?}"
    );
    assert!(close(forecast.slope_per_hour, 0.003_951_593_292_677_813));
    assert!(close(forecast.residual_std, 0.007_242_625_900_424_275));
    assert!(close(forecast.expected_load, 0.567_711_440_245_692_4));
    assert!(close(
        forecast.prediction_interval.0,
        0.549_863_739_969_214_7
    ));
    assert!(close(
        forecast.prediction_interval.1,
        0.585_559_140_522_170_2
    ));
    assert!((forecast.prediction.confidence - 0.739_201_712_531_811_6).abs() < 1e-7);
    assert!((forecast.slope_t_statistic - 38.798_710_829_369_604).abs() < 1e-6);
    assert!(close(forecast.predicted_demand, 3.360_436_085_375_66));
    assert_eq!(forecast.prediction.predicted_nodes, 5);
    assert_eq!(forecast.prediction.trend, Trend::Increasing);
    assert_eq!(forecast.sample_size, 30);
    assert_eq!(
        planner.predict(24).map(|p| p.predicted_load),
        Some(forecast.prediction.predicted_load)
    );
}
