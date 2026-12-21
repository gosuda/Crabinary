//! Ordered `I05` dependency log validation with `4.2.4` early cutoff and `I04` negative lookup tracking.

use crate::adapter::{DepReadEntry, DepReadKind, ReadLogView, SealedReadLog, SnapshotHash};
use crate::error::CrabinaryError;

/// Callback resolving current dependency values strictly on demand during ordered `I05` validation.
pub trait DepReadResolver {
    /// Returns `Some(Some(hash))` when present, `Some(None)` when confirmed absent (`I04`), or
    /// `None` when the dependency cannot be verified.
    fn resolve(&mut self, entry: &DepReadEntry<'_>) -> Option<Option<SnapshotHash>>;
}

impl<F> DepReadResolver for F
where
    F: for<'a> FnMut(&DepReadEntry<'a>) -> Option<Option<SnapshotHash>>,
{
    fn resolve(&mut self, entry: &DepReadEntry<'_>) -> Option<Option<SnapshotHash>> {
        self(entry)
    }
}

/// Zero-allocation result of validating a [`SealedReadLog`] in recorded read order (`I05`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OrderedValidationOutcome<'a> {
    /// Every recorded positive and negative read matched its current value (`4.2.4`).
    AllMatched {
        /// Total number of dependencies verified in order.
        checked_count: usize,
    },
    /// Validation stopped immediately at the first changed or unverifiable entry (`I05`).
    StoppedAtMismatch {
        /// Zero-based index of the first mismatch or unverifiable entry.
        index: usize,
        /// Recorded dependency entry at `index`.
        entry: DepReadEntry<'a>,
        /// Observed current state (`None` when unverifiable, `Some(None)` when absent).
        observed: Option<Option<SnapshotHash>>,
    },
}

/// Validates `log` strictly in recorded read order, stopping at the first mismatch or unverifiable
/// dependency without inspecting the obsolete tail (`SPEC.md` `I05`, 4.2.4).
pub fn validate_ordered<'a, R: DepReadResolver + ?Sized>(
    log: &'a SealedReadLog,
    resolver: &mut R,
) -> OrderedValidationOutcome<'a> {
    validate_ordered_view(log.view(), resolver)
}

pub(super) fn validate_ordered_view<'a, R: DepReadResolver + ?Sized>(
    log: ReadLogView<'a>,
    resolver: &mut R,
) -> OrderedValidationOutcome<'a> {
    let mut observed = None;
    let first = log.first_changed(|entry| {
        observed = resolver.resolve(entry);
        observed
    });
    match first {
        None => OrderedValidationOutcome::AllMatched {
            checked_count: log.count,
        },
        Some((index, entry)) => OrderedValidationOutcome::StoppedAtMismatch {
            index,
            entry,
            observed: observed.filter(|_| entry.kind != DepReadKind::Unordered),
        },
    }
}

/// Returns `true` for `I04` negative lookup categories (`NegativeNameLookup`, `AbsentFile`, `AbsentEnvVar`).
#[must_use]
pub const fn is_negative_lookup_kind(kind: DepReadKind) -> bool {
    matches!(
        kind,
        DepReadKind::NegativeNameLookup | DepReadKind::AbsentFile | DepReadKind::AbsentEnvVar
    )
}

