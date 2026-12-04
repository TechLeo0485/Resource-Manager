//! Chart preparation (decision D5): points are downsampled in Rust and
//! drawn by QML (`QtQuick.Shapes`) as polylines in a unit square.
//!
//! * Min/max per bucket keeps spikes visible after downsampling.
//! * An unavailable reading or a long pause between samples breaks the
//!   line (a gap), so missing data is never drawn as a value.

use serde_json::{json, Value};

/// One line segment: points with x and y in `0.0..=1.0` (y up).
pub type Segment = Vec<(f64, f64)>;

#[derive(Debug, Clone, PartialEq)]
pub struct Prepared {
    pub segments: Vec<Segment>,
    pub y_min: f64,
    pub y_max: f64,
    pub readings: usize,
    pub unavailable: usize,
    pub last: Option<f64>,
}

impl Prepared {
    pub fn to_json(&self, unit: &str) -> Value {
        json!({
            "segments": self.segments.iter().map(|s| s.iter().map(|(x, y)| json!([x, y])).collect::<Vec<_>>()).collect::<Vec<_>>(),
            "ymin": self.y_min,
            "ymax": self.y_max,
            "readings": self.readings,
            "unavailable": self.unavailable,
            "last": self.last,
            "unit": unit,
        })
    }
}

fn median_step(points: &[(i64, Option<f64>)]) -> i64 {
    let mut steps: Vec<i64> = points.windows(2).map(|w| w[1].0 - w[0].0).filter(|d| *d > 0).collect();
    if steps.is_empty() {
        return 0;
    }
    steps.sort_unstable();
    steps[steps.len() / 2]
}

/// Splits points into runs without gaps, then downsamples each run to at
/// most two points per bucket. `fixed_range` pins the y axis (e.g. 0–100
/// for percentages).
pub fn prepare(points: &[(i64, Option<f64>)], from: i64, to: i64, buckets: usize, fixed_range: Option<(f64, f64)>) -> Prepared {
    let readings = points.iter().filter(|p| p.1.is_some()).count();
    let unavailable = points.len() - readings;
    let last = points.iter().rev().find_map(|p| p.1);
    let gap = (median_step(points) * 10).max(60_000);

    // Runs of consecutive available points.
    let mut runs: Vec<Vec<(i64, f64)>> = Vec::new();
    let mut current: Vec<(i64, f64)> = Vec::new();
    for &(t, v) in points {
        match v.filter(|v| v.is_finite()) {
            Some(v) => {
                if current.last().is_some_and(|(pt, _)| t - pt > gap) {
                    runs.push(std::mem::take(&mut current));
                }
                current.push((t, v));
            }
            None => {
                if !current.is_empty() {
                    runs.push(std::mem::take(&mut current));
                }
            }
        }
    }
    if !current.is_empty() {
        runs.push(current);
    }

    let values = runs.iter().flatten().map(|p| p.1);
    let (mut lo, mut hi) = values.fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), v| (lo.min(v), hi.max(v)));
    if let Some((a, b)) = fixed_range {
        lo = lo.min(a);
        hi = hi.max(b);
    } else if lo.is_finite() {
        let pad = ((hi - lo) * 0.1).max(1.0);
        lo -= pad;
        hi += pad;
    }
    if !lo.is_finite() || !hi.is_finite() {
        let (a, b) = fixed_range.unwrap_or((0.0, 1.0));
        lo = a;
        hi = b;
    }
    let span_t = (to - from).max(1) as f64;
    let span_y = (hi - lo).max(f64::EPSILON);
    let bucket_ms = ((to - from).max(1) as f64 / buckets.max(1) as f64).max(1.0);
    let bucket_of = |t: i64| ((t - from) as f64 / bucket_ms).floor() as i64;
    let norm = |(t, v): (i64, f64)| (((t - from) as f64 / span_t).clamp(0.0, 1.0), ((v - lo) / span_y).clamp(0.0, 1.0));

    let segments = runs
        .into_iter()
        .map(|run| {
            let mut out: Segment = Vec::new();
            let mut i = 0;
            while i < run.len() {
                let b = bucket_of(run[i].0);
                let mut j = i;
                let (mut min_p, mut max_p) = (run[i], run[i]);
                while j < run.len() && bucket_of(run[j].0) == b {
                    if run[j].1 < min_p.1 {
                        min_p = run[j];
                    }
                    if run[j].1 > max_p.1 {
                        max_p = run[j];
                    }
                    j += 1;
                }
                if min_p.0 == max_p.0 {
                    out.push(norm(min_p));
                } else if min_p.0 < max_p.0 {
                    out.push(norm(min_p));
                    out.push(norm(max_p));
                } else {
                    out.push(norm(max_p));
                    out.push(norm(min_p));
                }
                i = j;
            }
            out
        })
        .collect();
    Prepared { segments, y_min: lo, y_max: hi, readings, unavailable, last }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unavailable_readings_break_the_line() {
        let pts = [(0, Some(10.0)), (5_000, Some(20.0)), (10_000, None), (15_000, Some(30.0))];
        let p = prepare(&pts, 0, 15_000, 100, Some((0.0, 100.0)));
        assert_eq!(p.segments.len(), 2);
        assert_eq!((p.readings, p.unavailable, p.last), (3, 1, Some(30.0)));
        assert_eq!(p.segments[0][0], (0.0, 0.1));
        assert_eq!(p.segments[1][0], (1.0, 0.3));
    }

    #[test]
    fn long_pauses_break_the_line() {
        let pts = [(0, Some(1.0)), (5_000, Some(1.0)), (10_000, Some(1.0)), (900_000, Some(1.0))];
        assert_eq!(prepare(&pts, 0, 900_000, 100, None).segments.len(), 2);
    }

    #[test]
    fn downsampling_keeps_spikes_and_bounds_points() {
        let mut pts: Vec<(i64, Option<f64>)> = (0..10_000).map(|i| (i * 1000, Some(5.0))).collect();
        pts[5_000].1 = Some(99.0);
        let p = prepare(&pts, 0, 10_000_000, 200, Some((0.0, 100.0)));
        let n: usize = p.segments.iter().map(Vec::len).sum();
        assert!(n <= 2 * 201, "{n} points");
        assert!(p.segments.iter().flatten().any(|(_, y)| (*y - 0.99).abs() < 1e-9), "spike kept");
    }

    #[test]
    fn empty_series_has_a_range_and_no_segments() {
        let p = prepare(&[(0, None)], 0, 10, 10, None);
        assert!(p.segments.is_empty());
        assert_eq!((p.y_min, p.y_max), (0.0, 1.0));
        assert_eq!(p.to_json("%")["last"], Value::Null);
    }
}
