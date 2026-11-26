//! The default room a project's sessions share (docs/rooms.md).
//!
//! A room name is an exact string; the project's default room is derived from the
//! **project root** — never the working directory — so every worktree of one project
//! shares it, and two unrelated projects with the same directory name do not. The
//! readable half is the project directory's own name; the discriminator is a short
//! digest of the canonical root, which is why the caller must pass a canonical path.
//!
//! The module imports nothing from the crate, like its parent, so the preamble builder,
//! the host registry and the tests can all name a room without reaching a subsystem.

use std::path::Path;

use sha2::{Digest, Sha256};

/// Hex digits of the root digest kept in the name. Eight is enough to separate the
/// projects one host serves, and short enough that an agent can type the name.
pub const DIGEST_DIGITS: usize = 8;

/// The project root's default room: `<directory name>@<8 hex of sha256(root)>`, e.g.
/// `efference@9f3a1c2b`. `project` must be the canonical project root (docs/worktrees.md):
/// the digest separates unrelated projects whose directory names collide.
pub fn default_room_name(project: &Path) -> String {
    let base = project.file_name().map_or_else(
        || "root".to_string(),
        |name| name.to_string_lossy().into_owned(),
    );
    let readable = readable(&base);
    let mut hasher = Sha256::new();
    hasher.update(project.as_os_str().as_encoded_bytes());
    let digest = hasher.finalize();
    let hex: String = digest[..DIGEST_DIGITS / 2]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("{readable}@{hex}")
}

/// A directory name as a room-name segment: letters, digits, `.`, `_` and `-` kept,
/// everything else (a space, a slash, non-ASCII) collapsed to `-`. Empty stays `root`.
fn readable(base: &str) -> String {
    let mut out = String::with_capacity(base.len());
    let mut last_dash = false;
    for character in base.chars() {
        if character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-') {
            out.push(character);
            last_dash = false;
        } else if !last_dash {
            out.push('-');
            last_dash = true;
        }
    }
    let trimmed = out.trim_matches('-');
    match trimmed.is_empty() {
        true => "root".to_string(),
        false => trimmed.to_string(),
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn a_project_name_is_readable_and_digest_suffixed() {
        let name = default_room_name(&PathBuf::from("/Users/jbr/code/efference"));
        assert!(name.starts_with("efference@"), "{name}");
        assert_eq!(name.len(), "efference@".len() + DIGEST_DIGITS);
        assert!(
            name.split_once('@')
                .unwrap()
                .1
                .chars()
                .all(|c| c.is_ascii_hexdigit())
        );
    }

    #[test]
    fn worktrees_of_one_project_share_the_name() {
        let project = PathBuf::from("/Users/jbr/code/efference");
        assert_eq!(default_room_name(&project), default_room_name(&project));
    }

    #[test]
    fn same_basename_projects_differ() {
        let a = default_room_name(&PathBuf::from("/work/a/efference"));
        let b = default_room_name(&PathBuf::from("/work/b/efference"));
        assert_ne!(a, b, "{a} and {b} must not share a room");
        assert_eq!(a.split_once('@').unwrap().0, "efference");
    }

    #[test]
    fn a_name_with_spaces_is_a_single_url_safe_segment() {
        let name = default_room_name(&PathBuf::from("/work/my project"));
        assert!(name.starts_with("my-project@"), "{name}");
        assert!(!name.contains('/'));
        assert!(!name.contains(' '));
    }

    #[test]
    fn a_root_project_still_names_itself() {
        let name = default_room_name(&PathBuf::from("/"));
        assert!(name.starts_with("root@"), "{name}");
    }
}
