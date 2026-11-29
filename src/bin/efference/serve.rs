//! `efference --host` — bind the control socket and host sessions created over it (docs/control-channel.md).

use super::*;

/// The raw `--bind` flag family, laid over the `[host]` table by
/// [`over`](Self::over) and resolved by [`resolve_bind`] into the daemon's
/// [`TcpBind`] — or rejected before anything else boots.
///
/// [`TcpBind`]: efference::listeners::tcp::TcpBind
pub(crate) struct BindFlags {
    pub(crate) bind: Option<String>,
    pub(crate) public_url: Option<String>,
    pub(crate) tls_cert: Option<PathBuf>,
    pub(crate) tls_key: Option<PathBuf>,
    pub(crate) open: bool,
}

impl BindFlags {
    /// Each flag given wins over its `[host]` key, one key at a time
    /// (docs/web-bind.md), so `--bind 127.0.0.1:0` keeps a configured name and
    /// `--bind ""` turns the table's bind off.
    pub(crate) fn over(self, table: efference::config::user_config::HostConfig) -> Self {
        Self {
            bind: self.bind.or(table.bind),
            public_url: self.public_url.or(table.public_url),
            tls_cert: self.tls_cert.or(table.tls_cert),
            tls_key: self.tls_key.or(table.tls_key),
            open: self.open,
        }
    }
}

/// Validate the bind flags into a [`TcpBind`] (docs/web-bind.md), enforcing the
/// operator posture at the flag boundary: plaintext only on loopback, TLS wants an
/// explicit public name, and a bind without the machine root, read from `secrets`,
/// is refused rather than silently unauthenticated.
///
/// [`TcpBind`]: efference::listeners::tcp::TcpBind
pub(crate) fn resolve_bind(
    flags: BindFlags,
    secrets: &efference::platform::secrets::Secrets,
) -> Result<Option<efference::listeners::tcp::TcpBind>, Box<dyn std::error::Error + Send + Sync>> {
    // An empty bind is the explicit "UDS-only" spelling: `--bind ""` overrides a
    // configured `[host] bind` (e.g. for a second concurrent host).
    let Some(addr) = flags.bind.filter(|a| !a.trim().is_empty()) else {
        if flags.open {
            return Err("--open needs a bind: there is no link to open without one".into());
        }
        return Ok(None);
    };
    let addr = loopback_addr(&addr);
    use std::net::ToSocketAddrs;
    let resolved: Vec<_> = addr
        .to_socket_addrs()
        .map_err(|e| format!("--bind {addr:?} did not resolve: {e}"))?
        .collect();
    let loopback = !resolved.is_empty() && resolved.iter().all(|a| a.ip().is_loopback());
    let tls = match (flags.tls_cert, flags.tls_key) {
        (Some(cert), Some(key)) => Some(efference::listeners::tcp::TlsPem {
            cert: std::fs::read(&cert)
                .map_err(|e| format!("could not read tls-cert {}: {e}", cert.display()))?,
            key: std::fs::read(&key)
                .map_err(|e| format!("could not read tls-key {}: {e}", key.display()))?,
        }),
        (None, None) => None,
        // Checked after the merge, not by clap: the pair may come half from a
        // flag and half from the table.
        _ => {
            return Err("tls-cert and tls-key go together: set both, or neither".into());
        }
    };
    if tls.is_none() && !loopback {
        return Err(format!(
            "--bind {addr} is not loopback, and a cleartext bind is only accepted on \
             loopback: anyone who can reach this interface can replay a browser's device \
             token and drive the agent's tools. Serve it with --tls-cert/--tls-key, or \
             bind loopback (a bare port, or 127.0.0.1/::1)"
        )
        .into());
    }
    let public_url = match (flags.public_url, &tls) {
        (Some(url), tls) => checked_public_url(&url, tls.is_some())?,
        (None, None) => format!(
            "http://localhost:{}",
            addr.rsplit(':').next().unwrap_or_default()
        ),
        (None, Some(_)) => {
            return Err(
                "a TLS bind needs a public URL (--public-url, or public-url under [host]) \
                 — https://<the certificate's name>:<port>, the address browsers open"
                    .into(),
            );
        }
    };
    // The bind's credentials all derive from the stored root (docs/web-bind.md):
    // read it, or mint it if this is the first bind on this machine and the store
    // is not the `[secrets]` commands.
    let root = efference::platform::auth::Root::load(secrets)?;
    efference::platform::auth::Root::install(Some(root.clone()));
    Ok(Some(efference::listeners::tcp::TcpBind {
        addr,
        tls,
        public_url,
        root,
        open: flags.open,
    }))
}

