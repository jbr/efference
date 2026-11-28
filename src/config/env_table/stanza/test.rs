use super::*;
use crate::config::env_table::EnvEntry;

/// One stdio stanza whose `env` map holds `pairs`.
fn stdio_server(pairs: &[(&str, &str)]) -> McpServerEntry {
    McpServerEntry {
        transport: McpTransport::Stdio {
            command: "server".to_string(),
            args: Vec::new(),
            env: pairs
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect(),
        },
        optional: false,
    }
}

fn servers(entry: McpServerEntry) -> BTreeMap<String, McpServerEntry> {
    BTreeMap::from([("github".to_string(), entry)])
}

/// A stanza env entry whose name the table masks and whose value clears the floor is
/// replaced by its marker, as the same literal under `[env]` would be.
#[test]
fn a_stanza_env_value_under_a_masked_name_joins_the_masker() {
    let policy = EnvPolicy::build_from(&BTreeMap::new(), &[]).policy;
    let literal = "ghp_0123456789abcdefghijklmnop";
    assert_eq!(
        policy.mask(literal),
        literal,
        "not a needle before the absorb"
    );
    let below = policy.absorb_mcp_env(
        &BTreeMap::new(),
        &servers(stdio_server(&[("GITHUB_TOKEN", literal)])),
    );
    assert!(below.is_empty(), "{below:?}");
    let masked = policy.mask(&format!("bad credentials: {literal}"));
    assert!(!masked.contains(literal), "{masked}");
    assert!(masked.contains("GITHUB_TOKEN"), "{masked}");
}

/// A value under the floor is not a needle (the variable is named, never the value), and a
/// name no rule masks leaves a long value in the clear.
#[test]
fn a_short_value_or_an_unmasked_name_is_left_alone() {
    let policy = EnvPolicy::build_from(&BTreeMap::new(), &[]).policy;
    let below = policy.absorb_mcp_env(
        &BTreeMap::new(),
        &servers(stdio_server(&[
            ("GITHUB_TOKEN", "short"),
            ("LOG_LEVEL", "a-long-plain-value-123456"),
        ])),
    );
    assert_eq!(below, ["GITHUB_TOKEN"]);
    assert_eq!(policy.mask("short"), "short");
    assert_eq!(
        policy.mask("a-long-plain-value-123456"),
        "a-long-plain-value-123456"
    );
    assert!(policy.masker().is_empty());
}

/// The operator's own `[env]` entry sets the rule for a stanza variable's name too: `mask = true`
/// masks a name no built-in glob matches, and `mask = false` leaves a `*_TOKEN` name alone.
#[test]
fn the_env_table_decides_a_stanza_variable_by_name() {
    let table = BTreeMap::from([
        (
            "SERVICE_PASS".to_string(),
            EnvEntry {
                mask: Some(true),
                ..EnvEntry::default()
            },
        ),
        (
            "PUBLIC_TOKEN".to_string(),
            EnvEntry {
                mask: Some(false),
                ..EnvEntry::default()
            },
        ),
    ]);
    // Built under an empty table, then absorbed under the edited one, as a config edit does.
    let policy = EnvPolicy::build_from(&BTreeMap::new(), &[]).policy;
    policy.absorb_mcp_env(
        &table,
        &servers(stdio_server(&[
            ("SERVICE_PASS", "pass-0123456789abcdef"),
            ("PUBLIC_TOKEN", "pub-0123456789abcdef"),
        ])),
    );
    assert!(!policy.mask("pass-0123456789abcdef").contains("0123456789"));
    assert_eq!(policy.mask("pub-0123456789abcdef"), "pub-0123456789abcdef");
}

/// An HTTP stanza has no env map, and a stanza added by a later config edit is absorbed by
/// calling again, with the first stanza's needles kept.
#[test]
fn a_later_absorb_adds_needles_and_keeps_the_earlier_ones() {
    let policy = EnvPolicy::build_from(&BTreeMap::new(), &[]).policy;
    let first = "first-token-0123456789abcdef";
    let second = "second-token-0123456789abcdef";
    let mut all = servers(stdio_server(&[("FIRST_TOKEN", first)]));
    all.insert(
        "remote".to_string(),
        McpServerEntry {
            transport: McpTransport::Http {
                url: "https://example.invalid/mcp".to_string(),
            },
            optional: false,
        },
    );
    policy.absorb_mcp_env(&BTreeMap::new(), &all);
    all.insert(
        "added".to_string(),
        stdio_server(&[("SECOND_TOKEN", second)]),
    );
    all.remove("github");
    policy.absorb_mcp_env(&BTreeMap::new(), &all);
    assert!(!policy.mask(first).contains("0123456789"));
    assert!(!policy.mask(second).contains("0123456789"));
}
