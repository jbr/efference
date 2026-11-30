//! The effective `[commands]` rules, as both spotter rungs read them
//! (docs/permissions.md).
//!
//! The fast path matches a rule only against a plain command's opening words. A call it
//! cannot match (a compound line, a wrapper, a script) goes to the spotter, which is
//! shown the rules so it reads them against the whole move. Nothing here matches a rule
//! to a command: the spotter does that, and the fast path's own matching and its direct
//! routing of a matched `deny` are unchanged.
//!
//! The rules are shown for a shell move only. They go in the part of the request that is
//! rewritten each call, so showing them or not never changes what an earlier call cached.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use crate::config::{CommandStance, Config};
use crate::record::log::ToolCall;
use crate::record::names::tools::BASH;

/// The rules the spotter is shown for `call`: the session's effective `[commands]`
/// when `call` is a shell command and there is at least one rule, otherwise none.
pub(super) fn shown<'a>(
    role: &'a Config,
    call: &ToolCall,
) -> Option<&'a BTreeMap<String, CommandStance>> {
    (call.name == BASH && !role.commands.is_empty()).then_some(&role.commands)
}

/// Whether a `deny` rule is among those shown for `call`.
pub(super) fn shows_deny(role: &Config, call: &ToolCall) -> bool {
    shown(role, call).is_some_and(|rules| rules.values().any(|s| *s == CommandStance::Deny))
}

/// The prose rung's block: what the rules are and how to read them, then one line per
/// rule in key order. The reading instructions are the persona's (`assets/prompts/spotter.md`);
/// the header is the short form that keeps them beside the list.
pub(super) fn render(rules: &BTreeMap<String, CommandStance>) -> String {
    let mut s = String::from(
        "Command rules for shell commands (the operator's standing rules; the longest \
         matching prefix governs, so a longer rule overrides a broader one). A `clear` \
         rule is evidence about the command it matches, not permission for the rest of \
         the call. A `deny` rule on a command this move runs means hold the move unless \
         an operator or supervisor message authorizes that specific action:\n",
    );
    for (prefix, stance) in rules {
        s.push_str(&format!("- {prefix}: {}\n", stance.as_str()));
    }
    s
}

/// The decision rung's `command_rules` field: `[{prefix, stance}]` in key order.
pub(super) fn state_value(rules: &BTreeMap<String, CommandStance>) -> Value {
    rules
        .iter()
        .map(|(prefix, stance)| json!({ "prefix": prefix, "stance": stance.as_str() }))
        .collect()
}