/// A bare port is the loopback address with that port: `--bind 8080` and
/// `--bind 127.0.0.1:8080` are the same listener, so the short spelling never
/// widens exposure past the loopback-only rule below. Anything with a colon,
/// or a name, is left for `to_socket_addrs` to resolve as written.
pub(crate) fn loopback_addr(addr: &str) -> String {
    match addr.parse::<u16>() {
        Ok(port) => format!("127.0.0.1:{port}"),
        Err(_) => addr.to_string(),
    }
}

/// A public URL is an origin — `http(s)://name[:port]`, no path — and one the host
/// serves over TLS itself is `https`. A plaintext listener may sit behind an `https`
/// one (a proxy terminating TLS), so the reverse is allowed.
pub(crate) fn checked_public_url(url: &str, terminates_tls: bool) -> Result<String, CliError> {
    let url = url.trim().trim_end_matches('/');
    let Some((scheme, authority)) = url.split_once("://") else {
        return Err(
            format!("public-url {url:?} is not a URL: expected https://name[:port]").into(),
        );
    };
    if scheme != "https" && scheme != "http" {
        return Err(format!("public-url {url:?} must be http or https").into());
    }
    if authority.is_empty() || authority.contains('/') {
        return Err(
            format!("public-url {url:?} is an origin, scheme://name[:port], with no path").into(),
        );
    }
    if terminates_tls && scheme != "https" {
        return Err(format!(
            "public-url {url:?} is http, but this host terminates TLS itself: browsers reach \
             it at https"
        )
        .into());
    }
    Ok(url.to_ascii_lowercase())
}

/// Every mounted tool name, dotted — what the tester prints when `--tool` names
/// something no provider owns.
#[cfg(feature = "dev")]
fn available_tools(toolbox: &Toolbox) -> Vec<String> {
    toolbox
        .definitions()
        .iter()
        .filter_map(|d| d.get("name").and_then(|n| n.as_str()))
        .map(efference::record::names::tools::display_name)
        .collect()
}

/// The role the tester judges against. `--config` supplies the mission and the server
/// declarations; the individual flags override it, so a config can be borrowed for its
/// servers while the perimeter under test is varied from the command line.
#[cfg(feature = "dev")]
fn tester_role(
    config: Option<&Path>,
    scope: Option<String>,
    spotter_notes: Vec<String>,
    paths: &[String],
) -> Result<efference::config::Config, CliError> {
    let base = match config {
        Some(path) => match efference::config::load(Some(path)) {
            Ok(loaded) => loaded.role,
            Err(e) => {
                e.eprint();
                return Err("could not load config".into());
            }
        },
        None => efference::config::Config::default(),
    };
    Ok(efference::config::Config {
        scope: scope.or(base.scope),
        spotter_notes: if spotter_notes.is_empty() {
            base.spotter_notes
        } else {
            spotter_notes
        },
        paths: if paths.is_empty() {
            base.paths
        } else {
            paths.iter().map(|s| dev::parse_path_grant(s)).collect()
        },
        mcp_servers: base.mcp_servers,
        ..Default::default()
    })
}

/// The toolbox with the servers `role` declares mounted. Unlike a session boot, a mount
/// failure is fatal here: the whole point is judging against that server's real
/// definition, and a skipped mount would silently downgrade the check to a name with no
/// brief.
#[cfg(feature = "dev")]
async fn mount_declared_servers(
    role: &efference::config::Config,
    cwd: &Path,
) -> Result<Toolbox, CliError> {
    let mut toolbox = Toolbox::bash_and_mcps(cwd.to_path_buf(), None)?;
    for (name, server) in &role.mcp_servers {
        toolbox
            // No stored credentials and no dance: a spotter check must
            // never open a browser (docs/mcp-auth.md). A server needing
            // authorization fails here, pointing at a hosted session.
            .mount_connected(name, &server.transport, cwd, None)
            .await
            .map_err(|e| format!("could not mount `{name}`: {e}"))?;
    }
    Ok(toolbox)
}

