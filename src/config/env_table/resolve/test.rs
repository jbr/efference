use super::*;
use std::sync::Arc;

/// A resolver whose runner records the commands it was asked to run and answers
/// from a fixed table — no test ever invokes a real vault binary.
fn stub(answers: &'static [(&'static str, &'static str)]) -> (Resolver, Arc<Mutex<Vec<String>>>) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let recorder = Arc::clone(&seen);
    let resolver = Resolver::new(Box::new(move |command: &str| {
        recorder.lock().unwrap().push(command.to_string());
        answers
            .iter()
            .find(|(c, _)| *c == command)
            .map(|(_, v)| (*v).to_string())
            .ok_or_else(|| format!("stub has no answer for `{command}`"))
    }));
    (resolver, seen)
}

fn table(pairs: &[(&str, EnvEntry)]) -> BTreeMap<String, EnvEntry> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_string(), v.clone()))
        .collect()
}

fn bare(value: &str) -> EnvEntry {
    EnvEntry {
        bare: Some(value.to_string()),
        ..EnvEntry::default()
    }
}

#[test]
fn a_registered_scheme_resolves_through_its_command_template() {
    let (resolver, seen) = stub(&[("op read 'op://Private/Thing/credential'", "vault-value-1")]);
    let (values, errors) = resolver.resolve_table(&table(&[(
        "SOME_KEY",
        bare("op://Private/Thing/credential"),
    )]));
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(
        values,
        vec![ResolvedValue {
            name: "SOME_KEY".into(),
            value: "vault-value-1".into(),
            secret: true,
        }]
    );
    // The reference is shell-quoted into the template, so it is one word.
    assert_eq!(
        seen.lock().unwrap().as_slice(),
        ["op read 'op://Private/Thing/credential'"]
    );
}

#[test]
fn an_unregistered_scheme_is_a_literal() {
    let (resolver, seen) = stub(&[]);
    let (values, errors) =
        resolver.resolve_table(&table(&[("DATABASE_URL", bare("postgres://localhost/db"))]));
    assert!(errors.is_empty());
    assert_eq!(values[0].value, "postgres://localhost/db");
    assert!(!values[0].secret, "a literal is not masked by construction");
    assert!(seen.lock().unwrap().is_empty(), "nothing should have run");
}

#[test]
fn an_explicit_value_forces_a_literal_even_for_a_registered_scheme() {
    let (resolver, seen) = stub(&[]);
    let (values, errors) = resolver.resolve_table(&table(&[(
        "NOTE",
        EnvEntry {
            value: Some("op://Private/Thing/credential".into()),
            ..EnvEntry::default()
        },
    )]));
    assert!(errors.is_empty());
    assert_eq!(values[0].value, "op://Private/Thing/credential");
    assert!(!values[0].secret);
    assert!(seen.lock().unwrap().is_empty());
}

#[test]
fn cmd_is_the_primitive_a_scheme_is_sugar() {
    let (resolver, _) = stub(&[("security find-generic-password -s foo -w", "keychain-value")]);
    let (values, errors) = resolver.resolve_table(&table(&[(
        "OTHER",
        EnvEntry {
            cmd: Some("security find-generic-password -s foo -w".into()),
            ..EnvEntry::default()
        },
    )]));
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(values[0].value, "keychain-value");
    assert!(values[0].secret, "a command's output is a secret");
}

#[test]
fn a_repeated_reference_runs_its_command_once() {
    let (resolver, seen) = stub(&[("op read 'op://V/I/f'", "shared-value")]);
    let entries = table(&[("A_KEY", bare("op://V/I/f")), ("B_KEY", bare("op://V/I/f"))]);
    resolver.resolve_table(&entries);
    // Re-resolution — what a config edit does — hits the same cache, so a vault
    // that prompts prompts once per reference for the session.
    let (values, _) = resolver.resolve_table(&entries);
    assert_eq!(values.len(), 2);
    assert_eq!(seen.lock().unwrap().len(), 1);
}

#[test]
fn a_failed_reference_names_the_reference_and_never_the_value() {
    let (resolver, _) = stub(&[]);
    let (values, errors) =
        resolver.resolve_table(&table(&[("SOME_KEY", bare("op://V/Missing/f"))]));
    assert!(values.is_empty());
    let message = errors[0].to_string();
    assert!(message.contains("SOME_KEY"), "{message}");
    assert!(message.contains("op://V/Missing/f"), "{message}");
}

