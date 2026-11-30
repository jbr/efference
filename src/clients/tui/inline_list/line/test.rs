use super::*;

#[test]
fn a_view_marks_the_caret_and_masks_every_character() {
    let line = Line::new("abc");
    assert_eq!(line.view(None, 20), "abc▏");
    assert_eq!(line.view(Some('•'), 20), "•••▏");
}

#[test]
fn a_view_wider_than_the_line_keeps_the_caret_in_sight() {
    let mut line = Line::new("0123456789");
    assert_eq!(line.view(None, 6), "56789▏");
    line.handle_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL));
    assert_eq!(line.view(None, 6), "▏01234");
}