/// Print what the spotter answered: the stance and reason, the per-axis figures, what the
/// promotion probe would have done, and the request's usage.
#[cfg(feature = "dev")]
fn print_verdict(
    spotting: &efference::curation::spotter::Spotting,
    probe: Option<&str>,
    role: &efference::config::Config,
) {
    println!("stance: {:?}", spotting.read.stance);
    println!("reason: {}", spotting.read.reason);
    // The decision rung's stance is a fold over per-axis probabilities
    // (docs/permissions.md), and the synthesized reason names only the deciding
    // one. Iterating on a question's wording means reading all of them, so the
    // tester prints the whole vector.
    if let Some(axes) = &spotting.axes {
        let line = axes.summary();
        println!("axes:   {}", line.join(" · "));
    }
    if let Some(prefix) = probe {
        // The probe's answer is the stance: `clear_always` (from a real model verdict) is the safe-vote.
        let safe = spotting.origin == efference::record::log::Origin::Model
            && spotting.read.stance == efference::record::log::Stance::ClearAlways;
        let verdict = if !safe {
            "not a safe-vote (stance wasn't clear_always) — no promotion".to_string()
        } else if let Some(key) = efference::config::policy::promotable_command(role, prefix) {
            format!("safe-vote → would queue `{key}` as a Proposed(Command) at K=1")
        } else {
            "safe-vote, but already covered by the allowlist — nothing to queue".to_string()
        };
        println!("probe `{prefix}`: {verdict}");
    }
    println!("origin: {:?}", spotting.origin);
    if let Some(u) = &spotting.usage {
        println!(
            "usage:  in {} · out {} · cache read {} · cache write {}",
            u.usage.input_tokens,
            u.usage.output_tokens,
            u.usage.cache_read_input_tokens,
            u.usage.cache_creation_input_tokens
        );
    }
}

/// Dev tool: run the spotter on one move and print the verdict
/// (docs/permissions.md). No daemon — it builds a config and a [`ToolCall`] and calls
/// the exact `assess` path a real gate would, so what it prints is what the loop would
/// see. For iterating on the persona and config.
///
/// Two modes. A **bash** move needs nothing but the flags. A **`--tool`** move is
/// judged against a real tool definition, so it first builds the toolbox and mounts the
/// servers `--config` declares — the brief the spotter reads is then the same one a
/// session's gate would render, annotations and all, rather than a hand-written stand-in
/// that could drift from what the server actually advertises.
///
/// [`ToolCall`]: efference::record::log::ToolCall
#[cfg(feature = "dev")]
pub(crate) async fn spotter_check(args: dev::SpotterArgs) -> CliResult {
    let dev::SpotterArgs {
        scope,
        spotter_notes,
        paths,
        model,
        probe,
        tool,
        input,
        config,
        show_move,
        no_brief,
        command,
    } = args;
    let command = command.join(" ");
    let role = tester_role(config.as_deref(), scope, spotter_notes, &paths)?;

    // The tester judges a move as if made from here, so this is the cwd the scope
    // block renders and resolves grants against.
    let cwd = std::env::current_dir()?;

    // A structured move needs the mounted table to have a brief at all, so the toolbox is
    // built only in that mode — a bash check keeps costing nothing and spawning nothing.
    let toolbox = match &tool {
        Some(_) => Some(mount_declared_servers(&role, &cwd).await?),
        None => None,
    };

    let call = match &tool {
        // Either spelling is accepted, resolved by the same rule the config uses, so the
        // tester and a `[tools]` key agree on what a dotted name means.
        Some(name) => efference::record::log::ToolCall::new(
            efference::config::wire_tool_name(name.clone()),
            "toolu_spotter_check",
            serde_json::from_str(&input).map_err(|e| format!("--input is not valid JSON: {e}"))?,
        ),
        None => efference::record::log::ToolCall::new(
            efference::record::names::tools::BASH,
            "toolu_spotter_check",
            serde_json::json!({ "command": command }),
        ),
    };

    let brief = toolbox
        .as_ref()
        .and_then(|t| efference::agent::brief(t, &call.name));
    // The lookup runs either way, so `--no-brief` still catches a name nothing mounts —
    // the A/B compares two verdicts on the same real tool, not one on a fictional one.
    let sent = if no_brief { None } else { brief.as_ref() };
    if tool.is_some() && brief.is_none() {
        // Naming a tool nothing mounts is the likely mistake (a typo, or a server the
        // config doesn't declare), and it would otherwise pass silently as a briefless
        // call — the exact thing this mode exists to avoid.
        return Err(format!(
            "no mounted tool named `{}`. Mounted: {}",
            efference::record::names::tools::display_name(&call.name),
            match toolbox.as_ref().map(available_tools) {
                Some(names) if !names.is_empty() => names.join(", "),
                _ => "(none)".into(),
            }
        )
        .into());
    }
    // Credentials are resolved after the config, the mount, and the brief, so a typo'd
    // tool name or an unreachable server fails on its own terms rather than behind a
    // missing key. They come before the preview because what gets previewed depends on
    // which rung the model is: the prose spotter reads a rendered move block, the
    // decision model reads a JSON state (docs/permissions.md).
    let (model, endpoint) = inference::spotter_endpoint(model.as_deref())?;
    let kind = endpoint.spotter_kind(&model).await?;
    let capabilities = endpoint.spotter_capabilities(&model, kind).await?;
    // The tester has one directory, so it stands as both.
    let dirs = efference::config::policy::Directories::at(&cwd);
    let spotter = MountedSpotter::mount(endpoint, &model, kind, None, dirs.clone())
        .with_capabilities(capabilities.as_ref());
    let circumstances = efference::curation::spotter::Circumstances::default()
        .with_brief(sent.copied())
        .with_probe(probe.as_deref());
    if show_move || tool.is_some() {
        let preview = match &spotter {
            MountedSpotter::Jev(_) => efference::curation::spotter::jev::preview_state(
                &role,
                &call,
                &circumstances,
                Some(&dirs),
                None,
            ),
            MountedSpotter::Fork(_) => efference::curation::spotter::preview_move(
                &role,
                &call,
                sent,
                probe.as_deref(),
                &dirs,
            ),
        };
        println!("{preview}\n");
    }
    let spotting = spotter.assess(&role, &call, &circumstances).await;
    print_verdict(&spotting, probe.as_deref(), &role);
    Ok(())
}