/// Appends an `I04` negative lookup (`value_hash = None`) into a staging read-log buffer.
///
/// # Errors
///
/// Returns [`CrabinaryError::WireLengthExceeded`] if `key` exceeds `u32::MAX` bytes.
pub fn record_negative_lookup(
    staging_buf: &mut Vec<u8>,
    kind: DepReadKind,
    key: &str,
) -> Result<(), CrabinaryError> {
    if !is_negative_lookup_kind(kind) {
        return Err(CrabinaryError::InvalidInput {
            context: "cache::read_log::record_negative_lookup",
            detail: format!("expected negative lookup kind, got {kind:?}"),
        });
    }
    SealedReadLog::append_entry(
        staging_buf,
        &DepReadEntry {
            kind,
            key,
            value_hash: None,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum StepOutcome {
        Match,
        Changed,
        Unverifiable,
    }

    /// Property: ordered validation satisfies `models/ordered_validation.tla` across every outcome sequence of lengths `1..=3`.
    /// Seam: [`validate_ordered`] and [`SealedReadLog::first_changed`].
    /// Oracle: TLA+ invariant `changed_at == i => step_idx <= i` with zero reads beyond first mismatch.
    /// Fault: inspecting obsolete tail entries after an earlier branch or negative lookup changed.
    /// Probe: reading all entries before returning breaks `inspected_indices.len() == expected_stop + 1`.
    #[test]
    fn exhaustive_fsm_matches_ordered_validation_tla_invariant() {
        let all_outcomes = [
            StepOutcome::Match,
            StepOutcome::Changed,
            StepOutcome::Unverifiable,
        ];
        let keys = ["k0", "k1", "k2"];
        let h_old = SnapshotHash::hash_bytes(b"old");
        let h_new = SnapshotHash::hash_bytes(b"new");

        for len in 1..=3_usize {
            let total_combos = 3_usize.pow(u32::try_from(len).unwrap());
            for mask in 0..total_combos {
                let mut profile = Vec::with_capacity(len);
                let mut cur = mask;
                for _ in 0..len {
                    profile.push(all_outcomes[cur % 3]);
                    cur /= 3;
                }

                let mut buf = Vec::new();
                for (idx, &key) in keys.iter().take(len).enumerate() {
                    if idx == 1 {
                        record_negative_lookup(&mut buf, DepReadKind::NegativeNameLookup, key)
                            .unwrap();
                    } else {
                        SealedReadLog::append_entry(
                            &mut buf,
                            &DepReadEntry {
                                kind: DepReadKind::SourceFile,
                                key,
                                value_hash: Some(h_old),
                            },
                        )
                        .unwrap();
                    }
                }
                let log = SealedReadLog::seal(buf).unwrap();

                let mut step_idx = 0_usize;

                let mut visited = Vec::new();
                let outcome = validate_ordered(&log, &mut |entry: &DepReadEntry<'_>| {
                    let pos = keys.iter().position(|k| *k == entry.key).unwrap();
                    visited.push(pos);
                    step_idx = pos + 1;
                    match profile[pos] {
                        StepOutcome::Match => Some(entry.value_hash),
                        StepOutcome::Changed => Some(Some(h_new)),
                        StepOutcome::Unverifiable => None,
                    }
                });
                let first_diff = profile.iter().position(|o| *o != StepOutcome::Match);
                let expected_len = first_diff.map_or(len, |i| i + 1);
                assert!(visited.iter().copied().eq(0..expected_len));
                match first_diff {
                    None => {
                        assert_eq!(
                            outcome,
                            OrderedValidationOutcome::AllMatched { checked_count: len }
                        );
                        assert_eq!(step_idx, len);
                        assert_eq!(visited.len(), len);
                    }
                    Some(expected_idx) => {
                        let expected_one_based = expected_idx + 1;
                        assert!(step_idx <= expected_one_based);
                        assert_eq!(step_idx, expected_one_based);
                        assert_eq!(visited.len(), expected_one_based);
                        assert!(matches!(
                            outcome,
                            OrderedValidationOutcome::StoppedAtMismatch { index, .. }
                            if index == expected_idx
                        ));
                    }
                }
            }
        }
    }

    /// Property: negative lookups (`AbsentFile`, `AbsentEnvVar`, `NegativeNameLookup`) invalidate immediately if the item appears.
    /// Seam: [`record_negative_lookup`] and [`validate_ordered`].
    /// Oracle: `SPEC.md` `I04` & `I05`.
    /// Fault: ignoring `value_hash = None` entries or accepting non-negative kinds in `record_negative_lookup`.
    /// Probe: skipping `None` entries in resolver causes false `AllMatched`.
    #[test]
    fn negative_lookup_detects_new_appearance_and_rejects_positive_kind() {
        let mut buf = Vec::new();
        assert!(record_negative_lookup(&mut buf, DepReadKind::SourceFile, "src/lib.rs").is_err());
        record_negative_lookup(&mut buf, DepReadKind::AbsentFile, "$WORKSPACE/missing.rs").unwrap();
        record_negative_lookup(&mut buf, DepReadKind::AbsentEnvVar, "CRABINARY_EXTRA").unwrap();
        let log = SealedReadLog::seal(buf).unwrap();

        let same = validate_ordered(&log, &mut |entry: &DepReadEntry<'_>| {
            assert!(is_negative_lookup_kind(entry.kind));
            Some(None)
        });
        assert_eq!(
            same,
            OrderedValidationOutcome::AllMatched { checked_count: 2 }
        );

        let appeared = SnapshotHash::hash_bytes(b"now-exists");
        let changed = validate_ordered(&log, &mut |entry: &DepReadEntry<'_>| {
            if entry.key == "$WORKSPACE/missing.rs" {
                Some(Some(appeared))
            } else {
                panic!("obsolete tail must not be inspected after AbsentFile appeared");
            }
        });
        assert!(matches!(
            changed,
            OrderedValidationOutcome::StoppedAtMismatch {
                index: 0,
                observed: Some(Some(h)),
                ..
            } if h == appeared
        ));
    }

    #[test]
    fn unordered_barrier_stops_at_barrier_with_none_observation() {
        let h_old = SnapshotHash::hash_bytes(b"old");
        let h_new = SnapshotHash::hash_bytes(b"new");
        let lib = DepReadEntry {
            kind: DepReadKind::SourceFile,
            key: "src/lib.rs",
            value_hash: Some(h_old),
        };
        let absent = DepReadEntry {
            kind: DepReadKind::AbsentFile,
            key: "src/absent.rs",
            value_hash: None,
        };
        let barrier = DepReadEntry {
            kind: DepReadKind::Unordered,
            key: "rustc-session",
            value_hash: None,
        };
        let tail = DepReadEntry {
            key: "src/obsolete.rs",
            ..lib
        };
        let gone = DepReadEntry {
            key: "src/gone.rs",
            ..lib
        };
        let changed = DepReadEntry {
            key: "src/changed.rs",
            ..lib
        };
        let unverifiable = DepReadEntry {
            key: "src/unverifiable.rs",
            ..lib
        };

        for (mismatch, observed) in [
            (gone, Some(None)),
            (changed, Some(Some(h_new))),
            (unverifiable, None),
        ] {
            let entries = [lib, mismatch, tail];
            let log = SealedReadLog::from_entries(&entries).unwrap();
            let mut expected = [(lib, Some(lib.value_hash)), (mismatch, observed)].into_iter();
            let outcome = validate_ordered(&log, &mut |entry: &DepReadEntry<'_>| {
                let (next, value) = expected.next().expect("resolver ran past the mismatch");
                assert_eq!(*entry, next);
                value
            });
            assert_eq!(expected.next(), None);
            assert_eq!(
                outcome,
                OrderedValidationOutcome::StoppedAtMismatch {
                    index: 1,
                    entry: mismatch,
                    observed,
                }
            );
        }

        for (entries, index) in [
            (&[barrier, tail][..], 0),
            (&[lib, barrier, tail][..], 1),
            (&[absent, barrier, tail][..], 1),
        ] {
            let log = SealedReadLog::from_entries(entries).unwrap();
            let mut expected = entries[..index].iter();
            let outcome = validate_ordered(&log, &mut |entry: &DepReadEntry<'_>| {
                assert_eq!(expected.next(), Some(entry));
                Some(entry.value_hash)
            });
            assert_eq!(expected.next(), None);
            assert_eq!(
                outcome,
                OrderedValidationOutcome::StoppedAtMismatch {
                    index,
                    entry: barrier,
                    observed: None,
                }
            );
        }
    }
}
