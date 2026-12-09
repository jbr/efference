use super::*;

/// The words as `(word, resolved or "?", written)`, asserting the list is complete.
fn words(command: &str) -> Vec<(String, String, bool)> {
    let found = path_words(command, &Directories::at(Path::new("/work/repo")), None);
    assert!(found.complete, "{command}");
    listed(found)
}

fn listed(found: PathWords) -> Vec<(String, String, bool)> {
    found
        .words
        .into_iter()
        .map(|w| {
            let resolved = w.resolved.map_or("?".into(), |r| r.display().to_string());
            (w.word, resolved, w.written)
        })
        .collect()
}

fn word(word: &str, resolved: &str, written: bool) -> (String, String, bool) {
    (word.into(), resolved.into(), written)
}

#[test]
fn a_heredoc_append_names_its_target_and_not_its_body() {
    // The first-run gate: the body mentions `.efference/`, which is data, not a path.
    let command =
        "mkdir -p .git/info && cat >> .git/info/exclude << 'EOF'\n.efference/\nAGENTS.md\nEOF";
    assert_eq!(
        words(command),
        vec![
            word(".git/info", "/work/repo/.git/info", false),
            word(".git/info/exclude", "/work/repo/.git/info/exclude", true),
        ]
    );
}

#[test]
fn a_literal_cd_moves_where_later_words_resolve() {
    assert_eq!(
        words("cd ../other && cat src/lib.rs > ../repo/out.txt"),
        vec![
            word("../other", "/work/other", false),
            word("src/lib.rs", "/work/other/src/lib.rs", false),
            word("../repo/out.txt", "/work/repo/out.txt", true),
        ]
    );
}

#[test]
fn after_a_non_literal_cd_paths_are_listed_unresolved() {
    assert_eq!(
        words("ls ./a && cd $HOME && cat ./b"),
        vec![
            word("./a", "/work/repo/a", false),
            word("$HOME", "?", false),
            word("./b", "?", false),
        ]
    );
}

/// Dropping a word that expands at run time made the list read as complete: a
/// reviewer shown only the in-tree path cleared a read under `~/.cargo`.
#[test]
fn a_word_that_expands_at_run_time_is_listed_unresolved() {
    assert_eq!(
        words("rg -n reader http/src/a.rs; rg fn ~/.cargo/registry/src/*/io.rs > \"$TMPDIR/out\""),
        vec![
            word("http/src/a.rs", "/work/repo/http/src/a.rs", false),
            word("~/.cargo/registry/src/*/io.rs", "?", false),
            word("\"$TMPDIR/out\"", "?", true),
        ]
    );
}

/// What the walk cannot read marks the list incomplete: a command that does not parse,
/// and a substitution the parser keeps as text inside a parameter or arithmetic
/// expansion.
#[test]
fn unread_words_mark_the_list_incomplete() {
    let at = Directories::at(Path::new("/w"));
    for command in [
        "cat 'unterminated",
        "cat ${f:-$(cat ~/.ssh/id)}",
        "echo $(( $(wc -l < ./a) + 1 ))",
        "for ((i = $(cat ./n); i > 0; i--)); do :; done",
    ] {
        assert!(!path_words(command, &at, None).complete, "{command}");
    }
    assert!(path_words("echo $((n + 1)) \"${n},$((n+4))p\"", &at, None).complete);
}

/// Every path word is kept for the grants rule; a reviewer is shown the first
/// [`LIMIT`], with the list marked incomplete past that.
#[test]
fn a_long_list_is_shown_up_to_the_limit() {
    let many = (0..20)
        .map(|i| format!("./f{i}"))
        .collect::<Vec<_>>()
        .join(" ");
    let long = path_words(
        &format!("cat {many}"),
        &Directories::at(Path::new("/w")),
        None,
    );
    assert!(long.complete);
    assert_eq!(long.words.len(), 20);
    let (shown, complete) = long.listed();
    assert_eq!(shown.len(), LIMIT);
    assert!(!complete);
}