#[test]
fn value_and_cmd_together_is_a_resolution_error() {
    let (resolver, _) = stub(&[]);
    let (values, errors) = resolver.resolve_table(&table(&[(
        "SOME_KEY",
        EnvEntry {
            value: Some("literal".into()),
            cmd: Some("echo other".into()),
            ..EnvEntry::default()
        },
    )]));
    assert!(values.is_empty());
    assert!(errors[0].detail.contains("both `value` and `cmd`"));
}

#[test]
fn an_entry_with_no_value_field_resolves_to_nothing() {
    let (resolver, seen) = stub(&[]);
    let (values, errors) = resolver.resolve_table(&table(&[(
        "*_KEY",
        EnvEntry {
            mask: Some(true),
            ..EnvEntry::default()
        },
    )]));
    assert!(values.is_empty() && errors.is_empty());
    assert!(seen.lock().unwrap().is_empty());
}

// ------------------------------------------------------------- the real runner

#[test]
fn the_runner_returns_stdout_without_its_trailing_newline() {
    let value = run_command(
        &std::env::current_dir().unwrap(),
        &crate::config::env_table::EnvSnapshot::capture().unwrap(),
        "echo resolved-value",
        Duration::from_secs(10),
    )
    .unwrap();
    assert_eq!(value, "resolved-value");
}

#[test]
fn a_nonzero_exit_is_an_error_carrying_stderr() {
    let error = run_command(
        &std::env::current_dir().unwrap(),
        &crate::config::env_table::EnvSnapshot::capture().unwrap(),
        "echo nope 1>&2; exit 3",
        Duration::from_secs(10),
    )
    .unwrap_err();
    assert!(error.contains("exited 3"), "{error}");
    assert!(error.contains("nope"), "{error}");
}

#[test]
fn a_command_that_outlives_the_timeout_is_killed() {
    let error = run_command(
        &std::env::current_dir().unwrap(),
        &crate::config::env_table::EnvSnapshot::capture().unwrap(),
        "sleep 30",
        Duration::from_millis(100),
    )
    .unwrap_err();
    assert!(error.contains("did not finish"), "{error}");
}

// ------------------------------------------- the real runner and its descendants
//
// These run real processes against a real, short deadline: the subject is what the
// runner does when the deadline passes while a descendant holds a pipe, which no
// paused clock or scripted upstream reaches (process/testing.md). Each test asserts a
// lower bound on the elapsed time (the runner waited for the deadline rather than
// failing early) and an upper bound far below the 600 s the descendants would hold
// the pipe for. What a process's death waits on — the kernel delivering SIGKILL and
// the init process reaping an orphan — nothing signals, so `wait_gone` polls it
// under one long hang guard that names what it waited for.

const SHORT: Duration = Duration::from_millis(1500);

/// Far above the deadline plus the reader grace, far below the descendants' 600 s.
const PROMPT: Duration = Duration::from_secs(20);

fn run_in(
    dir: &std::path::Path,
    command: &str,
    timeout: Duration,
) -> (Result<String, String>, Duration) {
    let started = Instant::now();
    let result = run_command(
        dir,
        &crate::config::env_table::EnvSnapshot::capture().unwrap(),
        command,
        timeout,
    );
    (result, started.elapsed())
}

fn pid_in(file: &std::path::Path) -> u32 {
    std::fs::read_to_string(file)
        .unwrap_or_else(|e| panic!("{}: {e}", file.display()))
        .trim()
        .parse()
        .expect("a pid")
}

fn process_alive(pid: u32) -> bool {
    // SAFETY: signal 0 checks existence and permission only; no memory effects.
    #[allow(unsafe_code)]
    unsafe {
        libc::kill(pid as libc::pid_t, 0) == 0
    }
}

