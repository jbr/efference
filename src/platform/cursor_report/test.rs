use super::*;

#[test]
fn a_report_is_one_based_on_the_wire_and_zero_based_here() {
    assert_eq!(parse(b"\x1b[12;5R"), Some((4, 11)));
    assert_eq!(parse(b"\x1b[1;1R"), Some((0, 0)));
}

#[test]
fn anything_else_is_not_a_report() {
    assert_eq!(parse(b"\x1b[A"), None);
    assert_eq!(parse(b"\x1b[1;2;3R"), None);
    assert_eq!(parse(b"\x1b[;R"), None);
    assert_eq!(parse(b"R"), None);
}