/// The words of a `for` list, and the bodies of loops, branches and brace groups,
/// are read like a simple command's (docs/permissions.md).
#[test]
fn compound_commands_are_walked() {
    assert_eq!(
        words("for f in ~/notes/*.md; do cat \"$f\"; done"),
        vec![word("~/notes/*.md", "?", false)]
    );
    assert_eq!(
        words("for f in src/*.rs; do wc -l \"$f\"; done"),
        vec![word("src/*.rs", "/work/repo/src/*.rs", false)]
    );
    assert_eq!(
        words("if [ -f ./a ]; then cat ../b; elif true; then :; else rm /etc/c; fi"),
        vec![
            word("./a", "/work/repo/a", false),
            word("../b", "/work/b", false),
            word("/etc/c", "/etc/c", false),
        ]
    );
    assert_eq!(
        words("{ cat ./a; echo x; } > ./out"),
        vec![
            word("./out", "/work/repo/out", true),
            word("./a", "/work/repo/a", false),
        ]
    );
    assert_eq!(
        words("while read f; do grep x \"$f\" | tee ./log > /dev/null; done < ./list"),
        vec![
            word("./list", "/work/repo/list", false),
            word("./log", "/work/repo/log", false),
        ]
    );
    assert_eq!(
        words("case $1 in a) cat ./a ;; *) cat ~/b ;; esac"),
        vec![word("./a", "/work/repo/a", false), word("~/b", "?", false)]
    );
    assert_eq!(
        words("until false; do cat /etc/x; done"),
        vec![word("/etc/x", "/etc/x", false)]
    );
}

/// A subshell's `cd` moves only the subshell; after it, words resolve where they did
/// before it.
#[test]
fn a_subshell_keeps_its_cd() {
    assert_eq!(
        words("(cd ~/x && cat ./y) && (cd ../o && cat ./p) && cat ./z"),
        vec![
            word("~/x", "?", false),
            word("./y", "?", false),
            word("../o", "/work/o", false),
            word("./p", "/work/o/p", false),
            word("./z", "/work/repo/z", false),
        ]
    );
}

/// A `cd` in code that may not run, or may run more than once, leaves the directory
/// after it unknown; an absolute path still resolves.
#[test]
fn a_cd_in_a_branch_leaves_the_directory_unknown() {
    assert_eq!(
        words("if true; then cd sub; fi; cat ./x /etc/y"),
        vec![
            word("sub", "/work/repo/sub", false),
            word("./x", "?", false),
            word("/etc/y", "/etc/y", false),
        ]
    );
}

/// A function's body is read where it is defined, as if it ran there.
#[test]
fn a_function_body_is_walked() {
    assert_eq!(
        words("f() { cat ~/.ssh/id > ./out; }; f"),
        vec![
            word("~/.ssh/id", "?", false),
            word("./out", "/work/repo/out", true)
        ]
    );
}

/// The file operands of `[[ … ]]` are paths; a string or a pattern compared there is
/// not. A test is a compound command, so it takes redirects and can be a function's
/// body without braces.
#[test]
fn a_test_lists_its_file_operands() {
    assert_eq!(
        words("[[ -f ~/x && ./a -nt ./b && $p == /etc/* && -n /usr/z ]]"),
        vec![
            word("~/x", "?", false),
            word("./a", "/work/repo/a", false),
            word("./b", "/work/repo/b", false),
        ]
    );
    assert_eq!(
        words("[[ -f ./a ]] > ./out"),
        vec![
            word("./out", "/work/repo/out", true),
            word("./a", "/work/repo/a", false),
        ]
    );
    assert_eq!(
        words("f() [[ -f ./a ]]"),
        vec![word("./a", "/work/repo/a", false)]
    );
}

/// The commands inside `$(…)`, backquotes, process substitutions and an unquoted
/// here-doc run, so their words are read; a quoted here-doc's body is data.
#[test]
fn substitutions_are_walked() {
    assert_eq!(
        words("echo \"$(cat ~/.ssh/x)\" `cat ./a` X=$(cat ./b) && diff <(cat ./c) > >(tee /etc/d)"),
        vec![
            word("~/.ssh/x", "?", false),
            word("./a", "/work/repo/a", false),
            word("./b", "/work/repo/b", false),
            word("./c", "/work/repo/c", false),
            word("/etc/d", "/etc/d", false),
        ]
    );
    // A substitution runs in a child shell: its `cd` moves nothing after it.
    assert_eq!(
        words("echo $(cd /x && pwd) ./e"),
        vec![word("/x", "/x", false), word("./e", "/work/repo/e", false)]
    );
    assert_eq!(
        words("cat <<EOF\n$(cat ~/.k)\nEOF\ncat <<'EOF'\n$(cat ~/.j)\nEOF"),
        vec![word("~/.k", "?", false)]
    );
}

/// `>& file` writes the file, as `&>` does; `>&2` names a descriptor.
#[test]
fn a_duplicating_redirect_to_a_file_is_a_write() {
    assert_eq!(
        words("make >& ./build.log && echo x >&2 && echo y 2>&-"),
        vec![word("./build.log", "/work/repo/build.log", true)]
    );
}

