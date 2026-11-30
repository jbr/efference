//! Which cases a `dev spotter-eval` run takes: the filter, the default pool's exclusion of
//! sessions whose config file changed while they ran, and the limit (docs/permissions.md).

use super::records::case_log;
use super::*;

/// Which of the loaded cases a run takes (docs/permissions.md).
pub(super) struct Pool {
    /// Only cases whose id contains this.
    pub(super) filter: Option<String>,
    /// Only the first N of what is left.
    pub(super) limit: Option<usize>,
    /// Keep the cases of a session whose config file changed while it ran.
    pub(super) include_edited: bool,
    /// No session log is read, so the marker for a changed config file cannot be found.
    pub(super) no_session_log: bool,
    pub(super) against_recorded: bool,
}

impl Pool {
    /// `cases` through the filter, the default pool's exclusion and the limit, in that
    /// order; an error when nothing is left.
    pub(super) fn select(&self, cases: Vec<Labeled>) -> Result<Vec<Labeled>, CliError> {
        let matched = cases
            .into_iter()
            .filter(|(c, ..)| self.filter.as_deref().is_none_or(|f| c.id.contains(f)))
            .collect();
        let mut cases = default_pool(matched, self.include_edited, self.no_session_log);
        if let Some(n) = self.limit {
            cases.truncate(n);
        }
        if cases.is_empty() {
            return Err(match self.against_recorded {
                true => "no cases matched (need a label or a recorded stance)".into(),
                false => "no labeled cases matched".into(),
            });
        }
        Ok(cases)
    }
}

/// The cases left out of the default pool because their session's config file changed
/// while it ran (docs/permissions.md), and the sessions they came from.
#[derive(Default)]
struct Edited {
    cases: usize,
    sessions: usize,
}

/// `cases` without those whose session log holds the marker for a config file change
/// (`Telemetry::ConfigFileChanged`), whichever side of the edit the case falls on: the
/// replay starts from today's file, which the earlier cases did not run under either.
/// A case with no readable log, such as an authored synthetic, stays. The marker is read
/// from the log when the eval runs, not from the corpus line, so a corpus extracted before
/// the entry existed is still checked.
fn without_edited(cases: Vec<Labeled>) -> (Vec<Labeled>, Edited) {
    let mut marked: BTreeMap<PathBuf, bool> = BTreeMap::new();
    let mut edited = Edited::default();
    let kept = cases
        .into_iter()
        .filter(|(case, ..)| {
            let Some(log) = case_log(case) else {
                return true;
            };
            let changed = *marked.entry(log.clone()).or_insert_with(|| {
                efference::record::persist::load(&log)
                    .is_ok_and(|entries| efference::record::log::config_file_changed(&entries))
            });
            if changed {
                edited.cases += 1;
            }
            !changed
        })
        .collect();
    edited.sessions = marked.values().filter(|changed| **changed).count();
    (kept, edited)
}

/// The cases the default pool holds: `cases` without those of a session whose config file
/// changed while it ran, unless `include_edited` keeps them. With `no_session_log` no log
/// is read, so the marker cannot be found and nothing is left out. What was left out, or
/// could not be, is said on stderr.
fn default_pool(cases: Vec<Labeled>, include_edited: bool, no_session_log: bool) -> Vec<Labeled> {
    if include_edited {
        return cases;
    }
    if no_session_log {
        eprintln!(
            "--no-session-log reads no log, so cases from sessions whose config file changed \
             are not left out"
        );
        return cases;
    }
    let (kept, edited) = without_edited(cases);
    if edited.cases > 0 {
        eprintln!(
            "{} case(s) from {} session(s) left out: the session's config file changed while \
             it ran, which a replay cannot undo (--include-edited keeps them)",
            edited.cases, edited.sessions
        );
    }
    kept
}

#[cfg(test)]
mod test;
