pub fn relocation_fits(offset: u64, length: u64) -> bool {
    if length < 8 {
        false
    } else {
        offset <= length - 8
    }
}
