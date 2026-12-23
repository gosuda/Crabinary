pub fn add(left: u64, right: u64) -> u64 {
    left + right
}

#[cfg(test)]
mod tests {
    use super::add;

    fn check_adds() {
        assert_eq!(add(2, 2), 4);
    }

    #[test]
    fn adds() {
        check_adds();
    }
}
