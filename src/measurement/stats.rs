//! Statistical aggregation and paired bootstrap helpers (`SPEC.md` 9.1, 9.4).

use std::cmp::Ordering;
use std::time::Duration;

/// Minimum clean builds per condition required by `SPEC.md` Section 9.4.
pub const MIN_CLEAN_BUILDS: usize = 10;

/// Minimum core calculation runs required by `SPEC.md` Section 9.4.
pub const MIN_CORE_RUNS: usize = 30;

/// Minimum observations per condition required for a `p95` comparison (`SPEC.md` 9.4).
pub const MIN_P95_OBSERVATIONS: usize = 100;

/// Fixed resample count for the paired bootstrap intervals.
pub const BOOTSTRAP_RESAMPLES: usize = 10_000;

/// Deterministic `SplitMix64` generator shared across measurement submodules.
#[derive(Clone, Copy, Debug)]
pub(super) struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    pub(super) const fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    pub(super) fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    pub(super) fn next_usize(&mut self, bound: usize) -> usize {
        if bound <= 1 {
            return 0;
        }
        let Ok(bound_u64) = u64::try_from(bound) else {
            return 0;
        };
        let threshold = bound_u64.wrapping_neg() % bound_u64;
        loop {
            let candidate = self.next_u64();
            if candidate >= threshold {
                return usize::try_from(candidate % bound_u64).unwrap_or(0);
            }
        }
    }
}

/// One paired timing observation sharing the same edit or input across candidate and baseline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PairedObservation {
    /// Latency measured under the proposed configuration.
    pub candidate: Duration,
    /// Latency measured under the reference configuration.
    pub baseline: Duration,
}

/// 95% percentile bootstrap confidence interval for `candidate / baseline` ratios.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ConfidenceInterval {
    /// Conservative 2.5th-percentile lower bound.
    pub low: f64,
    /// Median bootstrap ratio estimate.
    pub median: f64,
    /// Conservative 97.5th-percentile upper bound.
    pub high: f64,
    /// Number of bootstrap resamples evaluated.
    pub resamples: usize,
}

impl ConfidenceInterval {
    /// Returns `true` if some values pass an inclusive upper limit and others fail it.
    #[must_use]
    pub fn crosses(&self, limit: f64) -> bool {
        self.low <= limit && limit < self.high
    }

    /// Returns `true` when the entire 95% interval lies at or below `limit`.
    #[must_use]
    pub fn passes_upper_bound(&self, limit: f64) -> bool {
        self.high <= limit
    }
}

/// Observed ratio of the two p95 latencies and its paired bootstrap interval.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct P95Ratio {
    /// Candidate p95 divided by baseline p95 on the original observations.
    pub observed: f64,
    /// Uncertainty of the ratio under resampling of whole sequences.
    pub interval: ConfidenceInterval,
}

/// Compile and per-run durations supplied to [`break_even_runs`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BreakEvenInput {
    /// Reference toolchain compilation duration.
    pub reference_compile: Duration,
    /// Proposed toolchain compilation duration.
    pub candidate_compile: Duration,
    /// Reference per-run execution duration.
    pub reference_run: Duration,
    /// Proposed per-run execution duration.
    pub candidate_run: Duration,
}

/// Returns the smallest latency reached by at least 95% of observations.
///
/// Supply correct runs for one operation, configuration and cache state.
/// Section 9.4 requires at least 100 observations per condition. Shorter
/// samples return `None`. Selection can reorder the observations.
#[must_use]
pub fn p95(observations: &mut [Duration]) -> Option<Duration> {
    let count = observations.len();
    if count < MIN_P95_OBSERVATIONS {
        return None;
    }

    let rank = count - count / 20;
    let (_, latency, _) = observations.select_nth_unstable(rank - 1);
    Some(*latency)
}

