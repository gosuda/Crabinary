pub fn library_asm() {
    // SAFETY: a no-op asm instruction has no memory or register preconditions.
    unsafe {
        std::arch::asm!("nop");
    }
}

pub fn call_macro() {
    probe_macro::make!();
}
