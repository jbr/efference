//! The checks that need no tool beyond cargo: the entries of `bundled.toml` cover what
//! the build embeds, and the licence files they name exist. That the document is
//! current with the dependency graph, the web build and those files is checked by
//! `scripts/licenses.py --check`, which CI runs (docs/README.md, "Third-party
//! licenses"); a stale document does not fail `cargo test`.

use serde::Deserialize;
use std::collections::BTreeSet;
use std::path::Path;

const ROOT: &str = env!("CARGO_MANIFEST_DIR");

fn read(path: &str) -> String {
    std::fs::read_to_string(Path::new(ROOT).join(path)).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// The release targets, as dist builds them, which are the targets cargo-about is
/// given.
#[test]
fn about_toml_targets_are_the_release_targets() {
    let targets = |path: &str, table: Option<&str>| -> Vec<String> {
        let document: toml_edit::DocumentMut = read(path).parse().unwrap();
        let item = match table {
            Some(table) => &document[table]["targets"],
            None => &document["targets"],
        };
        let array = item
            .as_array()
            .unwrap_or_else(|| panic!("{path} lists no targets"));
        array
            .iter()
            .map(|target| target.as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(
        targets("assets/licenses/about.toml", None),
        targets("dist-workspace.toml", Some("dist")),
        "about.toml's targets are dist-workspace.toml's, so the crates listed are those \
         some release links"
    );
}

/// `assets/licenses/bundled.toml`: what the binary embeds besides the crates
/// and the web client.
#[derive(Deserialize)]
struct Bundled {
    library: Vec<Entry>,
    theme: Vec<Entry>,
    data: Vec<Entry>,
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
struct Entry {
    name: String,
    /// The `LIBRARIES` name a library is loaded by.
    load: Option<String>,
    /// The directory or file the entry covers, under `assets/`.
    path: String,
    /// efference's own, which needs no notice.
    #[serde(default)]
    own: bool,
    license_file: Option<String>,
}

fn bundled() -> Bundled {
    toml_edit::de::from_str(&read("assets/licenses/bundled.toml")).unwrap()
}

/// Whether an entry's path holds anything: an uninitialized submodule is an empty
/// directory, and builds without its themes.
fn present(entry: &Entry) -> bool {
    let path = Path::new(ROOT).join("assets").join(&entry.path);
    assert!(
        path.exists(),
        "bundled.toml names {}, which is not under assets/",
        entry.path
    );
    !path.is_dir() || std::fs::read_dir(&path).unwrap().next().is_some()
}

/// Every entry that is not efference's own names a licence file with text in it.
fn assert_licence_files_exist(entries: &[Entry]) {
    for entry in entries.iter().filter(|entry| !entry.own && present(entry)) {
        let file = entry
            .license_file
            .as_deref()
            .unwrap_or_else(|| panic!("{} names no licence file", entry.name));
        assert!(
            !read(&format!("assets/{file}")).trim().is_empty(),
            "{}'s licence file assets/{file} is empty",
            entry.name
        );
    }
}

/// The paths under `assets/<dir>` the build embeds, for `bundled.toml` to cover: each
/// directory that is not empty, and each top-level file `keep` selects.
fn embedded(dir: &str, keep: impl Fn(&Path) -> bool) -> Vec<String> {
    let mut paths: Vec<String> = std::fs::read_dir(Path::new(ROOT).join("assets").join(dir))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            if path.is_dir() {
                std::fs::read_dir(path).unwrap().next().is_some()
            } else {
                keep(path)
            }
        })
        .map(|path| format!("{dir}/{}", path.file_name().unwrap().to_str().unwrap()))
        .collect();
    paths.sort();
    paths
}

fn assert_covered(kind: &str, embedded: &[String], entries: &[Entry]) {
    let recorded: BTreeSet<&str> = entries.iter().map(|entry| entry.path.as_str()).collect();
    let unrecorded: Vec<&String> = embedded
        .iter()
        .filter(|path| !recorded.contains(path.as_str()))
        .collect();
    assert!(
        unrecorded.is_empty(),
        "{kind} with no entry in assets/licenses/bundled.toml: {unrecorded:?}"
    );
}

/// Every library an artifact can load, and every vendored build, has a recorded
/// licence file.
#[test]
fn every_artifact_library_has_a_recorded_licence() {
    let bundled = bundled();
    for library in crate::listeners::artifacts::libraries::LIBRARIES {
        assert!(
            bundled
                .library
                .iter()
                .any(|entry| entry.load.as_deref() == Some(library.name)),
            "library {:?} has no entry in assets/licenses/bundled.toml",
            library.name
        );
    }
    assert_covered(
        "artifact-libs directories",
        &embedded("artifact-libs", |_| false),
        &bundled.library,
    );
    assert_licence_files_exist(&bundled.library);
}

/// Every theme build.rs compiles in — the bundled default, a theme file at the top of
/// `assets/themes`, an initialized submodule — has a recorded licence file. An
/// uninitialized submodule contributes no theme, so it is skipped.
#[test]
fn every_built_in_theme_has_a_recorded_licence() {
    let bundled = bundled();
    let themes = embedded("themes", |path| {
        path.extension().is_some_and(|ext| ext == "tmTheme")
    });
    assert_covered("themes", &themes, &bundled.theme);
    assert_licence_files_exist(&bundled.theme);
    assert_licence_files_exist(&bundled.data);
}