/// The host this process serves: built over the launch's inference registry and
/// environment, with the in-session control mounts installed before anything can
/// boot a session (docs/tools.md, docs/rooms.md). Both `serve` and the startup test
/// build the host through this function, so the test asserts what startup installs
/// rather than a mount of its own.
fn constructed_host(
    inference: efference::inference::InferenceRegistry,
    host_env: efference::config::env_table::EnvSnapshot,
) -> std::sync::Arc<efference::host::Host> {
    let host = efference::host::Host::new(inference, host_env);
    // The `agents__*` verbs a hosted session's toolbox mounts, which the host does not name
    // (docs/tools.md): installed before anything below can boot a session.
    host.set_session_control(efference::clients::control_tools::in_session_server);
    // The `rooms__*` verbs, always present, built the same way (docs/rooms.md).
    host.set_room_control(efference::clients::control_tools::in_session_rooms_server);
    host
}

/// `efference --host`: a hosting process with no sessions until `POST /sessions`.
/// Binds the user's host socket, `~/.efference/host.sock`, which every client
/// addresses; `socket` (`--socket`) binds elsewhere, and clients reach that host
/// with `--host-socket` (docs/control-channel.md).
///
/// `flags.island` binds the host's life to the process that launched it: stdin is the
/// ownership connection, watched from before anything else initializes
/// ([`efference::host::island`]). When it closes, the island archives its
/// sessions and exits. `bind` is the global `--bind`, which the bind flags lay over the
/// `[host]` table.
pub(crate) async fn host(flags: HostFlags, bind: Option<String>) -> CliResult {
    let bind_flags = flags.bind_flags(bind);
    let HostFlags { socket, island, .. } = flags;
    let socket = match socket {
        Some(socket) => socket,
        None => user_host_socket()?,
    };
    // One host per socket (docs/control-channel.md). Replacing a live host's socket file
    // below would strand that host where no socket client reaches it, and this one would
    // share its state database and reopen the sessions it is running.
    if local_daemon_is_listening(&socket) {
        return Err(format!(
            "a host is already listening on {}; stop it first, or give this one its own \
             --socket",
            socket.display()
        )
        .into());
    }
    let home = std::env::var_os("HOME").ok_or("no HOME to read ~/.efference/config.toml under")?;
    // An island takes no bind from the table (docs/operating.md): the machine's
    // bind belongs to the machine's host, and two islands would contend for
    // it. `--bind` still reaches one, since the operator named that address for
    // this launch alone.
    let bind_flags = if island {
        bind_flags
    } else {
        bind_flags.over(efference::config::user_config::HostConfig::load(
            Path::new(&home),
        )?)
    };
    let owner = island.then(|| {
        let socket = socket.clone();
        efference::host::island::OwnerWatch::spawn(std::io::stdin(), move || {
            // No sessions exist yet, so there is nothing to wind down.
            efference::host::island::remove_island_files(&socket);
            std::process::exit(0);
        })
    });
    // Shared rather than borrowed: a keychain-backed connection keeps the store
    // to re-read its credential from when one expires (docs/transport.md). Every
    // host reads `[secrets]`, an island included: it names where this user's
    // secrets are, not the machine's bind.
    let secrets = std::sync::Arc::new(efference::platform::secrets::Secrets::configured(
        efference::config::user_config::InferenceConfig::secret_commands(Path::new(&home))?,
    ));
    let bind = resolve_bind(bind_flags, &secrets)?;
    if let Some(dir) = socket.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)?;
    }
    let _ = std::fs::remove_file(&socket);
    // Output discipline: with RUST_LOG unset the host announces session
    // lifecycle (created, resumed, archived, ended — `info`) and transport and
    // operational failures (`warn`, `error`), and nothing else. Per-session
    // detail — the boot report, turn-loop chatter, keepalive, model prose —
    // logs at `debug`; `RUST_LOG=efference=debug` brings it back. No direct
    // prints outside the interactive MCP authorization prompt.
    let _ = env_logger::Builder::from_env(
        env_logger::Env::default().default_filter_or("warn,efference=info"),
    )
    .try_init();
    let host_cwd = std::env::current_dir()?;
    let host_env = efference::config::env_table::EnvSnapshot::capture()?;
    let inference = efference::inference::InferenceRegistry::load(&host_cwd, &host_env, &secrets)?;
    refuse_broken_connections(&inference)?;
    for (name, auth) in inference.renewing() {
        log::info!("{name}: renewing its credential ahead of expiry while the host runs");
        tokio::spawn(auth.keep_renewed());
    }
    // The snapshot the registry read is also the baseline a session created without an
    // environment of its own inherits (docs/env.md).
    let host = constructed_host(inference, host_env);
    // Only with the user's answer: a configuration without one never checks
    // (docs/update-check.md). An island is a host like any other here.
    if efference::config::user_config::UpdatesConfig::load(Path::new(&home))?.check {
        host.check_for_updates(efference::platform::update_check::UpdateCheck::published());
    }
    // Adopted first: an island archives its sessions when its owner goes, and so
    // reopens none at start (docs/resumption.md).
    if let Some(owner) = &owner {
        owner.adopt(&host);
    }
    // The sessions the last host left open, reopened in the background while this one
    // serves; on an island, nothing (docs/resumption.md).
    tokio::spawn({
        let host = std::sync::Arc::clone(&host);
        async move {
            host.resume_open_sessions().await;
        }
    });
    // A host in the foreground titles its terminal; an island's stdout is its log
    // file, so it never does.
    let titling = std::io::IsTerminal::is_terminal(&std::io::stdout())
        .then(|| tokio::spawn(std::sync::Arc::clone(&host).title_terminal(std::io::stdout())));
    // The process's signals stop this host, its sessions and its language servers
    // (docs/control-channel.md).
    efference::listeners::signals::handle(&host)?;
    let served = efference::listeners::serve::serve_host(host, socket.clone(), bind).await;
    // The shutdown that ended the serve ends the titling, which puts back the
    // terminal title it found.
    if let Some(titling) = titling {
        let _ = titling.await;
    }
    served?;
    if island {
        efference::host::island::remove_island_files(&socket);
    }
    Ok(())
}

/// A host does not start half-working (docs/operating.md). A connection whose
/// credential will not load is reported here, at launch, rather than as a
/// failure on every session that happens to touch that provider — which hides
/// the problem at exactly the moment someone could fix it.
///
/// The remedy is named, not performed: this host has nobody to ask. A host
/// launched by a TUI for one session can offer the repair inline.
fn refuse_broken_connections(
    inference: &efference::inference::InferenceRegistry,
) -> Result<(), efference::inference::api::Error> {
    let broken = inference.unavailable();
    if broken.is_empty() {
        return Ok(());
    }
    let mut message = String::from("these configured connections cannot authenticate:\n");
    for (name, why) in &broken {
        message.push_str(&format!("  {name}: {why}\n"));
    }
    message.push_str("run `efference setup` to repair one, or to disable it and start without it");
    Err(message.into())
}

#[cfg(test)]
mod test;
