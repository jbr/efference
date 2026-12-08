//! `efference connection <name> <verb>` (docs/transport.md): what a person does to one of
//! the host's configured connections. Over the host's socket.

use super::*;
use efference::inference::{ConnectionInventory, PendingLogin};
use std::time::Duration;

#[cfg(test)]
mod test;

/// How often `login` reads the host's inventory while it waits for the code to be entered.
const LOGIN_POLL: Duration = Duration::from_secs(2);

/// `efference connection <name> <verb>`.
#[derive(Subcommand)]
pub(crate) enum ConnectionCommand {
    /// Log the connection in through the running host.
    ///
    /// Prints a page and a short code, tries to open the page in a browser, and waits
    /// while the code is entered there, on this machine or any other. The host stores the
    /// login and its sessions waiting on the connection go on at once. Allowed whether or
    /// not the connection needs login, which is how to change account. Exits 0 once logged
    /// in, and non-zero with the reason when the code expires or the login fails; Ctrl-C
    /// cancels it. Only a connection with `auth = { kind = "oauth" }` logs in this way. With
    /// no host running, `efference setup` logs in without one.
    // docs/transport.md
    Login,
}

pub(crate) async fn run(name: String, command: ConnectionCommand) -> CliResult {
    match command {
        ConnectionCommand::Login => login(&name).await,
    }
}

async fn login(name: &str) -> CliResult {
    let host = live_host().ok_or(
        "no host is running; start one with `efference --host`, or run `efference setup` to \
         log in without one",
    )?;
    let client = ControlClient::new(host);
    let pending = client.start_login(name).await?;
    // Attempted whether or not anything displays it: a failed attempt costs a line of
    // output, and the URL is printed either way.
    let opened = webbrowser::open(&pending.verification_url).is_ok();
    eprint!("{}", prompt(name, &pending, now_millis(), opened));

    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {
                client.cancel_login(name).await?;
                return Err("cancelled".into());
            }
            () = tokio::time::sleep(LOGIN_POLL) => {}
        }
        let rows = client.inference_inventory().await?;
        match progress(&rows, name)? {
            Progress::Waiting => {}
            Progress::LoggedIn => {
                eprintln!("Logged in to {name}.");
                return Ok(());
            }
            Progress::Failed(why) => return Err(format!("the login did not finish: {why}").into()),
        }
    }
}

/// Where a login the command started stands, from the host's inventory.
#[derive(Debug, PartialEq, Eq)]
enum Progress {
    /// A code is waiting to be entered.
    Waiting,
    LoggedIn,
    /// It ended without a login, with the host's reason.
    Failed(String),
}

fn progress(rows: &[ConnectionInventory], name: &str) -> Result<Progress, CliError> {
    let row = rows
        .iter()
        .find(|row| row.name == name)
        .ok_or_else(|| format!("the host no longer lists a connection named {name:?}"))?;
    Ok(if row.pending_login.is_some() {
        Progress::Waiting
    } else if let Some(why) = &row.login_failure {
        Progress::Failed(why.clone())
    } else {
        Progress::LoggedIn
    })
}

/// What `login` prints once the host has a code: the page, the code, and how long it lasts.
fn prompt(name: &str, pending: &PendingLogin, now: u64, opened: bool) -> String {
    let minutes = pending.expires_at.0.saturating_sub(now).div_ceil(60_000);
    let opening = if opened {
        "(opened in your browser)"
    } else {
        "(could not open a browser here; open it on any device)"
    };
    format!(
        "\nTo log in to {name}, open this page and sign in:\n\n  {}   {opening}\n\n\
         Then enter this code:\n\n  {}\n\n\
         The code lasts {minutes} minute{}. Enter it only if you started this login. \
         Waiting; Ctrl-C cancels.\n\n",
        pending.verification_url,
        pending.user_code,
        if minutes == 1 { "" } else { "s" },
    )
}

fn now_millis() -> u64 {
    efference::record::log::Timestamp::now().0
}
