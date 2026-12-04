//! Machine and user services that depend on no session: the user state database, the
//! secret store, the shared HTTP client, OAuth and `WWW-Authenticate` parsing, push sending,
//! the update check, the TCP bind's credentials, enrolled devices and sign-ins, the
//! third-party licenses built into the binary, and the helpers for spawning processes,
//! watching files, terminal text, titles and cursor reports, home-relative paths and pretty-printing
//! (docs/README.md, *Dependency direction*).

pub mod auth;
pub mod children;
pub mod cursor_report;
pub mod devices;
pub mod fswatch;
pub mod home;
pub mod http;
pub mod licenses;
pub mod oauth;
pub mod pretty;
pub mod push;
pub mod secrets;
pub mod sign_ins;
pub mod spawn;
pub mod state;
pub mod terminal_text;
pub mod terminal_title;
#[cfg(test)]
pub(crate) mod testing;
pub mod update_check;
pub mod www_authenticate;
