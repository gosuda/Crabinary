#[test]
fn value_is_seven() {
    check_value();
}

fn check_value() {
    assert_eq!(app::value(), 7);
}
