//! The offer of the local file store (docs/secrets.md). Setup makes it only where it
//! found no Secret Service at all — no D-Bus session bus, or no service on it — and the
//! configuration names no store of its own ([`PlatformStore::Absent`]). A keyring that is
//! locked, refuses, or fails in passing is not offered a replacement, and the store is
//! never chosen without a yes: the question's default is no.

use super::*;

/// What the store is and what it does not protect, said before the question. The
/// manual's credentials page has the same terms and the stronger options.
const EXPLAIN: &str = "efference can keep them in a local file instead, in \
                       ~/.efference/secrets, a directory only you can read. Its contents are \
                       obfuscated, not encrypted. Treat this file as if it contained your \
                       credentials in plaintext. It does not protect a copy of the file, or \
                       keep secrets from programs running as you. For stronger protection, use \
                       secret commands with a password manager or a secrets service, or keys \
                       in environment variables: https://efference.net/credentials";

/// The question, no preselected.
const QUESTION: &str = "Keep efference's secrets in a local file?";

/// Offer the local file store where there is positively no Secret Service. `true` when
/// the person chose it and it opened: from then on the probe keeps values there, and
/// `render` records the choice as `[secrets] store = "file"`.
pub(super) fn offer<P: Prompter, Q: Probe>(prompter: &mut P, probe: &Q) -> Result<bool, Cancelled> {
    let PlatformStore::Absent(reason) = probe.platform_store() else {
        return Ok(false);
    };
    prompter.say(
        Tone::Note,
        &format!(
            "No Secret Service is running here ({reason}), so a key pasted into setup, a \
             ChatGPT login and the web interface's secret have nowhere to be kept."
        ),
    );
    prompter.say(Tone::Plain, EXPLAIN);
    if !prompter.confirm(QUESTION, false)? {
        return Ok(false);
    }
    match probe.use_file_store() {
        Ok(description) => {
            prompter.say(
                Tone::Good,
                &format!("Secrets will be kept in {description}."),
            );
            Ok(true)
        }
        Err(why) => {
            prompter.say(
                Tone::Bad,
                &format!("The local file store could not be opened: {why}"),
            );
            Ok(false)
        }
    }
}
