use super::*;

/// A Claude Code mount with a session id keeps one pair across connections, derived from
/// the id without ever echoing it.
#[test]
fn a_claude_code_session_keeps_one_pair_across_connections() {
    let first = propose_with(Some("claude-code".into()), Some("session-abc"));
    let second = propose_with(Some("claude-code".into()), Some("session-abc"));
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
    let label = propose_with(Some("gemini-cli".into()), Some("session-abc"));
    assert!(label.starts_with("gemini-cli/"), "{label}");
    assert!(!label.contains("session-abc"), "{label}");
    let pair = label.strip_prefix("gemini-cli/").unwrap();
    assert_eq!(pair.matches('-').count(), 1, "{pair}");

    // An id that is only whitespace is treated as absent: the pair is fresh, not derived.
    let without = propose_with(Some("claude-code".into()), Some("   "));
    assert!(without.starts_with("claude-code/"), "{without}");
    let pair = without.strip_prefix("claude-code/").unwrap();
    assert_eq!(pair.matches('-').count(), 1, "{pair}");
}

/// A client that reported no usable name proposes an address under the fallback harness, so
/// every mount has a `/`-separated address the host can claim and a peer can name.
#[test]
fn a_mount_without_a_reported_name_falls_back_to_mcp() {
    let label = propose_with(None, None);
    assert!(label.starts_with("mcp/"), "{label}");
    let pair = label.strip_prefix("mcp/").unwrap();
    assert_eq!(pair.matches('-').count(), 1, "{pair}");

    // A control character is a non-alphanumeric run like any other: it becomes one hyphen.
    let cleaned = propose_with(Some("claude\u{7}code".into()), None);
    assert!(cleaned.starts_with("claude-code/"), "{cleaned}");
}

/// The harness half is held to `[a-z0-9-]`, so a reported name with spaces or punctuation
/// cannot pass for the separator that tells a mount's address apart from a session id.
#[test]
fn the_harness_half_is_held_to_the_address_alphabet() {
    let label = propose_with(Some("Claude Code".into()), Some("session-abc"));
    assert!(label.starts_with("claude-code/"), "{label}");
    assert!(!label.contains(' '), "{label}");
    // The sanitized name still identifies Claude Code, so the pair stays derived.
    assert_eq!(
        label,
        propose_with(Some("Claude Code".into()), Some("session-abc"))
    );

    // Non-alphanumeric runs collapse to one hyphen rather than reaching the address.
    let label = propose_with(Some("My  Cool_Client!".into()), None);
    let (harness, _) = label.split_once('/').expect("a harnessed address");
    assert_eq!(harness, "my-cool-client", "{label}");
    assert!(
        harness
            .chars()
            .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-'),
        "{harness}"
    );
}

/// A harness name too long for the address bound gives way to the pair, which stays intact.
#[test]
fn a_long_harness_gives_way_to_the_pair() {
    let harness = "x".repeat(crate::protocol::rooms::MOUNT_ADDRESS_MAX_CHARS * 2);
    let label = propose_with(Some(harness), None);
    assert!(
        label.chars().count() <= crate::protocol::rooms::MOUNT_ADDRESS_MAX_CHARS,
        "{} chars: {label}",
        label.chars().count()
    );
    let (_, pair) = label
        .rsplit_once('/')
        .expect("the pair stays after the slash");
    assert_eq!(pair.matches('-').count(), 1, "{pair}");
}
