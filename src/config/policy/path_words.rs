//! The words in a shell command that name paths, resolved the way the grant checks
//! resolve them — the facts the spotter is handed beside a bash move
//! (docs/permissions.md). A reviewer model asked to resolve `.git/info/exclude`
//! against a working-directory line and a list of grants misreads it often enough
//! to gate in-tree work; stating where each path lands, and which grant decides it,
//! turns that into a comparison of named facts.
//!
//! This is description, not policy: nothing here clears or gates. A word is listed
//! when it *looks* like a path, so an argument such as `origin/main` can appear;
//! the block is labeled as the harness's reading, and the reviewer still has the
//! command itself.
//!
//! The list must not read as complete when it is not. A reviewer shown three
//! resolved in-tree paths takes them as everything the command touches, so a
//! path word that only expands at run time (`~/.cargo/…`, `$HOME/x`, a glob) is
//! listed unresolved rather than dropped — dropping one cleared a read under
//! `~/.cargo` on the decision rung — and [`PathWords::complete`] is false when some
//! of the command went unread. The walk itself is in `walk.rs`: it reads compound
//! commands, function bodies and command and process substitutions as well as
//! simple commands.

use super::commands::{literal_word, parser_options, pattern_word};
use super::*;

mod walk;

/// How many path words a move lists at most; past that the block stops being a
/// quick read and the command itself is the better source.
const LIMIT: usize = 12;

/// The path-shaped words of one command.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct PathWords {
    /// Every path-shaped word the walk read, in order. A reviewer is shown at most
    /// [`LIMIT`] of them ([`PathWords::listed`]); the grants rule reads them all.
    pub words: Vec<PathWord>,
    /// False when part of the command went unread — it does not parse, or holds a
    /// construct the walk does not follow (`walk.rs`) — so `words` may not be every
    /// path the command names.
    pub complete: bool,
}

impl PathWords {
    /// The words a reviewer is shown, at most [`LIMIT`], and whether they are every
    /// path word the command names.
    pub fn listed(&self) -> (&[PathWord], bool) {
        let shown = &self.words[..self.words.len().min(LIMIT)];
        (shown, self.complete && shown.len() == self.words.len())
    }
}

/// One path-shaped word.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PathWord {
    /// The word as the command spells it.
    pub word: String,
    /// The word resolved against the directory the command is in at that point
    /// (the working directory, or a literal `cd`'s target), lexically normalized.
    /// `None` when that cannot be said here: the word expands when the command
    /// runs (a tilde, a variable, a brace), or is relative and follows a `cd` whose
    /// target does.
    pub resolved: Option<PathBuf>,
    /// Whether `resolved` is a pathname pattern (`src/*.rs`): it names whatever
    /// matches under its fixed prefix, which [`decide`] accounts for.
    pub pattern: bool,
    /// Whether the word is the target of an output redirection (`>`, `>>`, `>|`,
    /// `<>`, `&>`, `>& file`) — a write whatever the program is.
    pub written: bool,
}

/// The path-shaped words in `command`, in order and without repeats, resolved
/// against the working directory as the command moves through literal `cd`s. Empty and complete
/// when the command names none; empty and incomplete when it does not parse.
///
/// `scratch` is the session's scratch directory, which every tool child sees as
/// `$TMPDIR` (docs/tools.md): a word that is `$TMPDIR` (or `${TMPDIR}`) followed
/// by a literal remainder resolves under it rather than being listed unresolved,
/// since the harness set the variable itself.
pub(crate) fn path_words(command: &str, dirs: &Directories, scratch: Option<&Path>) -> PathWords {
    let mut walk = Walk {
        dir: Some(dirs.working().to_path_buf()),
        scratch: scratch.map(Path::to_path_buf),
        found: PathWords {
            words: Vec::new(),
            complete: true,
        },
    };
    walk.program(command);
    walk.found
}

struct Walk {
    /// The directory relative words resolve against; `None` once a non-literal `cd`,
    /// or a `cd` inside a branch or a loop, makes it unknowable.
    dir: Option<PathBuf>,
    scratch: Option<PathBuf>,
    found: PathWords,
}

/// A word as the walk sees it: its literal value when bash would not expand it,
/// else its source text, which only the running shell can resolve.
#[derive(Clone)]
enum Spelled {
    Literal(String),
    Pattern(String),
    Expands(String),
}

impl Spelled {
    fn text(&self) -> &str {
        match self {
            Spelled::Literal(text) | Spelled::Pattern(text) | Spelled::Expands(text) => text,
        }
    }
}

fn spelled(word: &brush_parser::ast::Word) -> Spelled {
    if let Some(literal) = literal_word(word) {
        return Spelled::Literal(literal);
    }
    match pattern_word(word) {
        Some(pattern) => Spelled::Pattern(pattern),
        None => Spelled::Expands(word.value.clone()),
    }
}

impl Walk {
    fn push(&mut self, word: Spelled, written: bool) {
        // An absolute path resolves wherever the command is; a relative one needs the
        // directory.
        let resolve = |text: &str| {
            let dir = match &self.dir {
                Some(dir) => dir.as_path(),
                None if Path::new(text).is_absolute() => Path::new("/"),
                None => return None,
            };
            Some(lexical_normalize(&absolutize(text, dir)))
        };
        let (word, resolved, pattern) = match word {
            Spelled::Literal(text) => {
                let resolved = resolve(&text);
                (text, resolved, false)
            }
            Spelled::Pattern(text) => {
                let resolved = resolve(&text);
                (text, resolved, true)
            }
            Spelled::Expands(text) => {
                let resolved = self
                    .scratch
                    .as_deref()
                    .and_then(|scratch| under_scratch(&text, scratch));
                (text, resolved, false)
            }
        };
        // A device (`2>/dev/null`, `/dev/stdout`) is not a grant question; listed as
        // "no grant covers it", it read as a write outside scope.
        if resolved.as_deref().is_some_and(|r| r.starts_with("/dev")) {
            return;
        }
        let words = &mut self.found.words;
        if let Some(seen) = words
            .iter_mut()
            .find(|seen| seen.word == word && seen.resolved == resolved)
        {
            seen.written |= written;
            return;
        }
        words.push(PathWord {
            word,
            resolved,
            pattern,
            written,
        });
    }
}

