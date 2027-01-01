use std::io::{self, Read};
use std::path::Path;

use platform::artifact::FileIdentity;
use receipt::digest::Digest;

use super::{
    Accumulator, Footprint, PhysicalFootprint, StorageSample, command, format_report, hash_stream,
    measure, verify_stream_len,
};
use crate::fixture::Scratch;

struct ShortReader<'a> {
    bytes: &'a [u8],
    interrupt: bool,
    fail_after: bool,
}

impl Read for ShortReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if std::mem::take(&mut self.interrupt) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        if self.bytes.is_empty() && self.fail_after {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        let limit = buf.len().min(257);
        self.bytes.read(&mut buf[..limit])
    }
}

#[test]
fn counts_each_distinct_frame_once() {
    check_distinct_frames();
}

fn check_distinct_frames() {
    let scratch = Scratch::new();
    scratch.write(&"0".repeat(64), "abc");
    scratch.write(&"1".repeat(64), "abd");
    scratch.write(&"2".repeat(64), "abc");
    scratch.write(&"3".repeat(64), "abc");
    scratch.write(&"4".repeat(64), "x");
    let result = measure(scratch.path()).unwrap();
    assert_eq!(result.files, 5);
    assert_eq!(result.distinct_files, 3);
    assert_eq!(result.logical_bytes, 13);
    assert_eq!(result.distinct_bytes, 7);
    assert_eq!(result.entry_name_bytes, 320);
}

#[test]
fn streams_multi_chunk_inputs_with_interrupts_and_errors() {
    check_streaming();
}
fn check_streaming() {
    let payload: Vec<u8> = (0_usize..20_000)
        .map(|i| u8::try_from(i % 251).unwrap())
        .collect();
    for len in [1_usize, 16_383, 16_384, 16_385, payload.len()] {
        let slice = &payload[..len];
        let reader = ShortReader {
            bytes: slice,
            interrupt: true,
            fail_after: false,
        };
        let (count, digest) = hash_stream(reader).unwrap();
        assert_eq!(count, u64::try_from(len).unwrap());
        assert_eq!(digest, Digest::of(slice));
    }
    let broken = ShortReader {
        bytes: b"prefix",
        interrupt: false,
        fail_after: true,
    };
    assert!(hash_stream(broken).is_err());
    let scratch = Scratch::new();
    std::fs::write(scratch.path().join("0".repeat(64)), &payload).unwrap();
    std::fs::write(scratch.path().join("1".repeat(64)), &payload).unwrap();
    let result = measure(scratch.path()).unwrap();
    assert_eq!(result.distinct_files, 1);
    assert_eq!(result.logical_bytes, 40_000);
    assert_eq!(result.distinct_bytes, 20_000);
}

#[test]
fn accounts_for_hard_links_external_links_and_allocated_blocks() {
    check_physical_accounting();
}

fn check_physical_accounting() {
    let mut acc = Accumulator::default();
    let abc = Digest::of(b"abc");
    let x = Digest::of(b"x");
    let inode1 = sample(1, 10, 2, 4096);
    let inode2 = sample(1, 20, 1, 4096);
    let inode3 = sample(1, 30, 2, 4096);
    acc.check_physical_mode(Path::new("snap"), true).unwrap();
    acc.record_new_content(64, 3, abc, Some(inode1));
    assert!(
        acc.record_existing_inode(Path::new("snap"), 64, 3, inode1)
            .unwrap()
    );
    acc.record_new_content(64, 3, abc, Some(inode2));
    acc.record_new_content(64, 1, x, Some(inode3));
    let footprint = acc.finalize(Path::new("snap")).unwrap();
    assert_eq!(
        footprint,
        Footprint {
            files: 4,
            distinct_files: 2,
            logical_bytes: 10,
            distinct_bytes: 4,
            entry_name_bytes: 256,
            physical: Some(PhysicalFootprint {
                unique_inodes: 3,
                external_link_inodes: 1,
                unique_logical_bytes: 7,
                reclaimable_logical_bytes: 3,
                allocated_bytes: 12_288,
                distinct_allocated_bytes: 8_192,
                reclaimable_allocated_bytes: 4_096,
            }),
        }
    );
    let lines = format_report(&footprint);
    assert!(lines.contains(&"duplicate_entries=2".to_owned()));
    assert!(lines.contains(&"hard_linked_files=1".to_owned()));
    assert!(lines.contains(&"external_link_inodes=1".to_owned()));
    assert!(lines.contains(&"hard_link_saved_bytes=3".to_owned()));
    assert!(lines.contains(&"reclaimable_logical_bytes=3".to_owned()));
    assert!(lines.contains(&"reclaimable_allocated_bytes=4096".to_owned()));
    assert!(lines.contains(&"break_even_logical_bytes_per_file=0".to_owned()));
    assert!(lines.contains(&"break_even_allocated_bytes_per_file=1024".to_owned()));
}

