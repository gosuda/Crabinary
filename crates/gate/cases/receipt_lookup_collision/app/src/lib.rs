pub fn combined() -> (u32, u32) {
    (dup_a::value(), dup_b::value())
}

#[cfg(test)]
mod tests {
    #[test]
    fn combined_distinguishes_both_dups() {
        check_combined();
    }

    fn check_combined() { assert_eq!(super::combined(), (1, 2)); }
}