/// Returns the median duration without overflowing on large spans, or `None` when empty.
///
/// Selection reorders `observations` in place with zero heap allocation.
#[must_use]
pub fn median(observations: &mut [Duration]) -> Option<Duration> {
    let count = observations.len();
    if count == 0 {
        return None;
    }
    let mid = count / 2;
    let (lower, upper_mid, _) = observations.select_nth_unstable(mid);
    let high = *upper_mid;
    if count % 2 == 1 {
        return Some(high);
    }
    let low = lower.iter().copied().max().unwrap_or(high);
    Some(low + high.saturating_sub(low) / 2)
}

/// Computes the geometric mean of strictly positive finite ratios in log space (`SPEC.md` 9.1 `R2`).
///
/// Returns `None` if `ratios` is empty or contains zero, negative, infinite, or `NaN` values.
#[must_use]
pub fn geometric_mean_ratios(ratios: &[f64]) -> Option<f64> {
    let count = u32::try_from(ratios.len()).ok()?;
    if count == 0 {
        return None;
    }
    let mut log_sum = 0.0_f64;
    for &ratio in ratios {
        if !ratio.is_finite() || ratio <= 0.0 {
            return None;
        }
        log_sum += ratio.ln();
    }
    Some((log_sum / f64::from(count)).exp())
}

fn median_f64_in_place(values: &mut [f64]) -> f64 {
    let count = values.len();
    let mid = count / 2;
    let cmp = |a: &f64, b: &f64| a.partial_cmp(b).unwrap_or(Ordering::Equal);
    let (lower, upper_mid, _) = values.select_nth_unstable_by(mid, cmp);
    let high = *upper_mid;
    if count % 2 == 1 {
        return high;
    }
    let low = lower.iter().copied().max_by(cmp).unwrap_or(high);
    low + (high - low) * 0.5
}

/// Computes a deterministic 10,000-resample 95% bootstrap interval for the median paired ratio.
///
/// Each pair contributes `candidate / baseline`. Returns `None` when `pairs` is empty or any
/// baseline observation is zero.
#[must_use]
pub fn paired_ratio_ci95(pairs: &[PairedObservation], seed: u64) -> Option<ConfidenceInterval> {
    let count = pairs.len();
    if count == 0 {
        return None;
    }
    let mut ratios = Vec::with_capacity(count);
    for pair in pairs {
        if pair.baseline.is_zero() {
            return None;
        }
        let ratio = pair.candidate.div_duration_f64(pair.baseline);
        if !ratio.is_finite() {
            return None;
        }
        ratios.push(ratio);
    }

    let mut rng = SplitMix64::new(seed);
    let mut scratch = vec![0.0_f64; count];
    bootstrap_ci95(|| {
        for slot in &mut scratch {
            let pick = rng.next_usize(count);
            *slot = ratios[pick];
        }
        Some(median_f64_in_place(&mut scratch))
    })
}

/// Compares the p95 latencies of matched runs for one operation and cache state.
///
/// Supply one block per independent sequence of `N` correct pairs. Use `N = 1`
/// only for independent observations. Resample each sequence as a unit so the
/// two configurations always see the same edits in the same order.
///
/// Returns `None` for fewer than two blocks, fewer than 100 pairs, or a zero
/// duration. Group operations below timer resolution before comparing them.
#[must_use]
pub fn paired_p95_ratio_ci95<const N: usize>(
    blocks: &[[PairedObservation; N]],
    seed: u64,
) -> Option<P95Ratio> {
    let pairs = blocks.as_flattened();
    if blocks.len() < 2 || pairs.len() < MIN_P95_OBSERVATIONS {
        return None;
    }
    if pairs
        .iter()
        .any(|p| p.candidate.is_zero() || p.baseline.is_zero())
    {
        return None;
    }

    let mut candidate = Vec::with_capacity(pairs.len());
    let mut baseline = Vec::with_capacity(pairs.len());
    let observed = p95_ratio(pairs.iter(), &mut candidate, &mut baseline)?;
    let mut rng = SplitMix64::new(seed);
    let interval = bootstrap_ci95(|| {
        let sample = (0..blocks.len()).flat_map(|_| &blocks[rng.next_usize(blocks.len())]);
        p95_ratio(sample, &mut candidate, &mut baseline)
    })?;
    Some(P95Ratio { observed, interval })
}