fn wait_gone(what: &str, mut alive: impl FnMut() -> bool) {
    let hang_guard = Instant::now() + Duration::from_secs(30);
    while alive() {
        assert!(Instant::now() < hang_guard, "{what} is still running");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Kills a process the test left running, whether or not the test got to its end.
struct Reap(u32);

impl Drop for Reap {
    fn drop(&mut self) {
        // SAFETY: an FFI call with no memory effects; a gone pid is a benign ESRCH.
        #[allow(unsafe_code)]
        unsafe {
            libc::kill(self.0 as libc::pid_t, libc::SIGKILL);
        }
    }
}

#[test]
fn a_background_child_holding_stdout_past_the_deadline_is_killed_and_named() {
    let dir = crate::platform::testing::temp_dir("env-resolve");
    let pids = dir.path().join("pids");
    let command = format!(
        "echo $$ > '{0}'; sleep 600 & echo $! >> '{0}'; echo value",
        pids.display()
    );
    let (result, elapsed) = run_in(dir.path(), &command, SHORT);
    let error = result.unwrap_err();
    assert!(
        error.contains("exited, but a process it started"),
        "{error}"
    );
    assert!(error.contains("process group was killed"), "{error}");
    assert!(
        elapsed >= SHORT,
        "returned before the deadline: {elapsed:?}"
    );
    assert!(elapsed < PROMPT, "took {elapsed:?}");
    let written = std::fs::read_to_string(&pids).unwrap();
    let (shell, sleeper) = written.split_once('\n').unwrap();
    let (shell, sleeper): (u32, u32) = (shell.parse().unwrap(), sleeper.trim().parse().unwrap());
    wait_gone("the background sleep", || process_alive(sleeper));
    wait_gone("the command's process group", || {
        crate::platform::spawn::group_alive(shell)
    });
}

#[test]
fn a_command_still_running_at_the_deadline_is_killed_with_its_descendants() {
    let dir = crate::platform::testing::temp_dir("env-resolve");
    let pgid = dir.path().join("pgid");
    let command = format!("echo $$ > '{}'; sleep 600 | cat", pgid.display());
    let (result, elapsed) = run_in(dir.path(), &command, SHORT);
    let error = result.unwrap_err();
    assert!(
        error.contains("did not finish within 1s and was killed"),
        "{error}"
    );
    assert!(
        elapsed >= SHORT,
        "returned before the deadline: {elapsed:?}"
    );
    assert!(elapsed < PROMPT, "took {elapsed:?}");
    let pgid = pid_in(&pgid);
    wait_gone("the command's process group", || {
        crate::platform::spawn::group_alive(pgid)
    });
}

#[test]
fn a_background_process_with_redirected_output_outlives_the_command() {
    let dir = crate::platform::testing::temp_dir("env-resolve");
    let pid = dir.path().join("pid");
    let command = format!(
        "sleep 600 >/dev/null 2>&1 & echo $! > '{}'; echo value",
        pid.display()
    );
    let (result, elapsed) = run_in(dir.path(), &command, Duration::from_secs(60));
    let sleeper = Reap(pid_in(&pid));
    assert_eq!(result.unwrap(), "value");
    assert!(elapsed < PROMPT, "took {elapsed:?}");
    assert!(
        process_alive(sleeper.0),
        "the redirected background process was killed"
    );
}

#[test]
fn a_failing_command_quotes_truncated_stderr() {
    let dir = crate::platform::testing::temp_dir("env-resolve");
    let long = "x".repeat(STDERR_QUOTED + 50);
    let (result, _) = run_in(
        dir.path(),
        &format!("echo {long} 1>&2; exit 2"),
        Duration::from_secs(60),
    );
    let error = result.unwrap_err();
    assert!(error.contains("exited 2"), "{error}");
    assert!(error.ends_with('…'), "{error}");
    // The command's own text is in the error too; the quoted stderr is what follows it.
    let quoted = error.split_once("exited 2: ").unwrap().1;
    assert_eq!(quoted.chars().count(), STDERR_QUOTED + 1, "{error}");
}

#[test]
fn an_ordinary_command_returns_its_trimmed_stdout() {
    let dir = crate::platform::testing::temp_dir("env-resolve");
    let (result, elapsed) = run_in(
        dir.path(),
        "echo value; echo ignored 1>&2",
        Duration::from_secs(60),
    );
    assert_eq!(result.unwrap(), "value");
    assert!(elapsed < PROMPT, "took {elapsed:?}");
}
