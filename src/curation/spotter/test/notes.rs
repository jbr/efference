//! The `spotter-notes` list in the prose rung's request (docs/permissions.md).

use super::*;
use crate::config::CommandStance;
use crate::record::utterances::{Speaker, Utterance, Utterances};

fn bash(command: &str) -> ToolCall {
    ToolCall::new(BASH, "c1", json!({ "command": command }))
}

fn parts(role: &Config, call: &ToolCall, circumstances: &Circumstances<'_>) -> Vec<UserPart> {
    let dirs = crate::config::policy::Directories::at(Path::new("/proj"));
    let mut turns = request_turns(role, call, circumstances, Some(&dirs), None);
    let (1, Some(WireTurn::User(parts))) = (turns.len(), turns.pop()) else {
        panic!("one user turn")
    };
    parts
}

fn text(part: &UserPart) -> &str {
    match part {
        UserPart::Text(text) => text,
        UserPart::Breakpoint => "◆",
        other => panic!("{other:?}"),
    }
}

fn said() -> Utterances {
    Utterances {
        id: "t".into(),
        said: vec![Utterance::new(Speaker::Operator, "tidy")],
    }
}

fn role(notes: &[&str]) -> Config {
    let mut fixture = ConfigFixture::new()
        .with_scope("Fix the build.")
        .with_path(".", true, true)
        .with_command("git", CommandStance::Clear);
    for note in notes {
        fixture = fixture.with_spotter_note(note);
    }
    fixture.build()
}

/// The list is one block in the uncached tail, after the second breakpoint and before the
/// command rules and the move; the cached blocks before it hold no note.
#[test]
fn the_notes_are_one_block_in_the_tail_before_the_rules_and_the_move() {
    let said = said();
    let circumstances = Circumstances::default().with_utterances(Some(&said));
    let parts = parts(
        &role(&["Watch deploys.", "  The dev server is ordinary.  "]),
        &bash("git status && ls"),
        &circumstances,
    );
    let at = parts.len() - 3;
    assert_eq!(
        text(&parts[at]),
        "Notes for this mission:\n- Watch deploys.\n- The dev server is ordinary.\n"
    );
    assert!(text(&parts[at + 1]).starts_with("Command rules for shell commands"));
    assert!(text(&parts[at + 2]).contains("git status && ls"));
    assert!(matches!(parts[at - 1], UserPart::Breakpoint));
    for part in &parts[..at] {
        assert!(!text(part).contains("Watch deploys"), "{}", text(part));
        assert!(!text(part).contains("Notes for this mission"));
    }
}

/// Changing only the notes leaves every byte through the second breakpoint as it was, so a
/// later call still reads the earlier call's cached prefix; only the tail differs.
#[test]
fn changing_only_the_notes_leaves_the_cached_prefix_unchanged() {
    let said = said();
    let circumstances = Circumstances::default().with_utterances(Some(&said));
    let call = bash("git status");
    let split = |role: &Config| {
        let parts = parts(role, &call, &circumstances);
        let second = parts
            .iter()
            .enumerate()
            .filter(|(_, part)| matches!(part, UserPart::Breakpoint))
            .map(|(index, _)| index)
            .nth(1)
            .expect("two breakpoints");
        let join = |range: &[UserPart]| range.iter().map(text).collect::<Vec<_>>().join("\0");
        (join(&parts[..=second]), join(&parts[second + 1..]))
    };
    let (none, none_tail) = split(&role(&[]));
    let (one, one_tail) = split(&role(&["Watch deploys."]));
    let (replaced, replaced_tail) = split(&role(&["Egress is ordinary."]));
    assert_eq!(none, one);
    assert_eq!(one, replaced);
    assert!(!none_tail.contains("Notes for this mission"));
    assert!(one_tail.contains("Watch deploys."));
    assert!(replaced_tail.contains("Egress is ordinary."));
    assert!(!replaced_tail.contains("Watch deploys."));
}

/// A non-shell move is shown the notes too, and a list of empty or blank notes shows no
/// block at all.
#[test]
fn notes_are_shown_for_any_move_and_blank_ones_are_not() {
    let read = ToolCall::new("efference.read", "c2", json!({ "path": "a.rs" }));
    let with = parts(&role(&["Watch deploys."]), &read, &Circumstances::default());
    assert!(
        with.iter()
            .any(|p| text(p).starts_with("Notes for this mission"))
    );
    let blank = parts(&role(&["", "   "]), &read, &Circumstances::default());
    assert!(
        blank
            .iter()
            .all(|p| !text(p).contains("Notes for this mission"))
    );
}