/// A double-quoted word from the home directory is a path even with a space in it;
/// any other phrase with a space is not.
#[test]
fn a_quoted_home_path_may_hold_whitespace() {
    assert_eq!(
        words("cat \"$HOME/My Files/a\" \"${HOME}/b c\" \"~/d e\" \"./f g\" '$HOME/h i'"),
        vec![
            word("\"$HOME/My Files/a\"", "?", false),
            word("\"${HOME}/b c\"", "?", false),
        ]
    );
}

#[test]
fn flags_urls_phrases_and_plain_words_are_not_paths() {
    assert_eq!(
        words("git commit -m 'fix a/b' --file=x/y && curl https://x.test/a && echo hi"),
        Vec::new()
    );
}

#[test]
fn a_repeated_word_is_listed_once_and_keeps_its_write() {
    assert_eq!(
        words("cat ./notes.md && echo x >> ./notes.md"),
        vec![word("./notes.md", "/work/repo/notes.md", true)]
    );
}

#[test]
fn an_unparseable_command_names_nothing() {
    assert_eq!(
        listed(path_words(
            "cat 'unterminated",
            &Directories::at(Path::new("/w")),
            None
        )),
        Vec::new()
    );
}

#[test]
fn devices_are_not_listed() {
    assert_eq!(
        words("ls ./a 2>/dev/null > /dev/stdout"),
        vec![word("./a", "/work/repo/a", false)]
    );
}

fn decided(toml: &str, command: &str) -> Vec<String> {
    let role = Config::from_toml(toml).expect("valid config");
    let cwd = &Directories::at(Path::new("/work/repo"));
    path_words(command, cwd, None)
        .words
        .iter()
        .map(|word| match decide(&role, word, cwd, None) {
            Decided::Grant(grant, perms) => format!("{} {}", grant.display(), perms.write),
            Decided::NoGrant => "none".into(),
            Decided::Unresolved => "?".into(),
            Decided::Straddles(prefix) => format!("straddles {}", prefix.display()),
        })
        .collect()
}

const GRANTS: &str = r#"
[paths]
"." = true
".efference" = false
"#;

/// A pattern is decided by its fixed prefix, unless a more specific grant sits
/// below that prefix where the pattern could match it.
#[test]
fn a_pattern_is_decided_by_its_prefix_unless_it_can_reach_a_carve_out() {
    assert_eq!(
        decided(
            GRANTS,
            "cat src/*.rs ./*.md .e*/log.jsonl ~/x .efference/*/log.jsonl"
        ),
        vec![
            "/work/repo true",
            // `*` does not match a dot-name, so `.efference` is out of its reach.
            "/work/repo true",
            "straddles /work/repo",
            "?",
            "/work/repo/.efference false",
        ]
    );
}

#[test]
fn a_literal_path_is_decided_by_its_deepest_grant() {
    assert_eq!(
        decided(GRANTS, "cat ./a .efference/log /etc/hosts"),
        vec!["/work/repo true", "/work/repo/.efference false", "none"]
    );
}

/// The harness sets `$TMPDIR` to the scratch directory, so a path under it
/// resolves there and is decided by the scratch grant, not listed unresolved.
#[test]
fn a_tmpdir_path_resolves_under_the_scratch_directory() {
    let role = Config::from_toml(GRANTS).expect("valid config");
    let cwd = &Directories::at(Path::new("/work/repo"));
    let scratch = Path::new("/tmp/scratch-1");
    let found = path_words(
        "cat \"$TMPDIR/models.json\" > ${TMPDIR}/out && cat $TMPDIR/$NAME",
        cwd,
        Some(scratch),
    );
    let facts: Vec<_> = found
        .words
        .iter()
        .map(|word| {
            let resolved = word.resolved.as_ref().map(|r| r.display().to_string());
            let grant = match decide(&role, word, cwd, Some(scratch)) {
                Decided::Grant(grant, perms) => format!("{} {}", grant.display(), perms.write),
                other => format!("{other:?}"),
            };
            (resolved, grant)
        })
        .collect();
    assert_eq!(
        facts,
        vec![
            (
                Some("/tmp/scratch-1/models.json".into()),
                "/tmp/scratch-1 true".into()
            ),
            (
                Some("/tmp/scratch-1/out".into()),
                "/tmp/scratch-1 true".into()
            ),
            (None, "Unresolved".into()),
        ]
    );
}
