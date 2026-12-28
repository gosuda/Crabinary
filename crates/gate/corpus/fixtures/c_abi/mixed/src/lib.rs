#[unsafe(no_mangle)]
pub extern "C" fn rust_mul(a: i32, b: i32) -> i32 {
    a.wrapping_mul(b)
}

unsafe extern "C" {
    fn c_add(a: i32, b: i32) -> i32;
    fn c_chain(a: i32, b: i32) -> i32;
}

pub fn call_c(a: i32, b: i32) -> i32 {
    // SAFETY: c_add is defined by the linked C object and takes two i32 by value.
    unsafe { c_add(a, b) }
}

pub fn call_chain(a: i32, b: i32) -> i32 {
    // SAFETY: c_chain is defined by the linked C object and calls rust_mul with the same arguments.
    unsafe { c_chain(a, b) }
}

#[cfg(test)]
mod tests {
    fn check_paths() {
        assert_eq!(super::call_c(2, 3), 5);
        assert_eq!(super::call_chain(4, 5), 29);
    }

    #[test]
    fn both_directions_agree() {
        check_paths();
    }
}
