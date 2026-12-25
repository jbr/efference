//! The shell lists in the gate and in the service worker (`web/public/sw.js`) agree
//! (docs/web-client.md "Installability"). The worker is served as written, with no build
//! step that could share a list with this crate, so its lists are read out of its source.
//! Only the strings may vary: an edit that changes anything else in a list or a predicate
//! fails here, and has to be made in the form written below as well.

use super::super::*;
use std::collections::BTreeSet;

const WORKER: &str = include_str!("../../../../../web/public/sw.js");

/// The worker's source between `open` and the first `close` after it, without line comments.
fn section(open: &str, close: &str) -> String {
    let (_, rest) = WORKER
        .split_once(open)
        .unwrap_or_else(|| panic!("sw.js has no {open:?}"));
    let (body, _) = rest
        .split_once(close)
        .unwrap_or_else(|| panic!("sw.js has no {close:?} after {open:?}"));
    body.lines()
        .map(|line| line.split_once("//").map_or(line, |(code, _)| code))
        .collect::<Vec<_>>()
        .join("\n")
}

/// `code` as its double-quoted strings, and everything else in it without whitespace, with
/// `""` where each string was.
fn parts(code: &str) -> (Vec<String>, String) {
    let (mut strings, mut skeleton) = (Vec::new(), String::new());
    for (index, piece) in code.split('"').enumerate() {
        if index % 2 == 1 {
            strings.push(piece.to_string());
            skeleton.push_str("\"\"");
        } else {
            skeleton.extend(piece.chars().filter(|c| !c.is_whitespace()));
        }
    }
    (strings, skeleton)
}

/// The entries of an array the worker declares as `const <name> = [..]`, which holds
/// nothing but strings.
fn list(name: &str) -> BTreeSet<String> {
    let (entries, skeleton) = parts(&section(&format!("const {name} = ["), "];"));
    let expected = vec!["\"\""; entries.len()].join(",");
    assert_eq!(
        skeleton.strip_suffix(',').unwrap_or(&skeleton),
        expected,
        "{name} holds something other than strings"
    );
    entries.into_iter().collect()
}

/// The strings in `code`, whose every other token is as `expected`, whitespace aside.
fn strings<const N: usize>(code: &str, expected: &str) -> [String; N] {
    let (strings, skeleton) = parts(code);
    assert_eq!(
        skeleton,
        parts(expected).1,
        "a form this test does not know"
    );
    strings.try_into().expect("as many strings as the form has")
}

fn set<const N: usize>(entries: [&str; N]) -> BTreeSet<String> {
    entries.map(str::to_string).into()
}

/// A route in one and not the other works online and fails from the home screen, or the
/// reverse.
#[test]
fn the_worker_falls_back_on_the_routes_the_gate_serves() {
    assert_eq!(list("SHELL_ROUTES"), set(SPA_ROUTES), "SPA_ROUTES");
    let [global, subtree] = strings(
        &section("const isShellRoute = (pathname) => {", "\n};"),
        r#"
        if (pathname === "") return true;
        const route = unprefixed(pathname);
        return SHELL_ROUTES.includes(route) || route.startsWith("");
        "#,
    );
    assert_eq!(
        BTreeSet::from([global]),
        set(GLOBAL_ROUTES),
        "GLOBAL_ROUTES"
    );
    assert_eq!(BTreeSet::from([subtree]), set(SPA_SUBTREES), "SPA_SUBTREES");
}

/// A file in the gate's lists alone is missing from an offline start, and one in the
/// worker's alone is answered `401`. The gate has two entries the worker does not cache:
/// the worker's own script, and the launch images, which iOS reads only when the app is
/// added to the home screen.
#[test]
fn the_worker_caches_the_files_the_gate_serves() {
    let mut assets = list("SHELL_ASSETS");
    assert!(assets.insert("/sw.js".into()), "sw.js precaches itself");
    assert_eq!(assets, set(SHELL_ASSETS), "SHELL_ASSETS");

    let prefixes: [String; 2] = strings(
        &section("const isCacheable = (pathname) =>", ";\n"),
        r#"
        pathname.startsWith("") ||
        pathname.startsWith("") ||
        SHELL_ASSETS.includes(pathname)
        "#,
    );
    // The gate names a directory without its trailing slash, and `under` adds it.
    let mut directories = BTreeSet::from(prefixes.map(|prefix| {
        prefix
            .strip_suffix('/')
            .unwrap_or_else(|| panic!("{prefix:?} is not a directory prefix"))
            .to_string()
    }));
    assert!(
        directories.insert("/splash".into()),
        "sw.js caches the launch images"
    );
    assert_eq!(directories, set(ASSET_PREFIXES), "ASSET_PREFIXES");
}
