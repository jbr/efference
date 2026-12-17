//! The `[commands]` rules in the approval cascade (docs/permissions.md): a matched
//! `deny` goes to the human gate without a spotter request, and a call the fast path
//! cannot match reaches the spotter with the session's effective rules.
use super::cascade::{RecordingFrontend, parent_with};
use super::*;
use crate::config::CommandStance;
use crate::curation::spotter::{Circumstances, Read, Spotting};

/// A spotter that keeps the rules in the config it is asked under, and answers `gate`.
#[derive(Default)]
struct RuleReader {
    asked: std::sync::Mutex<Vec<std::collections::BTreeMap<String, CommandStance>>>,
}

impl Spotter for RuleReader {
    async fn assess(
        &self,
        role: &crate::config::Config,
        _call: &ToolCall,
        _circumstances: &Circumstances<'_>,
    ) -> Spotting {
        self.asked.lock().unwrap().push(role.commands.clone());
        Spotting {
            read: Read {
                stance: Stance::Gate,
                reason: "held".into(),
            },
            origin: Origin::Model,
            usage: None,
            axes: None,
        }
    }
}

async fn judged(role: &str, command: &str) -> (RuleReader, usize) {
    let shared = parent_with(crate::config::Config::from_toml(role).unwrap());
    let mut frontend = RecordingFrontend::answering(Approval::Abort);
    let spotter = RuleReader::default();
    judge(
        &mut frontend,
        &shared,
        &spotter,
        &Toolbox::bash_only(),
        1,
        &bash_call(command),
        None,
        &Restored::default(),
    )
    .await
    .unwrap();
    let gates = frontend.decisions.len();
    (spotter, gates)
}

const RULES: &str = "[commands]\ngit = true\n\"git push\" = \"deny\"\n";

/// A command the fast path matches to a `deny` rule goes to the human gate and the
/// spotter is not asked: the routing is the one the rules had before the spotter saw them.
#[tokio::test]
async fn a_matched_deny_goes_to_the_human_without_a_spotter_request() {
    let (spotter, gates) = judged(RULES, "git push origin main").await;
    assert_eq!(gates, 1);
    assert!(spotter.asked.lock().unwrap().is_empty());
}

/// A compound line the fast path cannot match is held for the spotter, which receives
/// the effective rules, the `deny` among them.
#[tokio::test]
async fn an_unmatched_compound_call_reaches_the_spotter_with_the_rules() {
    let (spotter, gates) = judged(RULES, "git status && git push origin main").await;
    assert_eq!(gates, 1, "the spotter's gate reaches the human");
    let asked = spotter.asked.lock().unwrap();
    let [rules] = asked.as_slice() else {
        panic!("one request: {asked:?}")
    };
    assert_eq!(rules["git"], CommandStance::Clear);
    assert_eq!(rules["git push"], CommandStance::Deny);
}

/// The rules the spotter reads are the effective ones: a grant committed after boot is
/// among them.
#[tokio::test]
async fn a_grant_committed_mid_session_is_among_the_rules_the_spotter_reads() {
    let shared = parent_with(crate::config::Config::from_toml(RULES).unwrap());
    let call = bash_call("cargo test");
    let mut frontend = RecordingFrontend::answering(Approval::Abort);
    let spotter = RuleReader::default();
    judge(
        &mut frontend,
        &shared,
        &spotter,
        &Toolbox::bash_only(),
        1,
        &call,
        None,
        &Restored::default(),
    )
    .await
    .unwrap();
    let grant = frontend.grants.pop().flatten().expect("a grant is offered");
    commit_config_edit(&shared, 1, &call, grant.change, grant.label).unwrap();
    judge(
        &mut frontend,
        &shared,
        &spotter,
        &Toolbox::bash_only(),
        2,
        &bash_call("cargo doc && git push"),
        None,
        &Restored::default(),
    )
    .await
    .unwrap();
    let asked = spotter.asked.lock().unwrap();
    assert_eq!(asked.len(), 2, "{asked:?}");
    assert!(!asked[0].contains_key("cargo"));
    assert_eq!(asked[1]["cargo"], CommandStance::Clear, "{:?}", asked[1]);
}
