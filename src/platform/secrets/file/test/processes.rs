//! Updates from separate processes: each test starts this test binary again on [`child`],
//! which runs a script of operations against the same store.

use std::io::{BufRead as _, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use super::*;

/// The environment variable that makes [`child`] act, holding its script.
const CHILD: &str = "EFFERENCE_TEST_FILE_STORE_CHILD";

/// What [`child`] prints when it stops at a step, before it waits on its stdin.
const PAUSED: &str = "paused";

/// How long a test waits on a child before it gives up and says what it saw.
const HANG: Duration = Duration::from_secs(60);

/// The body of the processes the cross-process tests start ([`Writer`]): with [`CHILD`]
/// set, the store in its first line, and one operation per line after it. Ignored, so a
/// plain `cargo test` passes it by; without the variable it does nothing. Each line it
/// prints starts with a line break, since the harness prints the test's name and no line
/// break before running it.
#[test]
#[ignore = "a child process of the cross-process tests"]
fn child() {
    let Ok(script) = std::env::var(CHILD) else {
        return;
    };
    let mut lines = script.lines();
    let store = FileStore::new(PathBuf::from(lines.next().unwrap()));
    for line in lines {
        match line.split(' ').collect::<Vec<_>>().as_slice() {
            ["set", name, value] => store.set(name, value).unwrap(),
            ["delete", name] => store.delete(name).unwrap(),
            ["get", name] => println!(
                "\n{name}={}",
                store.get(name).unwrap().as_deref().unwrap_or("(absent)")
            ),
            ["pause-at", step, name, value] => {
                let step = match *step {
                    "read" => Step::Read,
                    _ => Step::Staged,
                };
                let edit = |items: &mut Items| {
                    items.insert((*name).to_string(), (*value).to_string());
                    true
                };
                store
                    .update(edit, &mut |at| {
                        if at == step {
                            println!("\n{PAUSED}");
                            std::io::stdout().flush().unwrap();
                            let _ = std::io::stdin().read_line(&mut String::new());
                        }
                    })
                    .unwrap();
            }
            other => panic!("not an operation: {other:?}"),
        }
    }
}

/// A process running [`child`] over a script, its stdout read line by line. Dropping it
/// kills the process, so a failed test leaves none behind.
struct Writer {
    child: Child,
    lines: mpsc::Receiver<String>,
    seen: Vec<String>,
}

impl Writer {
    fn start(dir: &Path, operations: &[&str]) -> Self {
        let mut script = dir.display().to_string();
        for operation in operations {
            script.push('\n');
            script.push_str(operation);
        }
        // The test's name as the harness lists it: its module path without the crate.
        let test = format!("{}::child", module_path!().split_once("::").unwrap().1);
        let mut child = crate::platform::spawn::std(
            Command::new(std::env::current_exe().unwrap())
                .args([
                    &test,
                    "--exact",
                    "--ignored",
                    "--nocapture",
                    "--test-threads=1",
                ])
                .env(CHILD, script)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped()),
        )
        .unwrap();
        let stdout = child.stdout.take().unwrap();
        let (send, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if send.send(line).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            lines,
            seen: Vec::new(),
        }
    }

    /// Read lines until one is `wanted`.
    fn wait_for(&mut self, wanted: &str) {
        loop {
            match self.lines.recv_timeout(HANG) {
                Ok(line) if line == wanted => return,
                Ok(line) => self.seen.push(line),
                Err(_) => {
                    let stderr = self.stderr();
                    panic!(
                        "the child never printed {wanted:?}; it printed {:?}{stderr}",
                        self.seen
                    )
                }
            }
        }
    }

    /// Let a paused child go on.
    fn resume(&mut self) {
        writeln!(self.child.stdin.as_mut().unwrap()).unwrap();
    }

    /// Wait for the child to exit, and return what it printed. It must have succeeded and
    /// run its one test: a name the filter misses would run none and pass.
    fn finish(&mut self) -> Vec<String> {
        drop(self.child.stdin.take());
        let status = self.child.wait().unwrap();
        while let Ok(line) = self.lines.recv_timeout(HANG) {
            self.seen.push(line);
        }
        if !(status.success() && self.seen.iter().any(|line| line.contains("1 passed"))) {
            let stderr = self.stderr();
            panic!("the child failed ({status}): {:?}{stderr}", self.seen);
        }
        std::mem::take(&mut self.seen)
    }

    /// What the child wrote on stderr, once it has ended: a child stopped at a step is
    /// killed first, since it would never close the stream.
    fn stderr(&mut self) -> String {
        let _ = self.child.kill();
        let mut text = String::new();
        if let Some(mut stderr) = self.child.stderr.take() {
            let _ = std::io::Read::read_to_string(&mut stderr, &mut text);
        }
        format!("\nstderr:\n{text}")
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// What one process stores, another reads, replaces and removes, and a third reads back.
#[test]
fn processes_read_update_and_delete_each_others_items() {
    let (_home, store) = scratch("file-across");
    Writer::start(
        &store.dir,
        &["set inference:a first", "set oauth:codex grant"],
    )
    .finish();
    assert_eq!(store.get("inference:a").unwrap().as_deref(), Some("first"));
    store.set("inference:a", "second").unwrap();
    store.delete("oauth:codex").unwrap();
    let printed = Writer::start(&store.dir, &["get inference:a", "get oauth:codex"]).finish();
    assert!(
        printed.iter().any(|line| line == "inference:a=second"),
        "{printed:?}"
    );
    assert!(
        printed.iter().any(|line| line == "oauth:codex=(absent)"),
        "{printed:?}"
    );
}

/// Four processes writing ten items each at once, over one already stored, leave all
/// forty-one.
#[test]
fn concurrent_writers_in_separate_processes_lose_nothing() {
    let (_home, store) = scratch("file-concurrent");
    store.set("root", "seed").unwrap();
    let scripts: Vec<Vec<String>> = (0..4)
        .map(|process| {
            (0..10)
                .map(|item| format!("set mcp:p{process}-{item} value-{process}-{item}"))
                .collect()
        })
        .collect();
    let mut writers: Vec<Writer> = scripts
        .iter()
        .map(|script| {
            let operations: Vec<&str> = script.iter().map(String::as_str).collect();
            Writer::start(&store.dir, &operations)
        })
        .collect();
    for writer in &mut writers {
        writer.finish();
    }
    let stored = store.read().unwrap();
    assert_eq!(stored.len(), 41);
    assert_eq!(stored["root"], "seed");
    for process in 0..4 {
        for item in 0..10 {
            assert_eq!(
                stored[&format!("mcp:p{process}-{item}")],
                format!("value-{process}-{item}")
            );
        }
    }
}

/// A writer holds the lock from its read to its rename. With one process stopped between
/// the two, the lock cannot be taken from another process, and a write from this one
/// waits for it and then keeps both changes.
#[test]
fn a_writer_holds_the_lock_from_its_read_to_its_rename() {
    let (_home, store) = scratch("file-held");
    store.set("root", "seed").unwrap();
    let mut writer = Writer::start(&store.dir, &["pause-at read oauth:codex from-child"]);
    writer.wait_for(PAUSED);
    let lock = File::open(store.dir.join(LOCK)).unwrap();
    assert!(matches!(
        lock.try_lock(),
        Err(std::fs::TryLockError::WouldBlock)
    ));
    let waiting = {
        let store = store.clone();
        std::thread::spawn(move || store.set("inference:a", "from-parent"))
    };
    writer.resume();
    writer.finish();
    waiting.join().unwrap().unwrap();
    assert_eq!(
        store.read().unwrap(),
        items(&[
            ("inference:a", "from-parent"),
            ("oauth:codex", "from-child"),
            ("root", "seed"),
        ])
    );
}

/// A writer killed after staging its update and before the rename leaves the store as it
/// was. Its lock goes with it, and the next update removes its staged file and keeps
/// every item.
#[test]
fn a_writer_killed_inside_an_update_loses_nothing() {
    let (_home, store) = scratch("file-killed");
    store.set("root", "seed").unwrap();
    store.set("inference:a", "kept").unwrap();
    let mut writer = Writer::start(&store.dir, &["pause-at staged mcp:linear uncommitted"]);
    writer.wait_for(PAUSED);
    assert!(store.dir.join(STAGED).exists());
    drop(writer);

    assert_eq!(
        store.read().unwrap(),
        items(&[("inference:a", "kept"), ("root", "seed")])
    );
    store.set("oauth:codex", "after").unwrap();
    assert!(!store.dir.join(STAGED).exists());
    assert_eq!(
        store.read().unwrap(),
        items(&[
            ("inference:a", "kept"),
            ("oauth:codex", "after"),
            ("root", "seed"),
        ])
    );
}
