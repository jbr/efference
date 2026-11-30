use super::*;

/// The row count behind `erase` measures what the screen shows: the prompter's
/// own color escapes take no columns, and a wide character takes two.
#[test]
fn visible_width_skips_escapes_and_counts_display_columns() {
    let painted = format!("{} {}", "✓".green(), "Set up ~/code now?".bold());
    assert_eq!(visible_width(&painted), 20);
    assert_eq!(visible_width("日本"), 4);
    assert_eq!(visible_width(""), 0);
}

fn key(code: KeyCode, modifiers: KeyModifiers) -> Event {
    Event::Key(KeyEvent::new(code, modifiers))
}

fn menu(choices: &[Choice]) -> Menu<'_> {
    Menu {
        choices,
        selectable: (0..choices.len())
            .filter(|index| choices[*index].unavailable.is_none())
            .collect(),
        at: 0,
    }
}

fn drawn(buf: &Buffer, area: Rect) -> Vec<String> {
    (0..area.height)
        .map(|y| {
            (0..area.width)
                .map(|x| buf[(x, y)].symbol())
                .collect::<String>()
                .trim_end()
                .to_string()
        })
        .collect()
}

fn styles() -> Styles {
    prompt_styles(false).unwrap()
}

/// The menu uses the list's keys: Ctrl-N and Ctrl-P move, the selection skips
/// what is unavailable, and Enter answers with the choice's index.
#[test]
fn a_menu_moves_with_the_lists_keys_and_skips_unavailable_choices() {
    let choices = [
        Choice::new("one"),
        Choice::new("two").unavailable("no"),
        Choice::new("three"),
    ];
    let mut menu = menu(&choices);
    assert!(matches!(
        menu.step(&key(KeyCode::Char('n'), KeyModifiers::CONTROL)),
        Step::Continue
    ));
    assert!(matches!(
        menu.step(&key(KeyCode::Enter, KeyModifiers::NONE)),
        Step::Done(2)
    ));
    menu.step(&key(KeyCode::Char('p'), KeyModifiers::CONTROL));
    assert!(matches!(
        menu.step(&key(KeyCode::Enter, KeyModifiers::NONE)),
        Step::Done(0)
    ));
    menu.step(&key(KeyCode::Char('j'), KeyModifiers::NONE));
    menu.step(&key(KeyCode::Down, KeyModifiers::NONE));
    menu.step(&key(KeyCode::Char('k'), KeyModifiers::NONE));
    assert_eq!(menu.selectable[menu.at], 0);
}

/// A number selects that choice when it can be picked; `0` and an unavailable
/// choice's number leave the selection where it was.
#[test]
fn a_menu_takes_numbers_for_choices_that_can_be_picked() {
    let choices = [
        Choice::new("one"),
        Choice::new("two").unavailable("no"),
        Choice::new("three"),
    ];
    let mut menu = menu(&choices);
    menu.step(&key(KeyCode::Char('3'), KeyModifiers::NONE));
    assert_eq!(menu.selectable[menu.at], 2);
    menu.step(&key(KeyCode::Char('2'), KeyModifiers::NONE));
    menu.step(&key(KeyCode::Char('0'), KeyModifiers::NONE));
    assert_eq!(menu.selectable[menu.at], 2);
}

#[test]
fn escape_and_control_c_cancel_a_menu() {
    let choices = [Choice::new("one")];
    let mut menu = menu(&choices);
    assert!(matches!(
        menu.step(&key(KeyCode::Esc, KeyModifiers::NONE)),
        Step::Cancel
    ));
    assert!(matches!(
        menu.step(&key(KeyCode::Char('c'), KeyModifiers::CONTROL)),
        Step::Cancel
    ));
}

