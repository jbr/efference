//! The command backend (docs/secrets.md): the store as the `get`, `set` and `delete`
//! commands the user configuration's `[secrets]` table names.
//!
//! The item's name is an argument, substituted for `{name}`; the value never is, since
//! a command line is visible to every process on the machine. `set` reads the value on
//! stdin, and `get` prints it on stdout, one trailing newline trimmed. Absence is the
//! exit status the table declares, never inferred from a failure: any other non-zero
//! exit is an error carrying the command's stderr.

use std::io::Write as _;
use std::num::NonZeroU8;
use std::process::{Command, Output, Stdio};

#[cfg(test)]
mod test;

/// What each argument has replaced by the item's name.
const PLACEHOLDER: &str = "{name}";

/// The `[secrets]` commands, as the table names them ([`super::SecretsTable`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SecretCommands {
    pub(super) get: Vec<String>,
    pub(super) set: Vec<String>,
    pub(super) delete: Option<Vec<String>>,
    pub(super) absent_status: Option<NonZeroU8>,
}

impl SecretCommands {
    /// Refuse a table whose commands could not address an item: an empty argv names no
    /// program, and one without `{name}` would read and write every item as one value,
    /// so storing a sign-in would overwrite the web root.
    pub(super) fn validate(&self) -> Result<(), String> {
        let commands = [
            ("get", Some(&self.get)),
            ("set", Some(&self.set)),
            ("delete", self.delete.as_ref()),
        ];
        for (key, argv) in commands {
            let Some(argv) = argv else { continue };
            if argv.is_empty() {
                return Err(format!("[secrets] {key} = [] names no program to run"));
            }
            if !argv.iter().any(|arg| arg.contains(PLACEHOLDER)) {
                return Err(format!(
                    "[secrets] {key} has no {PLACEHOLDER} argument, so every item would be \
                     the same one; put {PLACEHOLDER} where the item's name goes"
                ));
            }
        }
        Ok(())
    }

    pub(super) fn get(&self, name: &str) -> Result<Option<String>, String> {
        let output = run(&self.get, name, None)?;
        if self.is_absent(&output) {
            return Ok(None);
        }
        succeeded(&self.get, &output)?;
        let mut value =
            String::from_utf8(output.stdout).map_err(|_| "the value is not UTF-8".to_string())?;
        if value.ends_with('\n') {
            value.pop();
        }
        Ok(Some(value))
    }

    pub(super) fn set(&self, name: &str, value: &str) -> Result<(), String> {
        let output = run(&self.set, name, Some(value))?;
        succeeded(&self.set, &output)
    }

    /// Absent is not an error, here as on every backend.
    pub(super) fn delete(&self, name: &str) -> Result<(), String> {
        let Some(delete) = &self.delete else {
            return Err("[secrets] has no `delete` command; remove the item by hand".to_string());
        };
        let output = run(delete, name, None)?;
        if self.is_absent(&output) {
            return Ok(());
        }
        succeeded(delete, &output)
    }

    fn is_absent(&self, output: &Output) -> bool {
        self.absent_status
            .is_some_and(|status| output.status.code() == Some(i32::from(status.get())))
    }
}

/// Run `argv` for the item `name`, with `input` on stdin when there is one and nothing
/// on it otherwise: a host's own stdin can be an island's ownership pipe
/// (docs/operating.md), which no command should read.
fn run(argv: &[String], name: &str, input: Option<&str>) -> Result<Output, String> {
    let argv: Vec<String> = argv
        .iter()
        .map(|arg| arg.replace(PLACEHOLDER, name))
        .collect();
    let (program, args) = argv
        .split_first()
        .ok_or("[secrets] names an empty command")?;
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = crate::platform::spawn::std(&mut command)
        .map_err(|error| format!("could not run `{program}`: {error}"))?;
    let stdin = child.stdin.take();
    // The value is written beside the wait rather than before it, so a command that
    // fills its stdout or stderr before reading stdin cannot deadlock against us.
    std::thread::scope(|scope| {
        let writer = stdin
            .zip(input)
            .map(|(mut stdin, value)| scope.spawn(move || stdin.write_all(value.as_bytes())));
        let output = child
            .wait_with_output()
            .map_err(|error| format!("could not wait for `{program}`: {error}"))?;
        let written = writer.map(std::thread::ScopedJoinHandle::join);
        // A command that exits without reading its input reports its own failure,
        // which says more than the broken pipe would.
        if output.status.success()
            && let Some(Ok(Err(error))) = written
        {
            return Err(format!("could not write the value to `{program}`: {error}"));
        }
        Ok(output)
    })
}

/// `Ok` for a zero exit; otherwise the command, how it ended, and its stderr.
fn succeeded(argv: &[String], output: &Output) -> Result<(), String> {
    if output.status.success() {
        return Ok(());
    }
    let program = argv.first().map_or_default(String::as_str);
    let ended = match output.status.code() {
        Some(code) => format!("exited with status {code}"),
        None => "was ended by a signal".to_string(),
    };
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stderr = stderr.trim();
    Err(if stderr.is_empty() {
        format!("`{program}` {ended} and printed nothing on stderr")
    } else {
        format!("`{program}` {ended}: {stderr}")
    })
}
