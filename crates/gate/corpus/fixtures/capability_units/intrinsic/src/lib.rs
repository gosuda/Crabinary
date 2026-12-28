#[cfg(target_arch = "x86_64")]
pub fn pause() {
    // SAFETY: _mm_pause has no preconditions on x86_64.
    unsafe { core::arch::x86_64::_mm_pause() }
}