/// `$TMPDIR/rest`, `${TMPDIR}/rest`, or either in double quotes, resolved under
/// `scratch` when `rest` is wholly literal; `None` for anything else.
fn under_scratch(text: &str, scratch: &Path) -> Option<PathBuf> {
    let text = text
        .strip_prefix('"')
        .and_then(|t| t.strip_suffix('"'))
        .unwrap_or(text);
    let rest = text
        .strip_prefix("$TMPDIR")
        .or_else(|| text.strip_prefix("${TMPDIR}"))?;
    if !(rest.is_empty() || rest.starts_with('/'))
        || rest.contains(['$', '`', '\\', '"', '\'', '~', '*', '?', '[', '{'])
    {
        return None;
    }
    Some(lexical_normalize(
        &scratch.join(rest.trim_start_matches('/')),
    ))
}

/// The scratch directory's grant: always read-write (docs/tools.md).
const SCRATCH: Perms = Perms {
    read: true,
    write: true,
};

/// What the grants say about one [`PathWord`] — the fact both spotter rungs state.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Decided<'a> {
    /// The deepest grant containing the path (every path a pattern can match).
    Grant(PathBuf, &'a Perms),
    /// No grant contains it.
    NoGrant,
    /// The word expands when the command runs; nothing can be said here.
    Unresolved,
    /// A pattern whose matches may fall under a more specific grant (a carve-out
    /// such as `.efference`) below its fixed prefix, so no single grant decides.
    Straddles(PathBuf),
}

/// Which grant decides `word`. A pattern is decided by its fixed prefix — the
/// components before the first one holding a glob character — unless a more
/// specific grant sits below that prefix where the pattern could match it: `.e*/x`
/// resolves lexically under `.` but can reach a denied `.efference`. A component
/// without a leading `.` does not match a dot-name (bash's default), so `*.md`
/// at the root does not reach `.efference`.
///
/// A path under `scratch` is decided by the scratch grant, which a live session
/// carries in its `[paths]` and an offline replay knows only by the alias.
pub(crate) fn decide<'a>(
    role: &'a Config,
    word: &PathWord,
    dirs: &Directories,
    scratch: Option<&Path>,
) -> Decided<'a> {
    let Some(resolved) = &word.resolved else {
        return Decided::Unresolved;
    };
    if let Some(scratch) = scratch.filter(|scratch| resolved.starts_with(scratch)) {
        return Decided::Grant(scratch.to_path_buf(), &SCRATCH);
    }
    // Words resolve against the working directory (or a `cd`'s); grants judge the project
    // counterpart, mapped once here.
    let resolved = &dirs.judged(resolved);
    let decided = |path: &Path| match governing_grant(role, path, dirs) {
        Some((grant, perms)) => Decided::Grant(grant, perms),
        None => Decided::NoGrant,
    };
    if !word.pattern {
        return decided(resolved);
    }
    let is_glob = |c: &Component| c.as_os_str().to_string_lossy().contains(['*', '?', '[']);
    let components: Vec<Component> = resolved.components().collect();
    let Some(first_glob) = components.iter().position(is_glob) else {
        return decided(resolved);
    };
    let prefix: PathBuf = components[..first_glob].iter().collect();
    let glob = components[first_glob].as_os_str().to_string_lossy();
    let reaches_deeper = role.paths.keys().any(|grant| {
        let grant = dirs.grant(grant);
        let Ok(below) = grant.strip_prefix(&prefix) else {
            return false;
        };
        match below.components().next() {
            Some(first) => {
                let name = first.as_os_str().to_string_lossy();
                glob.starts_with('.') || !name.starts_with('.')
            }
            None => false,
        }
    });
    if reaches_deeper {
        Decided::Straddles(prefix)
    } else {
        decided(&prefix)
    }
}

/// Whether an argument reads as a path: `.`/`..`, a dot- or tilde-prefixed name,
/// or anything with a `/` — but not a flag, a URL, or a phrase (a commit message
/// with a slash in it). A double-quoted word that starts in the home directory
/// (`"$HOME/My Files/x"`) is a path even with whitespace in it.
fn looks_like_path(word: &str) -> bool {
    !word.is_empty()
        && !word.starts_with('-')
        && !word.contains("://")
        && (!word.contains(char::is_whitespace) || (word.starts_with('"') && from_home(word)))
        && (word.starts_with(['.', '~']) || word.contains('/'))
}

/// Whether a path as written starts in the home directory: `~` or `~user`, or
/// `$HOME` or `${HOME}` bare or after a double quote (`"$HOME/x"`, `"$HOME"/x`). A
/// quoted `"~/x"` does not, since bash expands no quoted tilde; nor does
/// `'$HOME/x'`, which single quotes keep literal, or `$HOMEDIR`, another variable.
pub(crate) fn from_home(written: &str) -> bool {
    if written.starts_with('~') {
        return true;
    }
    let unquoted = written.strip_prefix('"').unwrap_or(written);
    unquoted.starts_with("${HOME}")
        || unquoted
            .strip_prefix("$HOME")
            .is_some_and(|rest| !rest.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_'))
}

#[cfg(test)]
mod test;
