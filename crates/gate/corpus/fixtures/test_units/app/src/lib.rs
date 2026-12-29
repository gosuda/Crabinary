pub fn value() -> u32 {
    7
}

#[cfg(test)]
mod tests {
    fn check_value() {
        assert_eq!(super::value(), 7);
    }

    #[test]
    fn value_is_seven() {
        check_value();
    }
}