#[test]
fn reports_unsupported_physical_metrics_without_fabricating_zeros() {
    check_unsupported_report();
}

fn check_unsupported_report() {
    let footprint = Footprint {
        files: 2,
        distinct_files: 1,
        logical_bytes: 6,
        distinct_bytes: 3,
        entry_name_bytes: 128,
        physical: None,
    };
    let lines = format_report(&footprint);
    assert!(lines.contains(&"duplicate_entries=1".to_owned()));
    assert!(lines.contains(&"duplicate_bytes=3".to_owned()));
    assert!(lines.contains(&"physical_metrics=unsupported".to_owned()));
    assert!(
        !lines
            .iter()
            .any(|line| line.starts_with("allocated_bytes="))
    );
}

#[test]
fn rejects_mixed_storage_modes_and_changed_inode_sizes() {
    check_inconsistent_inode_state();
}

fn check_inconsistent_inode_state() {
    let mut acc = Accumulator::default();
    let sample = sample(1, 1, 1, 4096);
    acc.check_physical_mode(Path::new("a"), true).unwrap();
    assert!(acc.check_physical_mode(Path::new("b"), false).is_err());
    acc.record_new_content(64, 5, Digest::of(b"hello"), Some(sample));
    assert!(
        acc.record_existing_inode(Path::new("b"), 64, 6, sample)
            .is_err()
    );
}

#[test]
fn rejects_incomplete_snapshots() {
    check_incomplete();
}

fn check_incomplete() {
    let scratch = Scratch::new();
    assert_eq!(command(&[]).unwrap_err().code, 2);
    assert!(measure(scratch.path()).is_err());
    scratch.write(&"a".repeat(64), "ok");
    scratch.write(".tmp-instance", "partial");
    assert!(measure(scratch.path()).is_err());
    let empty = Scratch::new();
    empty.write(&"b".repeat(64), "");
    assert!(measure(empty.path()).is_err());
}

#[test]
fn rejects_nested_directories() {
    check_directory();
}

fn check_directory() {
    let scratch = Scratch::new();
    scratch.write(&format!("{}/child", "a".repeat(64)), "data");
    assert!(measure(scratch.path()).is_err());
}

#[cfg(unix)]
#[test]
fn rejects_symlinked_entries() {
    check_link();
}

#[cfg(unix)]
fn check_link() {
    let scratch = Scratch::new();
    let original = "a".repeat(64);
    scratch.write(&original, "bytes");
    let link = scratch.path().join("b".repeat(64));
    std::os::unix::fs::symlink(original, link).unwrap();
    assert!(measure(scratch.path()).is_err());
}

#[cfg(unix)]
#[test]
fn measures_real_hard_links_and_separate_copies() {
    check_real_hard_links();
}

#[cfg(unix)]
fn check_real_hard_links() {
    let scratch = Scratch::new();
    let first = "0".repeat(64);
    let linked = "1".repeat(64);
    let copied = "2".repeat(64);
    scratch.write(&first, "same-payload");
    std::fs::hard_link(scratch.path().join(&first), scratch.path().join(&linked)).unwrap();
    scratch.write(&copied, "same-payload");
    let footprint = measure(scratch.path()).unwrap();
    let phys = footprint.physical.expect("unix reports physical metrics");
    assert_eq!(footprint.files, 3);
    assert_eq!(footprint.distinct_files, 1);
    assert_eq!(footprint.logical_bytes, 36);
    assert_eq!(footprint.distinct_bytes, 12);
    assert_eq!(phys.unique_inodes, 2);
    assert_eq!(phys.external_link_inodes, 0);
    assert_eq!(phys.unique_logical_bytes, 24);
    assert!(phys.allocated_bytes >= phys.distinct_allocated_bytes);
}

fn sample(device: u64, node: u64, links: u64, allocated_bytes: u64) -> StorageSample {
    StorageSample {
        identity: FileIdentity::from_parts(device, node),
        links,
        allocated_bytes,
    }
}

#[test]
fn excludes_externally_linked_inodes_from_reclaimable_bytes() {
    check_external_link_reclaimable();
}

