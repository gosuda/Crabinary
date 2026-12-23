fn main() {
    // SAFETY: a no-op asm instruction has no memory or register preconditions.
    unsafe {
        std::arch::asm!("nop");
    }
}
