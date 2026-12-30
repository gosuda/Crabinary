pub fn argument_counts_fit(variadic: bool, fixed: u64, count: u64, promoted: u64) -> bool {
    if promoted > count {
        false
    } else {
        fixed == count - promoted && (variadic || promoted == 0)
    }
}