fn check_external_link_reclaimable() {
    let payload = Digest::of(b"shared");
    let mut both_ext = Accumulator::default();
    both_ext.check_physical_mode(Path::new("s"), true).unwrap();
    both_ext.record_new_content(64, 100, payload, Some(sample(1, 1, 2, 4096)));
    both_ext.record_new_content(64, 100, payload, Some(sample(1, 2, 2, 4096)));
    let foot_a = both_ext.finalize(Path::new("s")).unwrap();
    let phys_a = foot_a.physical.as_ref().unwrap();
    assert_eq!(phys_a.external_link_inodes, 2);
    assert_eq!(phys_a.distinct_allocated_bytes, 4096);
    assert_eq!(phys_a.reclaimable_logical_bytes, 0);
    assert_eq!(phys_a.reclaimable_allocated_bytes, 0);
    let lines_a = format_report(&foot_a);
    assert!(lines_a.contains(&"break_even_logical_bytes_per_file=0".to_owned()));
    assert!(lines_a.contains(&"break_even_allocated_bytes_per_file=0".to_owned()));

    let mut mixed = Accumulator::default();
    mixed.check_physical_mode(Path::new("s"), true).unwrap();
    mixed.record_new_content(64, 100, payload, Some(sample(1, 3, 2, 8192)));
    mixed.record_new_content(64, 100, payload, Some(sample(1, 4, 1, 4096)));
    let phys_b = mixed.finalize(Path::new("s")).unwrap().physical.unwrap();
    assert_eq!(phys_b.external_link_inodes, 1);
    assert_eq!(phys_b.allocated_bytes, 12_288);
    assert_eq!(phys_b.distinct_allocated_bytes, 4096);
    assert_eq!(phys_b.reclaimable_logical_bytes, 100);
    assert_eq!(phys_b.reclaimable_allocated_bytes, 4096);
}

#[test]
fn tracks_revisited_inode_allocation_growth_without_false_savings() {
    check_revisited_inode_alloc_growth();
}

fn check_revisited_inode_alloc_growth() {
    let mut acc = Accumulator::default();
    acc.check_physical_mode(Path::new("s"), true).unwrap();
    acc.record_new_content(64, 100, Digest::of(b"grow"), Some(sample(1, 7, 2, 4096)));
    let second = sample(1, 7, 2, 8192);
    assert!(
        acc.record_existing_inode(Path::new("s"), 64, 100, second)
            .unwrap()
    );
    let phys = acc.finalize(Path::new("s")).unwrap().physical.unwrap();
    assert_eq!(phys.unique_inodes, 1);
    assert_eq!(phys.external_link_inodes, 0);
    assert_eq!(phys.allocated_bytes, 8192);
    assert_eq!(phys.distinct_allocated_bytes, 8192);
    assert_eq!(phys.reclaimable_logical_bytes, 0);
    assert_eq!(phys.reclaimable_allocated_bytes, 0);
}

#[test]
fn uses_smallest_internal_allocation_for_duplicate_inodes() {
    check_smallest_internal_allocation();
}

fn check_smallest_internal_allocation() {
    let payload = Digest::of(b"dup");
    let mut acc = Accumulator::default();
    acc.check_physical_mode(Path::new("s"), true).unwrap();
    acc.record_new_content(64, 100, payload, Some(sample(1, 8, 1, 8192)));
    acc.record_new_content(64, 100, payload, Some(sample(1, 9, 1, 4096)));
    let phys = acc.finalize(Path::new("s")).unwrap().physical.unwrap();
    assert_eq!(phys.allocated_bytes, 12_288);
    assert_eq!(phys.distinct_allocated_bytes, 4096);
    assert_eq!(phys.reclaimable_logical_bytes, 100);
    assert_eq!(phys.reclaimable_allocated_bytes, 8192);
}

#[test]
fn rejects_inodes_with_fewer_reported_links_than_observed() {
    check_fewer_reported_links();
}

fn check_fewer_reported_links() {
    let payload = Digest::of(b"link");
    let mut over = Accumulator::default();
    over.check_physical_mode(Path::new("s"), true).unwrap();
    let s = sample(1, 11, 2, 4096);
    over.record_new_content(64, 10, payload, Some(s));
    over.record_existing_inode(Path::new("s"), 64, 10, s)
        .unwrap();
    over.record_existing_inode(Path::new("s"), 64, 10, s)
        .unwrap();
    assert!(over.finalize(Path::new("s")).is_err());

    let mut zero = Accumulator::default();
    zero.check_physical_mode(Path::new("s"), true).unwrap();
    zero.record_new_content(64, 10, payload, Some(sample(1, 12, 0, 4096)));
    assert!(zero.finalize(Path::new("s")).is_err());
}

#[test]
fn rejects_mismatched_stream_length() {
    check_stream_len_mismatch();
}

fn check_stream_len_mismatch() {
    assert!(verify_stream_len(Path::new("f"), 5, 6).is_err());
    assert!(verify_stream_len(Path::new("f"), 6, 5).is_err());
    assert!(verify_stream_len(Path::new("f"), 6, 6).is_ok());
}