/// A detail is cut where the terminal ends, and an unavailable choice shows its
/// reason on a dim row.
#[test]
fn a_menu_draws_a_cut_detail_and_the_reason_for_an_unavailable_choice() {
    let choices = [
        Choice::new("Anthropic").detail("an API key for api.anthropic.com and nothing else"),
        Choice::new("Other").unavailable("not on this machine"),
    ];
    let area = Rect::new(0, 0, 40, 6);
    let mut buf = Buffer::empty(area);
    menu(&choices).render("Which provider?", &mut buf, area, styles());
    let lines = drawn(&buf, area);
    assert_eq!(lines[0], "? Which provider?");
    assert_eq!(lines[1], "❯ Anthropic  an API key for api.anthrop…");
    assert_eq!(lines[2], "  Other      (not on this machine)");
    assert!(lines[4].contains("enter picks"), "{lines:?}");
}

/// Typing edits with the composer's bindings, Enter accepts, and a paste drops
/// its newlines.
#[test]
fn a_text_prompt_edits_with_the_shared_line_and_accepts_on_enter() {
    let mut line = Line::new("");
    for c in "foo bar".chars() {
        edit_line(&mut line, key(KeyCode::Char(c), KeyModifiers::NONE));
    }
    edit_line(&mut line, key(KeyCode::Char('w'), KeyModifiers::CONTROL));
    edit_line(&mut line, Event::Paste("baz\nqux".into()));
    assert_eq!(line.text(), "foo bazqux");
    edit_line(&mut line, key(KeyCode::Char('a'), KeyModifiers::CONTROL));
    edit_line(&mut line, key(KeyCode::Char('k'), KeyModifiers::CONTROL));
    assert_eq!(line.text(), "");
    assert!(matches!(
        edit_line(&mut line, key(KeyCode::Enter, KeyModifiers::NONE)),
        Step::Done(())
    ));
    assert!(matches!(
        edit_line(&mut line, key(KeyCode::Esc, KeyModifiers::NONE)),
        Step::Cancel
    ));
}

/// A secret is drawn as the mask and never as its characters, however it was
/// entered, and the default of a text prompt shows only while the line is empty.
#[test]
fn a_secret_line_is_drawn_masked_and_a_default_only_while_empty() {
    let mut secret = Line::new("");
    edit_line(&mut secret, Event::Paste("sk-ant-PLAINTEXT".into()));
    let area = Rect::new(0, 0, 40, 3);
    let mut buf = Buffer::empty(area);
    let frame = PromptFrame {
        question: "API key",
        input: Some(PromptInput {
            line: &secret,
            mask: Some('•'),
            placeholder: "",
        }),
        keys: "enter accepts",
    };
    inline_prompt::render(&frame, &mut buf, area, styles());
    let lines = drawn(&buf, area);
    assert_eq!(lines[1], format!("  {}▏", "•".repeat(16)));
    assert!(!lines.join("\n").contains("PLAINTEXT"));

    let empty = Line::new("");
    let mut buf = Buffer::empty(area);
    let frame = PromptFrame {
        question: "Name",
        input: Some(PromptInput {
            line: &empty,
            mask: None,
            placeholder: "anthropic",
        }),
        keys: "enter accepts",
    };
    inline_prompt::render(&frame, &mut buf, area, styles());
    assert_eq!(drawn(&buf, area)[1], "  ▏anthropic");
}

/// A question wider than the terminal continues on indented rows, and the
/// viewport is sized for them.
#[test]
fn a_long_question_wraps_and_the_viewport_has_room_for_it() {
    let question = "Paste the key now to check it and browse models? It is sent to the provider and not saved.";
    assert_eq!(inline_prompt::height(question, 40, false), 4);
    let area = Rect::new(0, 0, 40, 4);
    let mut buf = Buffer::empty(area);
    let frame = PromptFrame {
        question,
        input: None,
        keys: "y yes · n no",
    };
    inline_prompt::render(&frame, &mut buf, area, styles());
    assert_eq!(
        drawn(&buf, area),
        [
            "? Paste the key now to check it and",
            "  browse models? It is sent to the",
            "  provider and not saved.",
            "  y yes · n no",
        ]
        .map(String::from)
    );
}
