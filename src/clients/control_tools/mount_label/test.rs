use super::*;

/// A Claude Code mount with a session id keeps one pair across connections, derived from
/// the id without ever echoing it.
#[test]
fn a_claude_code_session_keeps_one_pair_across_connections() {
    let first = name(Some("claude-code".into()), Some("session-abc"));
    let second = name(Some("claude-code".into()), Some("session-abc"));
    assert_eq!(first, second);
    assert!(first.starts_with("claude-code/"), "{first}");
    assert!(!first.contains("session-abc"), "{first}");
    let digest: [u8; 32] = Sha256::digest(b"session-abc").into();
    assert_eq!(
        first,
        format!("claude-code/{}", slug::pair_from_digest(&digest))
    );
}

/// A client that is not Claude Code gets a fresh pair even when a session id is present,
/// and an empty id is ignored.
#[test]
fn another_client_gets_a_fresh_pair() {
    let label = name(Some("gemini-cli".into()), Some("session-abc"));
    assert!(label.starts_with("gemini-cli/"), "{label}");
    assert!(!label.contains("session-abc"), "{label}");
    let pair = label.strip_prefix("gemini-cli/").unwrap();
    assert_eq!(pair.matches('-').count(), 1, "{pair}");

    // An id that is only whitespace is treated as absent: the pair is fresh, not derived.
    let without = name(Some("claude-code".into()), Some("   "));
    assert!(without.starts_with("claude-code/"), "{without}");
    let pair = without.strip_prefix("claude-code/").unwrap();
    assert_eq!(pair.matches('-').count(), 1, "{pair}");
}

/// A mount that reported no client name is labelled by its pair alone; a reported name is
/// cleaned the way the host cleans labels.
#[test]
fn a_mount_without_a_reported_name_is_just_a_pair() {
    let label = name(None, None);
    assert!(!label.contains('/'), "{label}");
    assert_eq!(label.matches('-').count(), 1, "{label}");

    let cleaned = name(Some("claude\u{7}code".into()), None);
    assert!(cleaned.starts_with("claudecode/"), "{cleaned}");
}

/// The harness half is held to `[a-z0-9-]`, so a display name with spaces or punctuation
/// cannot pass for the address separator a reader splits an `mcp[…]` attribution on.
#[test]
fn the_harness_half_is_held_to_the_label_alphabet() {
    let label = name(Some("Claude Code".into()), Some("session-abc"));
    assert!(label.starts_with("claude-code/"), "{label}");
    assert!(!label.contains(' '), "{label}");
    // The sanitized name still identifies Claude Code, so the pair stays derived.
    assert_eq!(label, name(Some("Claude Code".into()), Some("session-abc")));

    // A tab is dropped by `participant_label`, so this input exercises the separator rule
    // on the name as that normalization leaves it.
    let label = name(Some("My  Cool_Client!".into()), None);
    let (harness, _) = label.split_once('/').expect("a labelled name");
    assert_eq!(harness, "my-cool-client", "{label}");
    assert!(
        harness
            .chars()
            .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-'),
        "{harness}"
    );
}

/// A harness name too long for the label bound gives way to the pair, which stays intact.
#[test]
fn a_long_harness_gives_way_to_the_pair() {
    let harness = "x".repeat(PARTICIPANT_LABEL_MAX_CHARS * 2);
    let label = name(Some(harness), None);
    assert!(
        label.chars().count() <= PARTICIPANT_LABEL_MAX_CHARS,
        "{} chars: {label}",
        label.chars().count()
    );
    let (_, pair) = label
        .rsplit_once('/')
        .expect("the pair stays after the slash");
    assert_eq!(pair.matches('-').count(), 1, "{pair}");
}
