use std::os::unix::fs::PermissionsExt as _;

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};

use super::*;
use crate::config::user_config::InferenceConfig;
use crate::platform::secrets::{Secrets, inference_name, mcp_name, oauth_name};
use crate::platform::testing::temp_dir;

mod processes;

/// A store at `~/.efference/secrets` under a scratch home, and the guard that removes it.
fn scratch(label: &str) -> (tempfile::TempDir, FileStore) {
    let home = temp_dir(label);
    let store = FileStore::new(home.path().join(RELATIVE_PATH));
    (home, store)
}

fn mode(path: &Path) -> u32 {
    std::fs::symlink_metadata(path).unwrap().mode() & 0o777
}

fn set_mode(path: &Path, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

fn items(pairs: &[(&str, &str)]) -> Items {
    pairs
        .iter()
        .map(|(name, value)| ((*name).to_string(), (*value).to_string()))
        .collect()
}

/// Every name a credential is kept under round trips, is replaced, and is removed; a
/// value no line-based store takes whole (line breaks, a NUL, quotes, ten kilobytes)
/// comes back unchanged; and removing what is absent is not an error.
#[test]
fn every_credential_class_round_trips_and_is_replaced_and_deleted() {
    let (_home, store) = scratch("file-round-trip");
    let classes = [
        (inference_name("anthropic"), "sk-ant-api03-key"),
        (
            oauth_name("codex"),
            r#"{"access":"a","refresh":"r","expires":1}"#,
        ),
        (mcp_name("https://mcp.example/mcp"), r#"{"token":"t"}"#),
        ("root".to_string(), "c2VjcmV0LXJvb3Q"),
    ];
    for (name, _) in &classes {
        assert_eq!(store.get(name).unwrap(), None);
    }
    for (name, value) in &classes {
        store.set(name, value).unwrap();
    }
    for (name, value) in &classes {
        assert_eq!(store.get(name).unwrap().as_deref(), Some(*value));
    }
    let long = format!("one\ntwo\r\0\"quoted\" \\ {}", "x".repeat(10_000));
    store.set("mcp:long", &long).unwrap();
    assert_eq!(
        store.get("mcp:long").unwrap().as_deref(),
        Some(long.as_str())
    );
    store.set(&classes[0].0, "replaced").unwrap();
    assert_eq!(
        store.get(&classes[0].0).unwrap().as_deref(),
        Some("replaced")
    );
    for (name, _) in &classes {
        store.delete(name).unwrap();
        assert_eq!(store.get(name).unwrap(), None);
        store.delete(name).unwrap();
    }
    assert_eq!(store.read().unwrap(), items(&[("mcp:long", &long)]));
}

/// `[secrets] store = "file"` names the store under the home directory, through the same
/// read every process makes, and opens nothing else: no keychain, no Secret Service, no
/// prompt. A first bind mints its root there, since a missing item there is reliably
/// missing.
#[test]
fn the_table_names_the_store_under_home_and_a_root_is_minted_there() {
    let home = temp_dir("file-home");
    std::fs::create_dir_all(home.path().join(".efference")).unwrap();
    std::fs::write(
        home.path().join(".efference/config.toml"),
        "[secrets]\nstore = \"file\"\n",
    )
    .unwrap();
    let secrets = InferenceConfig::secrets_under(home.path()).unwrap();
    assert_eq!(secrets.describe(), DESCRIPTION);
    assert!(!secrets.runs_commands());
    assert_eq!(secrets.open(), Ok(()));

    crate::platform::auth::Root::load(&secrets).unwrap();
    let minted = secrets.get("root").unwrap().expect("a minted root");
    crate::platform::auth::Root::load(&secrets).unwrap();
    assert_eq!(secrets.get("root").unwrap(), Some(minted));
    let on_disk = FileStore::new(home.path().join(".efference/secrets"));
    assert_eq!(on_disk.read().unwrap().len(), 1);
}

/// The directory is `0700` and every file in it `0600`, the staged copy included, whatever
/// the modes of the files around it.
#[test]
fn the_directory_and_every_file_in_it_are_the_owners_alone() {
    let (_home, store) = scratch("file-modes");
    let mut staged = None;
    store
        .update(
            |items| {
                items.insert("root".to_string(), "value".to_string());
                true
            },
            &mut |step| {
                if step == Step::Staged {
                    staged = Some(mode(&store.dir.join(STAGED)));
                }
            },
        )
        .unwrap();
    assert_eq!(staged, Some(0o600));
    assert_eq!(mode(&store.dir), 0o700);
    assert_eq!(mode(&store.dir.join(STORE)), 0o600);
    assert_eq!(mode(&store.dir.join(LOCK)), 0o600);
    assert!(!store.dir.join(STAGED).exists());
}

/// No value, item name or common encoding of a value is in any file of the store, and two
/// writes of the same items differ, so equal values do not look equal.
#[test]
fn no_value_or_name_is_in_the_store_in_plaintext() {
    let (_home, store) = scratch("file-plaintext");
    let key = "sk-ant-api03-CANARY-0123456789abcdef";
    store.set("inference:anthropic", key).unwrap();
    store
        .set("oauth:codex", r#"{"refresh_token":"rt-CANARY-grant"}"#)
        .unwrap();
    let everything = || -> Vec<u8> {
        let mut bytes = Vec::new();
        for entry in std::fs::read_dir(&store.dir).unwrap() {
            bytes.extend(std::fs::read(entry.unwrap().path()).unwrap());
        }
        bytes
    };
    let text = String::from_utf8_lossy(&everything()).into_owned();
    let hex: String = key.bytes().map(|byte| format!("{byte:02x}")).collect();
    for needle in [
        key.to_string(),
        "CANARY".to_string(),
        "inference:anthropic".to_string(),
        "refresh_token".to_string(),
        STANDARD.encode(key),
        URL_SAFE_NO_PAD.encode(key),
        hex,
    ] {
        assert!(!text.contains(&needle), "{needle:?} is in the store");
    }
    let before = std::fs::read(store.dir.join(STORE)).unwrap();
    store.set("inference:anthropic", key).unwrap();
    assert_ne!(std::fs::read(store.dir.join(STORE)).unwrap(), before);
}

/// The bytes for a given nonce are fixed, so a file one build wrote is the file every
/// build reads: no key comes from the build, the machine, or a password. A change to the
/// label, the layout or the checksum fails this, and is a new format version. The
/// expected bytes were computed independently of this code, from the format as
/// docs/secrets.md describes it.
#[test]
fn the_format_is_pinned() {
    let pinned = items(&[("inference:a", "sk-1"), ("root", "r00t")]);
    let bytes = format::encode_with(&pinned, [7; 16]);
    assert_eq!(
        String::from_utf8(bytes.clone()).unwrap(),
        "efference-secrets 1\n\
         BwcHBwcHBwcHBwcHBwcHB/pQxolA88T1zvpq51FF8Vw6oTZHeZin5mO2Pv7pABnrPdOgvWvhUPjc12I5Xmu71gx0\
         aeN3UXXZ3n3DZwna/bWkxQLl\n"
    );
    assert_eq!(format::decode(&bytes).unwrap(), pinned);
}

/// A missing directory, a missing `store` and a missing name are each an absent item,
/// and reading creates nothing. A `store` that cannot be read back fails every operation,
/// in words that never include a value, and is left byte for byte as it was.
#[test]
fn a_missing_item_is_absent_and_a_damaged_store_is_an_error_that_writes_nothing() {
    let (_home, store) = scratch("file-damaged");
    assert_eq!(store.get("root").unwrap(), None);
    store.delete("root").unwrap();
    assert!(!store.dir.exists(), "reading created the directory");
    store.open().unwrap();
    assert_eq!(store.get("root").unwrap(), None);
    store.set("root", "kept-value").unwrap();
    assert_eq!(store.get("inference:a").unwrap(), None);

    let path = store.dir.join(STORE);
    let good = std::fs::read(&path).unwrap();
    let mut changed = good.clone();
    let at = good.len() - 12;
    changed[at] = if changed[at] == b'A' { b'B' } else { b'A' };
    let damaged = [
        ("cut short", good[..good.len() / 2].to_vec(), "cut short"),
        ("a changed byte", changed, ""),
        ("empty", Vec::new(), "does not start"),
        (
            "a later version",
            b"efference-secrets 2\nAAAA\n".to_vec(),
            "format version",
        ),
        (
            "plain text",
            b"root=kept-value\n".to_vec(),
            "does not start",
        ),
    ];
    for (what, bytes, why) in damaged {
        std::fs::write(&path, &bytes).unwrap();
        let errors = [
            store.get("root").unwrap_err(),
            store.set("inference:a", "new-value").unwrap_err(),
            store.delete("root").unwrap_err(),
            store.open().unwrap_err(),
        ];
        for error in errors {
            assert!(
                error.contains("cannot be read as a secret store") && error.contains(why),
                "{what}: {error}"
            );
            assert!(
                !error.contains("kept-value") && !error.contains("new-value"),
                "{what}: {error}"
            );
        }
        assert_eq!(std::fs::read(&path).unwrap(), bytes, "{what}: rewritten");
        assert!(!store.dir.join(STAGED).exists(), "{what}: staged");
    }

    let error = Secrets::file(store.dir.clone())
        .set("root", "new-value")
        .unwrap_err()
        .to_string();
    assert!(
        error.starts_with("could not write secret `root`: ") && !error.contains("new-value"),
        "{error}"
    );
}

/// A directory or file open to other users, or one that belongs to another, is refused
/// with how to fix it, and left as it is: the store tightens nothing.
#[test]
fn paths_open_to_others_or_owned_by_another_user_are_refused_and_left_alone() {
    let (_home, store) = scratch("file-modes-refused");
    store.set("root", "value").unwrap();

    set_mode(&store.dir, 0o755);
    for error in [
        store.get("root").unwrap_err(),
        store.set("root", "other").unwrap_err(),
        store.open().unwrap_err(),
    ] {
        assert!(
            error.contains("is open to other users (mode 755)") && error.contains("chmod 700"),
            "{error}"
        );
    }
    assert_eq!(mode(&store.dir), 0o755);
    set_mode(&store.dir, 0o700);

    let file = store.dir.join(STORE);
    set_mode(&file, 0o640);
    for error in [
        store.get("root").unwrap_err(),
        store.delete("root").unwrap_err(),
    ] {
        assert!(
            error.contains("is open to other users (mode 640)") && error.contains("chmod 600"),
            "{error}"
        );
    }
    assert_eq!(mode(&file), 0o640);
    set_mode(&file, 0o600);

    // Only an update opens the lock.
    set_mode(&store.dir.join(LOCK), 0o666);
    assert!(store.set("root", "other").unwrap_err().contains("mode 666"));
    assert_eq!(store.get("root").unwrap().as_deref(), Some("value"));
    set_mode(&store.dir.join(LOCK), 0o600);

    // A store expecting another owner sees this one as another user's.
    let foreign = FileStore {
        owner: store.owner.wrapping_add(1),
        ..store.clone()
    };
    let error = foreign.get("root").unwrap_err();
    assert!(error.contains("belongs to another user"), "{error}");
    assert_eq!(store.get("root").unwrap().as_deref(), Some("value"));
}

/// A symbolic link in place of the directory, `store` or `lock` is refused rather than
/// followed, and so is a path of the wrong kind.
#[test]
fn links_and_paths_of_the_wrong_kind_are_refused() {
    let root = temp_dir("file-links");
    let at = |name: &str| root.path().join(name);
    let real = FileStore::new(at("real"));
    real.set("root", "value").unwrap();

    std::os::unix::fs::symlink(at("real"), at("linked")).unwrap();
    let linked = FileStore::new(at("linked"));
    for error in [
        linked.get("root").unwrap_err(),
        linked.set("root", "other").unwrap_err(),
    ] {
        assert!(error.contains("is a symbolic link"), "{error}");
    }

    let own = FileStore::new(at("own"));
    own.open().unwrap();
    std::os::unix::fs::symlink(at("real").join(STORE), own.dir.join(STORE)).unwrap();
    for error in [
        own.get("root").unwrap_err(),
        own.set("root", "other").unwrap_err(),
    ] {
        assert!(error.contains("is a symbolic link"), "{error}");
    }
    assert!(
        std::fs::symlink_metadata(own.dir.join(STORE))
            .unwrap()
            .file_type()
            .is_symlink()
    );

    let locked = FileStore::new(at("locked"));
    locked.open().unwrap();
    std::os::unix::fs::symlink(at("real").join(LOCK), locked.dir.join(LOCK)).unwrap();
    assert!(
        locked
            .set("root", "other")
            .unwrap_err()
            .contains("is a symbolic link")
    );

    let nested = FileStore::new(at("nested"));
    nested.open().unwrap();
    std::fs::create_dir(nested.dir.join(STORE)).unwrap();
    assert!(
        nested
            .get("root")
            .unwrap_err()
            .contains("is not a regular file")
    );

    std::fs::write(at("plain"), "not a directory").unwrap();
    assert!(
        FileStore::new(at("plain"))
            .get("root")
            .unwrap_err()
            .contains("is not a directory")
    );
    assert_eq!(real.get("root").unwrap().as_deref(), Some("value"));
}

/// A flush that fails for the directory named `name`, as a full disk or a failing device
/// would make it, and flushes any other.
fn refuse(dir: &Path, name: &str) -> io::Result<()> {
    if dir.file_name() == Some(std::ffi::OsStr::new(name)) {
        Err(io::Error::other("injected flush failure"))
    } else {
        flush_dir(dir)
    }
}

/// An update returns `Ok` only once it is on disk (docs/secrets.md): the parent of every
/// directory it created is flushed after the creation, and the store's directory after
/// the rename. A flush that fails is the update's error, naming paths and no value. Each
/// directory flush below fails at one name, and the update fails exactly when that
/// directory is flushed.
#[test]
fn an_update_flushes_what_it_created_and_a_failed_flush_is_its_error() {
    let cases: [(&str, fn(&Path) -> io::Result<()>); 4] = [
        // The existing directory `one` is created in.
        ("root", |dir| refuse(dir, "root")),
        ("one", |dir| refuse(dir, "one")),
        ("two", |dir| refuse(dir, "two")),
        // The store's own directory, flushed after the rename.
        ("secrets", |dir| refuse(dir, "secrets")),
    ];
    for (name, flush) in cases {
        let home = temp_dir("file-flush");
        std::fs::create_dir(home.path().join("root")).unwrap();
        let dir = home.path().join("root/one/two/secrets");
        let store = FileStore {
            flush,
            ..FileStore::new(dir.clone())
        };
        let error = store.set("inference:x", "sk-flushed-value").unwrap_err();
        assert!(error.contains("could not flush"), "{name}: {error}");
        assert!(error.contains("injected flush failure"), "{name}: {error}");
        assert!(!error.contains("sk-flushed-value"), "{name}: {error}");
        if name == "secrets" {
            // The rename happened: the change is visible, and the error says it may not
            // last.
            assert!(error.contains("may not survive a crash"), "{error}");
            assert_eq!(
                FileStore::new(dir.clone())
                    .get("inference:x")
                    .unwrap()
                    .as_deref(),
                Some("sk-flushed-value")
            );
            assert!(store.delete("inference:x").is_err());
        }
        for created in ["root/one", "root/one/two", "root/one/two/secrets"] {
            let path = home.path().join(created);
            if path.exists() {
                assert_eq!(mode(&path), DIR_MODE, "{created}");
            }
        }
    }

    // With every directory already there, nothing is created, so nothing above the store
    // is flushed: a flush that fails at `root` fails no update.
    let home = temp_dir("file-flush-existing");
    let dir = home.path().join("root/one/two/secrets");
    FileStore::new(dir.clone()).set("inference:x", "a").unwrap();
    let store = FileStore {
        flush: |dir| refuse(dir, "root"),
        ..FileStore::new(dir)
    };
    store.set("inference:x", "b").unwrap();
    store.delete("inference:x").unwrap();
}
