//! The user configuration's `[secrets]` table (docs/secrets.md): the local file store, or
//! the commands of the command backend. Either one replaces the platform's store.

use std::num::NonZeroU8;

use serde::Deserialize;

use super::SecretCommands;

#[cfg(test)]
mod test;

// The table as written, checked into a [`SecretsTable`] by `TryFrom`; its schema is the
// table's (`schemars(with)`), whose `///` doc is the hover text for the whole table. The
// `///` docs on the fields are the published user schema's hover text for each key
// (docs/config-schemas.md). Which keys go together is the parser's to check, as with a
// connection's `provider` and `dialect`.
#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Spelling {
    // Its hover text is `StoreName`'s: Taplo ignores a description beside a `$ref`.
    #[serde(default)]
    store: Option<StoreName>,
    /// The program and arguments that print an item's value on stdout, as in
    /// `["pass", "show", "efference/{name}"]`. One trailing newline is trimmed. It runs
    /// directly, without a shell.
    #[serde(default)]
    get: Option<Vec<String>>,
    /// The program and arguments that store an item, replacing any previous value. The
    /// value arrives on stdin, with no newline added, as in
    /// `["pass", "insert", "--multiline", "--force", "efference/{name}"]`.
    #[serde(default)]
    set: Option<Vec<String>>,
    /// The program and arguments that remove an item. Optional: without it, an
    /// operation that removes one (an MCP server's `--reauth`, a connection renamed in
    /// `efference setup`) fails, naming the item to remove by hand.
    #[serde(default)]
    delete: Option<Vec<String>>,
    /// The exit status `get` gives for an item that does not exist, such as `254` for
    /// `aws ssm` or `1` for `secret-tool`; `delete` exiting with it is a success too.
    /// Unset, every failure of `get` is an error, including the first read of an item
    /// efference has not stored yet.
    #[serde(default)]
    absent_status: Option<NonZeroU8>,
}

/// Keep the secrets in a store efference manages, instead of running commands. Takes no
/// other key.
// The vocabulary of `store`; the `///` docs are its published hover text.
#[derive(Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "kebab-case")]
enum StoreName {
    /// One file in `~/.efference/secrets`, a directory only you can read. Its contents
    /// are obfuscated, not encrypted: treat the file as if it contained your credentials
    /// in plaintext. `efference setup` offers it on a machine with no Secret Service.
    File,
}

/// `[secrets]`: keep the secrets efference writes (sign-ins, the web interface's root
/// secret, keys pasted into setup) somewhere other than the OS keychain, as on a server
/// with no Secret Service: in a local file (`store = "file"`), or with commands you name
/// (`get`, `set` and optionally `delete`). With the table present the keychain is never
/// opened. In a command, `{name}` in an argument is replaced by the item's name, such as
/// `oauth:codex` or `root`; a value is passed on stdin and stdout, never in an argument.
/// Any program running as you can run the same `get`, and read the same file.
// The table once checked: the store it names. The `///` doc is the published hover text for
// the table (docs/config-schemas.md); the keys' are `Spelling`'s.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, schemars::JsonSchema)]
#[serde(try_from = "Spelling")]
#[schemars(with = "Spelling", rename = "Secrets")]
pub enum SecretsTable {
    /// `store = "file"`: the local file store (`file.rs`).
    File,
    /// `get`, `set`, and optionally `delete` and `absent_status` (`commands.rs`).
    Commands(SecretCommands),
}

impl TryFrom<Spelling> for SecretsTable {
    type Error = String;

    /// Refuse a table that names no store or two: `store` beside a command, or commands
    /// without both `get` and `set`. The commands are checked as [`SecretCommands::validate`]
    /// checks them.
    fn try_from(table: Spelling) -> Result<Self, String> {
        let Spelling {
            store,
            get,
            set,
            delete,
            absent_status,
        } = table;
        if let Some(StoreName::File) = store {
            let others = [
                ("get", get.is_some()),
                ("set", set.is_some()),
                ("delete", delete.is_some()),
                ("absent_status", absent_status.is_some()),
            ];
            if let Some((key, _)) = others.iter().find(|(_, present)| *present) {
                return Err(format!(
                    "[secrets] has both `store` and `{key}`; `store = \"file\"` takes no \
                     other key"
                ));
            }
            return Ok(Self::File);
        }
        let (Some(get), Some(set)) = (get, set) else {
            return Err(
                "[secrets] needs `get` and `set` commands, or `store = \"file\"`".to_string(),
            );
        };
        let commands = SecretCommands {
            get,
            set,
            delete,
            absent_status,
        };
        commands.validate()?;
        Ok(Self::Commands(commands))
    }
}
