//! Measurement rules for Crabinary reference runs.

use std::time::Duration;

/// Returns the smallest latency reached by at least 95% of observations.
///
/// Supply correct runs for one operation, configuration and cache state.
/// Section 9.4 requires at least 100 observations per condition. Shorter
/// samples return `None`. Selection can reorder the observations.
#[must_use]
pub fn p95(observations: &mut [Duration]) -> Option<Duration> {
    let count = observations.len();
    if count < 100 {
        return None;
    }

    let rank = count - count / 20;
    let (_, latency, _) = observations.select_nth_unstable(rank - 1);
    Some(*latency)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insufficient_samples_cannot_support_a_comparison() {
        assert_eq!(p95(&mut [Duration::ZERO; 99]), None);
    }

    #[test]
    fn percentile_is_the_first_latency_covering_nineteen_in_twenty() {
        for count in 100..=140 {
            for distinct in [1, 7, count] {
                let mut samples: Vec<_> = (0..count)
                    .rev()
                    .map(|i| Duration::from_nanos(i % distinct))
                    .collect();
                let original = samples.clone();
                let threshold = p95(&mut samples).unwrap();
                let below = original.iter().filter(|&&t| t < threshold).count();
                let covered = original.iter().filter(|&&t| t <= threshold).count();

                assert!(20 * below < 19 * original.len());
                assert!(20 * covered >= 19 * original.len());
            }
        }
    }
}
