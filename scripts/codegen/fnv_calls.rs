//! Give the inline-only FNV crate two out-of-line entry points.
#![no_std]
#![forbid(unsafe_code)]

#[path = "../../vendor/fnv/lib.rs"]
mod fnv;

use core::hash::Hasher;
use fnv::FnvHasher;

#[inline(never)]
pub fn hash(input: &[u8]) -> u64 {
    let mut state = FnvHasher::default();
    state.write(input);
    state.finish()
}

#[inline(never)]
pub fn append(key: u64, input: &[u8]) -> u64 {
    let mut state = FnvHasher::with_key(key);
    state.write(input);
    state.finish()
}