fn p95_ratio<'a>(
    pairs: impl Iterator<Item = &'a PairedObservation>,
    candidate: &mut Vec<Duration>,
    baseline: &mut Vec<Duration>,
) -> Option<f64> {
    candidate.clear();
    baseline.clear();
    for pair in pairs {
        candidate.push(pair.candidate);
        baseline.push(pair.baseline);
    }
    Some(p95(candidate)?.div_duration_f64(p95(baseline)?))
}

fn bootstrap_ci95(mut resample: impl FnMut() -> Option<f64>) -> Option<ConfidenceInterval> {
    let mut estimates = Vec::with_capacity(BOOTSTRAP_RESAMPLES);
    for _ in 0..BOOTSTRAP_RESAMPLES {
        estimates.push(resample()?);
    }

    estimates.sort_unstable_by(f64::total_cmp);
    let low_idx = 249;
    let high_idx = 9_750;
    let med = f64::midpoint(estimates[4_999], estimates[5_000]);
    Some(ConfidenceInterval {
        low: estimates[low_idx],
        median: med,
        high: estimates[high_idx],
        resamples: BOOTSTRAP_RESAMPLES,
    })
}

/// Computes the whole number of runs needed to recover extra compilation time (`SPEC.md` 9.1).
///
/// Uses exact integer nanosecond ceiling division. Returns `Some(0)` when compilation did not get
/// slower and execution did not regress. Returns `None` when extra compilation time cannot be
/// recovered or execution became slower.
#[must_use]
pub fn break_even_runs(input: BreakEvenInput) -> Option<u64> {
    let extra_compile = input
        .candidate_compile
        .saturating_sub(input.reference_compile)
        .as_nanos();
    if extra_compile == 0 {
        return (input.candidate_run <= input.reference_run).then_some(0);
    }
    let saved_per_run = input
        .reference_run
        .checked_sub(input.candidate_run)?
        .as_nanos();
    if saved_per_run == 0 {
        return None;
    }
    u64::try_from(extra_compile.div_ceil(saved_per_run)).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Property: every sample shorter than 100 observations yields `None`.
    /// Seam: [`p95`].
    /// Oracle: `SPEC.md` Section 9.4 minimum of 100 observations per condition.
    /// Fault: publishing an under-powered `p95` latency gate verdict.
    /// Probe: lowering `MIN_P95_OBSERVATIONS` to 99 returns `Some`.
    #[test]
    fn insufficient_samples_cannot_support_a_comparison() {
        assert_eq!(p95(&mut [Duration::ZERO; 99]), None);
    }

    /// Property: for all lengths `100..=140` and tie multiplicities, `p95` is the least value covering `>= 19/20`.
    /// Seam: [`p95`].
    /// Oracle: integer rank inequalities `20 * below < 19 * n` and `20 * covered >= 19 * n`.
    /// Fault: off-by-one percentile rank skewing latency acceptance gates.
    /// Probe: replacing `rank - 1` with `rank` fails the lower bound on distinct counts.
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

    /// Property: `median` agrees with sorted order across `n = 1..=20`, returns `None` on empty, and avoids overflow.
    /// Seam: [`median`].
    /// Oracle: sorted-slice exact middle element or arithmetic midpoint for even lengths.
    /// Fault: panicked overflow on large `Duration` sums or wrong even-length midpoint.
    /// Probe: changing `low + saturating_sub / 2` to `(low + high) / 2` panics on `Duration::MAX`.
    #[test]
    fn median_handles_empty_odd_even_and_near_max_durations() {
        assert_eq!(median(&mut []), None);
        for n in 1..=20_u64 {
            let mut input: Vec<Duration> = (0..n)
                .map(|i| Duration::from_nanos(((i * 7 + 3) % n) * 2))
                .collect();
            let mut sorted = input.clone();
            sorted.sort();
            let len = sorted.len();
            let expected = if len % 2 == 1 {
                sorted[len / 2]
            } else {
                sorted[len / 2 - 1] + sorted[len / 2].saturating_sub(sorted[len / 2 - 1]) / 2
            };
            assert_eq!(median(&mut input), Some(expected));
        }
        let huge_a = Duration::MAX.checked_sub(Duration::from_nanos(4)).unwrap();
        let huge_b = Duration::MAX;
        assert_eq!(
            median(&mut [huge_b, huge_a]),
            Some(Duration::MAX.checked_sub(Duration::from_nanos(2)).unwrap())
        );
    }

    /// Property: geometric mean rejects non-positive or non-finite inputs and avoids intermediate overflow.
    /// Seam: [`geometric_mean_ratios`].
    /// Oracle: `sqrt(2 * 8) = 4` and `(1e200^3)^(1/3) = 1e200`.
    /// Fault: `Inf` or `NaN` corrupting `SPEC.md` Section 9.1 `R2` comparisons.
    /// Probe: multiplying in linear space overflows `1e200 * 1e200` to `Inf`.
    #[test]
    fn geometric_mean_rejects_invalid_and_matches_exact_power() {
        assert_eq!(geometric_mean_ratios(&[]), None);
        assert_eq!(geometric_mean_ratios(&[0.0, 2.0]), None);
        assert_eq!(geometric_mean_ratios(&[-1.0, 4.0]), None);
        assert_eq!(geometric_mean_ratios(&[f64::NAN]), None);
        assert_eq!(geometric_mean_ratios(&[f64::INFINITY]), None);
        let gm = geometric_mean_ratios(&[2.0, 8.0]).unwrap();
        assert!((gm - 4.0).abs() < 1e-12);
        let huge = geometric_mean_ratios(&[1e200, 1e200, 1e200]).unwrap();
        assert!((huge / 1e200 - 1.0).abs() < 1e-12);
    }

    /// Property: paired bootstrap runs 10,000 deterministic resamples, rejects zero baselines, and keeps `low <= median <= high`.
    /// Seam: [`paired_ratio_ci95`], [`ConfidenceInterval::crosses`], and [`ConfidenceInterval::passes_upper_bound`].
    /// Oracle: constant-ratio identity `3/4 = 0.75` and `SPEC.md` Section 9.4 crossing rule.
    /// Fault: division by zero, non-deterministic CI bounds, or calling a crossing interval a pass.
    /// Probe: swapping `candidate` and `baseline` shifts `0.75` to `1.333`.
    #[test]
    fn paired_ratio_ci95_is_deterministic_ordered_and_scale_invariant() {
        assert_eq!(paired_ratio_ci95(&[], 1), None);
        assert_eq!(
            paired_ratio_ci95(
                &[PairedObservation {
                    candidate: Duration::from_nanos(5),
                    baseline: Duration::ZERO,
                }],
                1
            ),
            None
        );

        let constant: Vec<_> = (1..=30)
            .map(|i| PairedObservation {
                candidate: Duration::from_nanos(i * 3),
                baseline: Duration::from_nanos(i * 4),
            })
            .collect();
        let ci_const = paired_ratio_ci95(&constant, 99).unwrap();
        assert_eq!(ci_const.resamples, 10_000);
        assert!((ci_const.low - 0.75).abs() < 1e-12);
        assert!((ci_const.high - 0.75).abs() < 1e-12);

        let varied: Vec<_> = (1..=40)
            .map(|i| PairedObservation {
                candidate: Duration::from_nanos(100 + i * 3),
                baseline: Duration::from_nanos(160 + i * 2),
            })
            .collect();
        let first = paired_ratio_ci95(&varied, 0x1234).unwrap();
        let second = paired_ratio_ci95(&varied, 0x1234).unwrap();
        assert_eq!(first, second);
        assert!(first.low <= first.median && first.median <= first.high);
        assert!(first.passes_upper_bound(1.0));
        assert!(!first.passes_upper_bound(first.low - 0.01));
        assert!(first.crosses(first.median));
        assert!(!first.crosses(first.high + 0.01));
    }

    fn pair(candidate: u64, baseline: u64) -> PairedObservation {
        PairedObservation {
            candidate: Duration::from_nanos(candidate),
            baseline: Duration::from_nanos(baseline),
        }
    }

    #[test]
    fn p95_ratio_uses_both_original_percentiles_and_reports_the_interval_separately() {
        let mut blocks = [[pair(1, 1)]; 100];
        blocks[..6].fill([pair(1, 2)]);
        blocks[6..11].fill([pair(2, 1)]);
        let original = blocks;
        let result = paired_p95_ratio_ci95(&blocks, 1).unwrap();
        assert_eq!(blocks, original);
        assert!((result.observed - 0.5).abs() < f64::EPSILON);
        assert!((result.interval.median - 1.0).abs() < f64::EPSILON);
        assert!(result.interval.crosses(0.80));
    }

    #[test]
    fn p95_resampling_keeps_entire_sequences_and_matched_pairs_together() {
        let blocks = [[pair(1, 1); 50], [pair(2, 1); 50]];
        let result = paired_p95_ratio_ci95(&blocks, 7).unwrap();
        assert!((result.interval.low - 1.0).abs() < f64::EPSILON);
        assert!((result.interval.high - 2.0).abs() < f64::EPSILON);
        assert!(result.interval.crosses(1.0));
        assert!(!result.interval.crosses(2.0));
        assert!(result.interval.passes_upper_bound(2.0));

        let scaled = [[pair(116, 145); 50], [pair(4, 5); 50]];
        let limit = paired_p95_ratio_ci95(&scaled, 7).unwrap().interval;
        assert!((limit.low - 0.80).abs() < f64::EPSILON);
        assert!(limit.passes_upper_bound(0.80));
        assert!(!limit.crosses(0.80));
    }

    #[test]
    fn p95_ratio_requires_independent_sequences_and_resolved_timings() {
        let valid = pair(1, 1);
        assert_eq!(paired_p95_ratio_ci95(&[[valid; 33]; 3], 0), None);
        assert_eq!(paired_p95_ratio_ci95(&[[valid; 100]], 0), None);
        for invalid in [pair(0, 1), pair(1, 0)] {
            let mut blocks = [[valid; 45]; 3];
            blocks[2][44] = invalid;
            assert_eq!(paired_p95_ratio_ci95(&blocks, 0), None);
        }
    }

    /// Property: for all positive `(extra, saved)`, `runs * saved >= extra` and `(runs - 1) * saved < extra`; non-savings yield `None`.
    /// Seam: [`break_even_runs`].
    /// Oracle: `SPEC.md` Section 9.1 ceiling-division break-even definition.
    /// Fault: rounding down fractional break-even runs or accepting slower execution.
    /// Probe: changing `div_ceil` to `/` fails `(runs * saved) >= extra` on `extra = 11, saved = 5`.
    #[test]
    fn break_even_uses_ceiling_division_and_rejects_non_savings() {
        for extra in 1..=25_u64 {
            for saved in 1..=10_u64 {
                let runs = break_even_runs(BreakEvenInput {
                    reference_compile: Duration::from_nanos(100),
                    candidate_compile: Duration::from_nanos(100 + extra),
                    reference_run: Duration::from_nanos(50 + saved),
                    candidate_run: Duration::from_nanos(50),
                })
                .unwrap();
                assert!(runs * saved >= extra);
                assert!((runs - 1) * saved < extra);
            }
        }
        let exact = BreakEvenInput {
            reference_compile: Duration::from_millis(100),
            candidate_compile: Duration::from_millis(130),
            reference_run: Duration::from_millis(20),
            candidate_run: Duration::from_millis(10),
        };
        assert_eq!(
            break_even_runs(BreakEvenInput {
                candidate_compile: Duration::from_millis(90),
                candidate_run: Duration::from_millis(20),
                ..exact
            }),
            Some(0)
        );
        assert_eq!(
            break_even_runs(BreakEvenInput {
                candidate_compile: Duration::from_millis(90),
                candidate_run: Duration::from_millis(21),
                ..exact
            }),
            None
        );
        assert_eq!(
            break_even_runs(BreakEvenInput {
                candidate_run: Duration::from_millis(20),
                ..exact
            }),
            None
        );
    }
}
