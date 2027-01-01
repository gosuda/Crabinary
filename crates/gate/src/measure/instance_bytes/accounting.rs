//! Pure duplication, hard-link, and allocated-block accounting for `instance-bytes`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use platform::artifact::{FileIdentity, FileStorage};
use receipt::digest::Digest;

use crate::failure::Failure;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct StorageSample {
    pub(super) identity: FileIdentity,
    pub(super) links: u64,
    pub(super) allocated_bytes: u64,
}

impl StorageSample {
    pub(super) fn from_file_storage(storage: FileStorage) -> Self {
        Self {
            identity: storage.identity(),
            links: storage.links(),
            allocated_bytes: storage.allocated_bytes(),
        }
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct PhysicalFootprint {
    pub(super) unique_inodes: usize,
    pub(super) external_link_inodes: usize,
    pub(super) unique_logical_bytes: u128,
    pub(super) reclaimable_logical_bytes: u128,
    pub(super) allocated_bytes: u128,
    pub(super) distinct_allocated_bytes: u128,
    pub(super) reclaimable_allocated_bytes: u128,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Footprint {
    pub(super) files: usize,
    pub(super) distinct_files: usize,
    pub(super) logical_bytes: u128,
    pub(super) distinct_bytes: u128,
    pub(super) entry_name_bytes: u128,
    pub(super) physical: Option<PhysicalFootprint>,
}

struct InodeState {
    content: (u128, Digest),
    links_reported: u64,
    links_seen: u64,
    allocated_bytes: u64,
}

#[derive(Default)]
pub(super) struct Accumulator {
    seen: BTreeSet<(u128, Digest)>,
    inodes: BTreeMap<FileIdentity, InodeState>,
    physical_mode: Option<bool>,
    footprint: Footprint,
}

impl Accumulator {
    pub(super) fn check_physical_mode(
        &mut self,
        path: &Path,
        has_storage: bool,
    ) -> Result<(), Failure> {
        match self.physical_mode {
            None => {
                self.physical_mode = Some(has_storage);
                Ok(())
            }
            Some(mode) if mode == has_storage => Ok(()),
            Some(_) => Err(Failure::at(path, "inconsistent host storage metadata")),
        }
    }

    pub(super) fn record_existing_inode(
        &mut self,
        path: &Path,
        name_len: u128,
        expected_len: u128,
        sample: StorageSample,
    ) -> Result<bool, Failure> {
        let Some(existing) = self.inodes.get_mut(&sample.identity) else {
            return Ok(false);
        };
        if existing.content.0 != expected_len {
            return Err(Failure::at(path, "instance file changed during scan"));
        }
        existing.links_seen = existing.links_seen.saturating_add(1);
        existing.links_reported = existing.links_reported.max(sample.links);
        existing.allocated_bytes = existing.allocated_bytes.max(sample.allocated_bytes);
        self.footprint.files += 1;
        self.footprint.logical_bytes += existing.content.0;
        self.footprint.entry_name_bytes += name_len;
        Ok(true)
    }

    pub(super) fn record_new_content(
        &mut self,
        name_len: u128,
        size: u128,
        digest: Digest,
        storage: Option<StorageSample>,
    ) {
        let content = (size, digest);
        self.footprint.files += 1;
        self.footprint.logical_bytes += size;
        self.footprint.entry_name_bytes += name_len;
        if self.seen.insert(content) {
            self.footprint.distinct_bytes += size;
        }
        if let Some(sample) = storage {
            self.inodes.insert(
                sample.identity,
                InodeState {
                    content,
                    links_reported: sample.links,
                    links_seen: 1,
                    allocated_bytes: sample.allocated_bytes,
                },
            );
        }
    }

    pub(super) fn finalize(mut self, root: &Path) -> Result<Footprint, Failure> {
        if self.footprint.files == 0 {
            return Err(Failure::at(root, "empty instance snapshot"));
        }
        self.footprint.distinct_files = self.seen.len();
        if self.physical_mode == Some(true) {
            self.footprint.physical = Some(self.physical_footprint(root)?);
        }
        Ok(self.footprint)
    }

    fn physical_footprint(&self, root: &Path) -> Result<PhysicalFootprint, Failure> {
        let mut phys = PhysicalFootprint {
            unique_inodes: self.inodes.len(),
            ..PhysicalFootprint::default()
        };
        let mut groups: BTreeMap<(u128, Digest), ContentGroup> = BTreeMap::new();
        for inode in self.inodes.values() {
            record_inode_group(root, inode, &mut phys, &mut groups)?;
        }
        for group in groups.into_values() {
            phys.distinct_allocated_bytes += group.min_any_allocated.unwrap_or(0);
            let (rec_logical, rec_alloc) = group.reclaimable();
            phys.reclaimable_logical_bytes += rec_logical;
            phys.reclaimable_allocated_bytes += rec_alloc;
        }
        Ok(phys)
    }
}

fn record_inode_group(
    root: &Path,
    inode: &InodeState,
    phys: &mut PhysicalFootprint,
    groups: &mut BTreeMap<(u128, Digest), ContentGroup>,
) -> Result<(), Failure> {
    if inode.links_reported < inode.links_seen {
        return Err(Failure::at(root, "instance entry changed during scan"));
    }
    let alloc = u128::from(inode.allocated_bytes);
    let external = inode.links_reported > inode.links_seen;
    phys.unique_logical_bytes += inode.content.0;
    phys.allocated_bytes += alloc;
    phys.external_link_inodes += usize::from(external);
    groups
        .entry(inode.content)
        .or_default()
        .observe(inode.content.0, alloc, external);
    Ok(())
}

#[derive(Default)]
struct ContentGroup {
    size: u128,
    has_external: bool,
    internal_count: u64,
    internal_allocated: u128,
    min_internal_allocated: Option<u128>,
    min_any_allocated: Option<u128>,
}

impl ContentGroup {
    fn observe(&mut self, size: u128, allocated: u128, external: bool) {
        self.size = size;
        self.min_any_allocated = Some(
            self.min_any_allocated
                .map_or(allocated, |m| m.min(allocated)),
        );
        if external {
            self.has_external = true;
            return;
        }
        self.internal_count += 1;
        self.internal_allocated += allocated;
        self.min_internal_allocated = Some(
            self.min_internal_allocated
                .map_or(allocated, |m| m.min(allocated)),
        );
    }

    fn reclaimable(self) -> (u128, u128) {
        if self.has_external {
            return (
                self.size * u128::from(self.internal_count),
                self.internal_allocated,
            );
        }
        if self.internal_count <= 1 {
            return (0, 0);
        }
        let retained_alloc = self.min_internal_allocated.unwrap_or(0);
        debug_assert!(self.internal_allocated >= retained_alloc);
        (
            self.size * u128::from(self.internal_count - 1),
            self.internal_allocated.saturating_sub(retained_alloc),
        )
    }
}

pub(super) fn format_report(result: &Footprint) -> Vec<String> {
    debug_assert!(result.files >= result.distinct_files);
    debug_assert!(result.logical_bytes >= result.distinct_bytes);
    let duplicate_entries = result.files.saturating_sub(result.distinct_files);
    let duplicate_bytes = result.logical_bytes.saturating_sub(result.distinct_bytes);
    let mut lines = vec![
        format!("files={}", result.files),
        format!("distinct_files={}", result.distinct_files),
        format!("duplicate_entries={duplicate_entries}"),
        format!("logical_bytes={}", result.logical_bytes),
        format!("distinct_bytes={}", result.distinct_bytes),
        format!("duplicate_bytes={duplicate_bytes}"),
        format!("entry_name_bytes={}", result.entry_name_bytes),
    ];
    match &result.physical {
        Some(phys) => append_physical_lines(&mut lines, result, phys),
        None => lines.push("physical_metrics=unsupported".to_owned()),
    }
    lines
}

fn append_physical_lines(lines: &mut Vec<String>, result: &Footprint, phys: &PhysicalFootprint) {
    let files = u128::try_from(result.files).unwrap_or(u128::MAX);
    debug_assert!(result.files >= phys.unique_inodes);
    debug_assert!(result.logical_bytes >= phys.unique_logical_bytes);
    let hard_linked_files = result.files.saturating_sub(phys.unique_inodes);
    let hard_link_saved = result
        .logical_bytes
        .saturating_sub(phys.unique_logical_bytes);
    let reclaimable_logical = phys.reclaimable_logical_bytes;
    let reclaimable_alloc = phys.reclaimable_allocated_bytes;
    lines.extend([
        format!("unique_inodes={}", phys.unique_inodes),
        format!("hard_linked_files={hard_linked_files}"),
        format!("external_link_inodes={}", phys.external_link_inodes),
        format!("unique_logical_bytes={}", phys.unique_logical_bytes),
        format!("hard_link_saved_bytes={hard_link_saved}"),
        format!("reclaimable_logical_bytes={reclaimable_logical}"),
        format!("allocated_bytes={}", phys.allocated_bytes),
        format!("distinct_allocated_bytes={}", phys.distinct_allocated_bytes),
        format!("reclaimable_allocated_bytes={reclaimable_alloc}"),
        format!(
            "break_even_logical_bytes_per_file={}",
            reclaimable_logical / files
        ),
        format!(
            "break_even_allocated_bytes_per_file={}",
            reclaimable_alloc / files
        ),
    ]);
}
