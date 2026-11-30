//! The `[tui]` table of the user configuration: how a terminal client draws
//! (docs/tui.md).
//!
//! It lives in the user configuration rather than on a command line because
//! the TUI is drawn by more than one surface — bare `efference`, the island it
//! starts, the session a hand-off moves it to — and each reads the same table.
//! The host never reads it.

use std::path::Path;

use serde::Deserialize;

/// `[tui]`: how the terminal UI draws. Read by each terminal client, not by the host.
// `[tui]` as written. Every key is optional. The `///` docs are the published user schema's
// hover text (docs/config-schemas.md).
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
#[schemars(rename = "Tui")]
pub struct TuiConfig {
    /// The color theme: a built-in name such as `"Catppuccin Frappe"`, `"Nord"`, or
    /// `"gruvbox-dark"`, or the path to a `.tmTheme` file. An unknown name lists the
    /// built-in ones at launch, and a leading `~/` in a path is your home directory.
    /// Default `"Catppuccin Frappe"`.
    pub theme: Option<String>,
    // Its hover text is `ImageMode`'s: Taplo ignores a description beside a `$ref`.
    #[serde(default)]
    pub images: ImageMode,
    /// Time each paint and print the distribution on exit. Development instrumentation
    /// for the streaming render.
    #[serde(default)]
    pub frame_cost: bool,
}

/// How the terminal UI draws images in tool results. Default `"auto"`.
// How the TUI picks its graphics protocol for result images (docs/tui.md). Detection is a
// startup act — `Picker::from_query_stdio` runs once in `ui_loop`, before the crossterm reader
// thread takes stdin — and tmux makes detection lie in both directions (its DA1 masks a
// kitty-capable outer terminal; passthrough can make OSC 1337 work with nothing detectable
// saying so), so the override ships in the same change as detection. Set by `images` under
// `[tui]` in the user configuration, spelled in lowercase; the `///` docs are its published
// hover text (docs/config-schemas.md).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ImageMode {
    /// Ask the terminal which graphics protocol it supports, and fall back to half-block
    /// characters when nothing answers.
    #[default]
    Auto,
    /// Use the kitty graphics protocol, for a kitty terminal that tmux hides from
    /// detection.
    Kitty,
    /// Use iTerm2's inline image protocol, for a terminal detection missed.
    // Env identification is weaker than kitty's query fence, so forcing it is sometimes the
    // truth detection missed.
    Iterm2,
    /// Show each image as a one-line reference.
    Off,
}

impl TuiConfig {
    /// The table from the user configuration under `home`. A missing file is an
    /// empty table, and a theme path written `~/…` is expanded against `home`.
    pub fn load(home: &Path) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        let config = super::InferenceConfig::read_user(home)?.unwrap_or_default();
        Ok(config.tui.expand_home(home))
    }

    /// Set `[tui] theme` in the user configuration under `home` and leave the rest of the file
    /// as it was: comments, key order, the `#:schema` line and every other setting. A missing
    /// file is created holding only the schema line and the `[tui]` table.
    ///
    /// Nothing is written unless the file parses as a user configuration both before and after
    /// the edit, so a file that is already invalid is never replaced and the edit cannot produce
    /// one. The write goes through a temp file and a rename, so a failure leaves the file with
    /// the bytes it had. The error names the file.
    pub fn save_theme(
        home: &Path,
        theme: &str,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        use crate::config::config_schemas;
        use toml_edit::{DocumentMut, Item, Table, Value};

        let path = home.join(super::CONFIG_RELATIVE_PATH);
        let existing = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(error) => return Err(format!("could not read {}: {error}", path.display()).into()),
        };
        let fresh = existing.trim().is_empty();
        let failed = |error: &dyn std::fmt::Display| format!("{}: {error}", path.display());
        if !fresh {
            super::InferenceConfig::from_toml(&existing).map_err(|e| failed(&e))?;
        }
        let mut doc: DocumentMut = existing.parse().map_err(|e| failed(&e))?;
        if doc.get("tui").is_none() {
            let mut table = Table::new();
            if doc.is_empty() {
                // A file of only comments keeps them as the document's trailing text, which
                // renders after every table; moving it onto the table keeps it first.
                table.decor_mut().set_prefix(doc.trailing().clone());
                doc.set_trailing("");
            }
            doc.insert("tui", Item::Table(table));
        }
        let tui = doc["tui"]
            .as_table_like_mut()
            .ok_or_else(|| failed(&"[tui] is not a table"))?;
        match tui.get_mut("theme") {
            // Replacing the value in place keeps the comment written after it.
            Some(Item::Value(old)) => {
                let mut new = Value::from(theme);
                *new.decor_mut() = old.decor().clone();
                *old = new;
            }
            _ => {
                tui.insert("theme", toml_edit::value(theme));
            }
        }
        let body = config_schemas::keep_directives_first(&existing, doc.to_string());
        let text = if fresh {
            let directive = config_schemas::directive(config_schemas::USER);
            format!("{directive}\n{body}")
        } else {
            body
        };
        super::InferenceConfig::from_toml(&text).map_err(|e| failed(&e))?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)
                .map_err(|e| format!("could not create {}: {e}", dir.display()))?;
        }
        crate::config::write_atomically(&path, &text)
            .map_err(|e| format!("could not write {}: {e}", path.display()))?;
        Ok(())
    }

    fn expand_home(mut self, home: &Path) -> Self {
        self.theme = self.theme.map(|theme| match theme.strip_prefix("~/") {
            Some(rest) => home.join(rest).display().to_string(),
            None => theme,
        });
        self
    }
}

#[cfg(test)]
mod test;
