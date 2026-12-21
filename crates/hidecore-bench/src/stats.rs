//! Summaries of repeated measurements: the median and the 95th percentile,
//! never only the best run (docs/BENCHMARKS.md, rule 4).

use serde::Serialize;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Summary {
    pub unit: &'static str,
    pub samples: Vec<f64>,
    pub median: f64,
    pub p95: f64,
    pub min: f64,
    pub max: f64,
}

impl Summary {
    /// Summarizes the samples, or `None` when there are none.
    pub fn of(unit: &'static str, samples: Vec<f64>) -> Option<Self> {
        let mut sorted = samples.clone();
        sorted.sort_by(f64::total_cmp);
        Some(Self {
            unit,
            median: percentile(&sorted, 50.0)?,
            p95: percentile(&sorted, 95.0)?,
            min: *sorted.first()?,
            max: *sorted.last()?,
            samples,
        })
    }
}

/// The `p`th percentile of sorted samples, interpolating between the two
/// nearest ranks.
pub fn percentile(sorted: &[f64], p: f64) -> Option<f64> {
    let last = sorted.len().checked_sub(1)?;
    let rank = p / 100.0 * last as f64;
    let low = rank.floor() as usize;
    let high = rank.ceil() as usize;
    Some(sorted[low] + (sorted[high] - sorted[low]) * (rank - low as f64))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentiles() {
        assert_eq!(percentile(&[], 50.0), None);
        assert_eq!(percentile(&[7.0], 95.0), Some(7.0));
        assert_eq!(percentile(&[1.0, 2.0, 3.0, 4.0], 50.0), Some(2.5));
        let hundred: Vec<f64> = (1..=101).map(f64::from).collect();
        assert_eq!(percentile(&hundred, 95.0), Some(96.0));
    }

    #[test]
    fn summaries_keep_the_samples_in_order() {
        let summary = Summary::of("ms", vec![30.0, 10.0, 20.0]).unwrap();
        assert_eq!(summary.samples, [30.0, 10.0, 20.0]);
        assert_eq!(summary.median, 20.0);
        assert_eq!((summary.min, summary.max), (10.0, 30.0));
        assert!(Summary::of("ms", vec![]).is_none());
    }
}
