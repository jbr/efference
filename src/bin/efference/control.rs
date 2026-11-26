//! CLI and stdio-MCP mounts for the library control tools (docs/operating.md).

use std::path::PathBuf;

use efference::clients::control_tools::{Control, Executor, Fallback, MountState, cli};

use super::CliResult;

/// Run `efference control <tool>` and print what it returned. A verb that takes an
/// optional `--agent` and gets none drives the one session the host lists here.
pub(crate) async fn run_cli(tools: cli::Tools, host: PathBuf) -> CliResult {
    let executor = Executor::client(host, Fallback::Discover);
    let state = Control::new(executor, true);
    let text = mcplease::traits::Dispatch::call_to_text(
        tools,
        state,
        mcplease::types::RequestContext::default(),
    )
    .await?;
    // `status --follow` has printed as it went.
    if !text.is_empty() {
        println!("{text}");
    }
    Ok(())
}

/// Run `efference mcp`: the agent verbs over newline-delimited JSON-RPC on
/// stdin/stdout, the transport a harness mounting this server speaks
/// (docs/operating.md). Each call names its agent. The room participant is registered
/// when the handshake reports the client; a host that is not running then leaves the
/// handshake and the agent verbs unaffected, and the first room call registers instead.
/// Every call is spawned, so a `wait` leaves the others free; the agents the mount
/// watches for `wait` are this process's, kept until it exits. Returns once stdin closes
/// and every call has been answered, then disconnects the participant.
pub(crate) async fn run_stdio(host: PathBuf) -> CliResult {
    let state = MountState::stdio(host);
    let stdin = async_compat::Compat::new(tokio::io::stdin());
    let stdout = async_compat::Compat::new(tokio::io::stdout());
    state.serve(stdin, stdout).await?;
    Ok(())
}

#[cfg(test)]
mod test;
