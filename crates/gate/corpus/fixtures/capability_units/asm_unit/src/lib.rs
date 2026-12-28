core::arch::global_asm!(".globl asm_marker", "asm_marker:", "    ret");

unsafe extern "C" {
    fn asm_marker();
}

pub fn call_marker() {
    // SAFETY: the block above defines asm_marker as a bare return, and the call passes no arguments.
    unsafe { asm_marker() }
}
