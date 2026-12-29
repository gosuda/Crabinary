#[test]
fn combined_distinguishes_both_dups() {
    check_combined();
}
fn check_combined() { assert_eq!(app::combined(), (1, 2)); }
