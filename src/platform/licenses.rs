//! The third-party licenses: the licence notices built into the binary, which
//! `efference licenses` prints and a web bind serves at `/licenses`
//! (docs/README.md, "Third-party licenses").

/// The document: the Rust crates the binary is compiled from, the web client's
/// packages, grammars and fonts, and the libraries, themes and data built in, each with
/// its licence text. `scripts/licenses.py` writes it, and `scripts/licenses.py --check`,
/// which CI runs, fails when it no longer matches the dependency graph, the web
/// build, or `assets/licenses/bundled.toml`; the tests beside this module check only
/// that `bundled.toml` covers what the build embeds.
pub const LICENSES: &str = include_str!("../../assets/licenses/THIRD-PARTY-LICENSES.txt");

#[cfg(test)]
mod test;
