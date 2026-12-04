//! The control tools, exercised over the real control router (docs/operating.md).

use super::*;
use crate::clients::client::Client;
use crate::record::persist::Log;
use mcplease::traits::Tool as _;
use mcplease::types::{JsonRpcRequest, JsonRpcResponse, RequestContext};
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;

/// A live [`router`](crate::listeners::handler::handler) for one session on `trillium_testing`'s
/// in-memory transport — the whole request/response cycle, with no socket bound
/// (`host/test.rs` explains why the tests never bind one). The session is named
/// `child` and served at `/sessions/child`, as a host serves it; the client is at the
/// root.
async fn session_over(log: Log) -> (Arc<crate::session::Session>, Client) {
    let (shared, _turns) = crate::session::Session::from_log(log);
    shared.set_identity(crate::protocol::state::SessionIdentity {
        id: "child".into(),
        title: None,
        model: "m".into(),
        cwd: std::env::current_dir().unwrap().display().to_string(),
        inference: None,
        successor: None,
    });
    let mut handler = (
        trillium::Init::new({
            let shared = Arc::clone(&shared);
            move |info: trillium::Info| {
                let shared = Arc::clone(&shared);
                async move { info.with_shared_state(shared) }
            }
        }),
        // Under the path a host serves the session at, so a client re-based on
        // `/sessions/child` reaches it.
        trillium_router::Router::new().all(
            "/sessions/child/*",
            crate::listeners::handler::handler(
                crate::listeners::handler::Transport::Socket { auth: None },
                crate::listeners::handler::App::session(std::env::current_dir().unwrap()),
            ),
        ),
    );
    let context = trillium_testing::init(&mut handler).await;
    let client = Client::with_connector(
        trillium_testing::ServerConnector::new(handler).with_context(context),
    );
    (shared, client)
}

/// Tools over `host` — [`session_over`]'s client, standing in for a host — with
/// `child` as their default session: `cli` determines the command line's presentation.
fn mounted(host: Client, cli: bool) -> Control {
    Control::new(
        Executor::Client(ClientExecutor::defaulting_to(host, "child")),
        cli,
    )
}

/// The context a call over MCP carries from a client named `name`.
fn from_client(name: &'static str) -> RequestContext {
    RequestContext::from_params(Some(&serde_json::json!({
        "_meta": {
            mcplease::types::meta_keys::CLIENT_INFO:
                mcplease::types::Implementation::new(name, "1.0"),
        }
    })))
}

/// One `tools/call` end to end: the JSON-RPC a mounted harness sends, through
/// mcplease's dispatch, through `execute`, through a real `GET /state`, and back
/// out as plain text with no structured half.
#[tokio::test]
async fn tools_call_status_reaches_the_daemon() {
    let (_shared, client) = session_over(Log::in_memory()).await;
    let request: JsonRpcRequest = serde_json::from_value(serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": { "name": "status", "arguments": {} }
    }))
    .unwrap();
    let config = mcplease::ServerConfig::new(mcplease::server_info!());
    let context = RequestContext::from_request(&request);
    let response = mcplease::handle_request::<mcp::Tools, Control>(
        request,
        mounted(client, false),
        context,
        &config,
    )
    .await
    .expect("nothing here cancels");

    let JsonRpcResponse { result, error, .. } = response;
    assert!(error.is_none(), "{error:?}");
    let result = result.expect("a result");
    assert_ne!(
        result.get("isError"),
        Some(&Value::Bool(true)),
        "the tool call failed: {result}"
    );
    assert!(result.get("structuredContent").is_none(), "{result}");
    let text = result["content"][0]["text"].as_str().expect("a text block");
    assert_eq!(
        text,
        "child: idle, its turn is done\nnext: message(agent: \"child\", text: \"<message>\") \
         sends its next message; if no further work is needed, archive with \
         archive(agent: \"child\")\nm"
    );
}

/// One JSON-RPC request through mcplease's dispatch against the MCP tool set, mounted
/// against a host with no session: the schema and the argument parse are what answer.
async fn mcp_call(method: &str, params: Value) -> JsonRpcResponse {
    mcp_call_over(
        Control::new(
            Executor::client(
                PathBuf::from("/nonexistent/efference/host.sock"),
                Fallback::None,
            ),
            false,
        ),
        method,
        params,
    )
    .await
}

/// [`mcp_call`] with the executor the test supplies: the same JSON-RPC dispatch, for
/// a call that must reach a host rather than a missing socket.
async fn mcp_call_over(state: Control, method: &str, params: Value) -> JsonRpcResponse {
    let request: JsonRpcRequest = serde_json::from_value(serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": method,
        "params": params,
    }))
    .unwrap();
    let config = mcplease::ServerConfig::new(mcplease::server_info!());
    let context = RequestContext::from_request(&request);
    mcplease::handle_request::<mcp::Tools, Control>(request, state, context, &config)
        .await
        .expect("nothing here cancels")
}

/// A host client that records the `POST /sessions` body and answers with the
/// daemon's refusal shape: the create verb's legacy path, without a bound socket.
fn refusing_host(message: &'static str) -> (Client, Arc<std::sync::Mutex<Option<String>>>) {
    let seen = Arc::new(std::sync::Mutex::new(None));
    let handler = {
        let seen = Arc::clone(&seen);
        move |mut conn: trillium::Conn| {
            let seen = Arc::clone(&seen);
            async move {
                let body = conn.request_body_string().await.unwrap_or_default();
                *seen.lock().unwrap() = Some(body);
                conn.with_status(400)
                    .with_body(format!(r#"{{"error":{message:?}}}"#))
                    .halt()
            }
        }
    };
    (
        Client::with_connector(trillium_testing::ServerConnector::new(handler)),
        seen,
    )
}

/// An MCP `create` call with a non-numeric temperature is passed to the host,
/// which refuses it: the argument decode accepts any non-null value, and the
/// handler sends it on (docs/control-api.md).
#[tokio::test]
async fn an_mcp_create_with_a_non_numeric_temperature_is_refused_by_the_host() {
    let (client, seen) = refusing_host("no longer a session option");
    let response = mcp_call_over(
        mounted(client, false),
        "tools/call",
        serde_json::json!({
            "name": "create",
            "arguments": {"temperature": "hot"},
        }),
    )
    .await;
    let body = seen
        .lock()
        .unwrap()
        .clone()
        .expect("the host saw POST /sessions");
    let body: Value = serde_json::from_str(&body).expect("a JSON body");
    assert!(
        body.get("temperature")
            .is_some_and(|value| !value.is_null()),
        "the legacy value reached the host: {body}"
    );
    let text = format!("{response:?}");
    assert!(text.contains("no longer a session option"), "{text}");
}

/// The command line's create handler passes a non-numeric `--temperature` to the
/// host too. The binary's parser test covers the flag; this is the handler it feeds.
#[tokio::test]
async fn a_cli_create_with_a_non_numeric_temperature_is_refused_by_the_host() {
    let (client, seen) = refusing_host("no longer a session option");
    let create: Create = serde_json::from_value(serde_json::json!({"temperature": "hot"})).unwrap();
    let err = create
        .execute(
            Control::new(
                Executor::Client(ClientExecutor::defaulting_to(client, "child")),
                true,
            ),
            RequestContext::default(),
        )
        .await
        .unwrap_err()
        .to_string();
    let body = seen
        .lock()
        .unwrap()
        .clone()
        .expect("the host saw POST /sessions");
    let body: Value = serde_json::from_str(&body).expect("a JSON body");
    assert!(
        body.get("temperature")
            .is_some_and(|value| !value.is_null()),
        "the legacy value reached the host: {body}"
    );
    assert!(err.contains("no longer a session option"), "{err}");
}

/// The MCP mount includes its agent on every call but `create`, `status` and `wait`: a
/// call without it is refused before any tool runs (docs/operating.md). The schema
/// with that requirement is pinned in `surfaces`.
#[tokio::test]
async fn an_mcp_call_without_agent_is_refused() {
    for (name, arguments) in [
        ("message", serde_json::json!({ "text": "hi" })),
        (
            "decide",
            serde_json::json!({ "seq": "1", "decision": "allow" }),
        ),
        ("interrupt", serde_json::json!({})),
        ("archive", serde_json::json!({})),
        ("transcript", serde_json::json!({})),
    ] {
        let response = mcp_call(
            "tools/call",
            serde_json::json!({ "name": name, "arguments": arguments }),
        )
        .await;
        let refused = response.error.is_some()
            || response
                .result
                .as_ref()
                .is_some_and(|result| result["isError"] == true);
        assert!(refused, "{name} ran without an agent: {response:?}");
        let text = format!("{response:?}");
        assert!(text.contains("agent"), "{name}: {text}");
        assert!(
            !text.contains("no host at"),
            "{name} reached the host: {text}"
        );
    }
}

/// The MCP mount holds its own cursor per agent: a first read is the tail and says so,
/// a second has nothing new, a zoom leaves the cursor where it was, and a later read is
/// what landed since. Another mount reads from its own first read.
#[tokio::test]
async fn the_mcp_mount_reads_what_is_new_with_its_own_cursor() {
    let mut log = Log::in_memory();
    log.append_submission(
        1,
        crate::record::log::Payload::user("hello transcript"),
        Some("sub-1".into()),
        Some("mcp[claude-code]".into()),
    )
    .unwrap();
    let (shared, client) = session_over(log).await;
    let control = mounted(client.clone(), false);
    let read = |seq: Option<&str>| Transcript {
        agent: "child".into(),
        seq: seq.map(str::to_string),
        since: None,
        tail: None,
        audit: false,
    };
    let me = || from_client("claude-code");

    let first = read(None).execute(control.clone(), me()).await.unwrap();
    assert_eq!(
        first,
        "transcript of child, seq 0 (your first read)\n0  you: hello transcript\n"
    );
    let again = read(None).execute(control.clone(), me()).await.unwrap();
    assert_eq!(
        again,
        "transcript of child: nothing new since your last read (seq 0)\n"
    );
    let zoom = read(Some("0"))
        .execute(control.clone(), me())
        .await
        .unwrap();
    assert!(zoom.contains("hello transcript"), "{zoom}");

    shared
        .append(1, crate::record::log::Payload::user("later"))
        .unwrap();
    let later = read(None).execute(control.clone(), me()).await.unwrap();
    assert_eq!(
        later,
        "transcript of child, new since your last read: seq 1\n1  operator: later\n"
    );

    let other = mounted(client, false);
    let fresh = read(None).execute(other, me()).await.unwrap();
    assert!(
        fresh.starts_with("transcript of child, seq 0–1 (your first read)"),
        "{fresh}"
    );
}

/// A busy transcript pages through the mount: a first read is the newest page, a
/// default read is one page forward from the mount's cursor and the cursor moves
/// through what it delivered, and the header's trailing `since` names the page that
/// follows. The remote path rides the same page render and the same `ReadPlan`
/// continuation the in-session tool does (docs/tools.md).
#[tokio::test]
async fn the_mount_reads_a_busy_transcript_a_page_at_a_time() {
    let mut log = Log::in_memory();
    for i in 0..55 {
        log.append_submission(
            1,
            crate::record::log::Payload::user(format!("m{i}")),
            Some(format!("sub-{i}")),
            None,
        )
        .unwrap();
    }
    let (shared, client) = session_over(log).await;
    let control = mounted(client, false);
    let read = |since: Option<&str>| Transcript {
        agent: "child".into(),
        seq: None,
        since: since.map(str::to_string),
        tail: None,
        audit: false,
    };
    let me = || from_client("claude-code");

    let first = read(None).execute(control.clone(), me()).await.unwrap();
    let (header, body) = first.split_once('\n').unwrap();
    assert_eq!(
        header,
        "transcript of child, seq 15–54: the last 40 lines; 15 lines before \
         — since: 0 reads from the start (your first read)"
    );
    assert_eq!(body.lines().next(), Some("15  operator: m15"));
    assert_eq!(body.lines().last(), Some("54  operator: m54"));

    // Fifty entries land after the cursor: the next default read is one page forward,
    // and the cursor stops where the page stops, not where the log does.
    for i in 55..105 {
        shared
            .append(1, crate::record::log::Payload::user(format!("m{i}")))
            .unwrap();
    }
    let page = read(None).execute(control.clone(), me()).await.unwrap();
    assert_eq!(
        page.split_once('\n').unwrap().0,
        "transcript of child, new since your last read: seq 55–94: the first 40 lines; \
         10 lines follow — since: 95"
    );
    assert!(page.ends_with("94  operator: m94\n"), "{page}");

    let rest = read(None).execute(control.clone(), me()).await.unwrap();
    let (rest_header, rest_body) = rest.split_once('\n').unwrap();
    assert_eq!(
        rest_header,
        "transcript of child, new since your last read: seq 95–104"
    );
    assert_eq!(rest_body.lines().last(), Some("104  operator: m104"));

    // An explicit `since` reads a page forward from where it names, and never moves
    // the cursor backward past what it already delivered.
    let catch_up = read(Some("0"))
        .execute(control.clone(), me())
        .await
        .unwrap();
    assert!(
        catch_up.starts_with(
            "transcript of child, seq 0–39: the first 40 lines; 65 lines follow \
             — since: 40\n"
        ),
        "{catch_up}"
    );
    let again = read(None).execute(control.clone(), me()).await.unwrap();
    assert_eq!(
        again,
        "transcript of child: nothing new since your last read (seq 104)\n"
    );
}

/// A turn saying `Fan out.` and issuing `n` parallel bash calls, `toolu_0` running
/// `cmd 0` on up, each with `intent` and its number when one is given.
fn fan_out(n: usize, intent: Option<&str>) -> crate::record::log::Payload {
    use crate::record::log::{AssistantOutput, ContentBlock, ToolCall};
    let calls: Vec<ToolCall> = (0..n)
        .map(|i| {
            let call = ToolCall::new(
                "bash",
                format!("toolu_{i}"),
                serde_json::json!({ "command": format!("cmd {i}") }),
            );
            match intent {
                Some(intent) => call.with_intent(format!("{intent}, call {i}")),
                None => call,
            }
        })
        .collect();
    crate::record::log::Payload::assistant(AssistantOutput::from_legacy_messages(
        vec![],
        vec![ContentBlock::Text("Fan out.".into())],
        calls,
    ))
}

/// A batch bigger than a page — a turn of parallel calls whose lines run past both
/// caps — pages within its own sequence over the remote path too: the header names
/// the call that opens the next page by its `seq.n` handle, and the mount's cursor
/// moves through it, repeating none of the batch's lines (docs/tools.md).
#[tokio::test]
async fn the_mount_pages_through_a_batch_bigger_than_a_page() {
    use crate::record::log::{RawResult, WireState};

    let mut log = Log::in_memory();
    for i in 0..5 {
        log.append_submission(
            1,
            crate::record::log::Payload::user(format!("m{i}")),
            Some(format!("sub-{i}")),
            None,
        )
        .unwrap();
    }
    let (shared, client) = session_over(log).await;
    let control = mounted(client, false);
    let read = |since: Option<&str>| Transcript {
        agent: "child".into(),
        seq: None,
        since: since.map(str::to_string),
        tail: None,
        audit: false,
    };
    let me = || from_client("claude-code");

    let first = read(None).execute(control.clone(), me()).await.unwrap();
    assert_eq!(
        first,
        "transcript of child, seq 0–4 (your first read)\n\
         0  operator: m0\n\
         1  operator: m1\n\
         2  operator: m2\n\
         3  operator: m3\n\
         4  operator: m4\n"
    );

    // Forty-seven entries land after the cursor, one turn of them a batch of
    // forty-five calls: the next default read runs to the item cap between two of
    // the batch's calls, its results merged into its call lines.
    shared
        .append(
            1,
            fan_out(45, Some("fan out across the whole tree and report back")),
        )
        .unwrap();
    for i in 0..45 {
        shared
            .append(
                1,
                crate::record::log::Payload::tool_result(
                    format!("toolu_{i}"),
                    RawResult::text("ok"),
                    WireState::Raw,
                ),
            )
            .unwrap();
    }
    shared
        .append(1, crate::record::log::Payload::user("after"))
        .unwrap();

    let batch = read(None).execute(control.clone(), me()).await.unwrap();
    let (header, body) = batch.split_once('\n').unwrap();
    assert_eq!(
        header,
        "transcript of child, new since your last read: seq 5: the first 40 lines; \
         7 lines follow — since: 5.40"
    );
    assert_eq!(body.lines().count(), 40, "{header}");
    assert!(body.contains("5  child: Fan out.\n"), "{header}");
    assert!(
        body.contains(
            "5.1  bash `cmd 0` — fan out across the whole tree and report back, call 0 \
             → ok, it saw all of it\n"
        ),
        "{header}"
    );

    // The cursor moved through the batch with its page: the next read starts at the
    // call the header named and repeats none of the batch's lines.
    let rest = read(None).execute(control.clone(), me()).await.unwrap();
    let (rest_header, rest_body) = rest.split_once('\n').unwrap();
    assert_eq!(
        rest_header,
        "transcript of child, new since your last read: seq 5–51"
    );
    assert_eq!(rest_body.lines().count(), 7, "{rest}");
    assert!(rest.contains("5.40  bash `cmd 39`"), "{rest}");
    assert!(rest.ends_with("51  operator: after\n"), "{rest}");

    // Naming the batch's call by hand once the cursor has moved on reads as a reader
    // joining there: the calls before it are behind the read, so their outcomes state
    // themselves on their own lines.
    let joined = read(Some("5.40"))
        .execute(control.clone(), me())
        .await
        .unwrap();
    assert!(
        joined.starts_with("transcript of child, seq 5–39: the first 40 lines;"),
        "{joined}"
    );
    assert!(joined.contains("5.40  bash `cmd 39`"), "{joined}");
    assert!(
        joined.contains("5.1  result: ok, it saw all of it\n"),
        "{joined}"
    );
}

/// The handle a page's header names is the handle `since` takes: passing it by hand
/// reads the page a default read would, in the same run of pages, so nothing the first
/// page folded repeats. An outcome that lands between the two reads is not folded into
/// a line already delivered; the next read states it on its own line, once
/// (docs/tools.md).
#[tokio::test]
async fn the_mount_continues_a_run_by_the_headers_handle() {
    use crate::record::log::{RawResult, WireState};

    let mut log = Log::in_memory();
    log.append_submission(
        1,
        crate::record::log::Payload::user("start"),
        Some("sub-0".into()),
        None,
    )
    .unwrap();
    let (shared, client) = session_over(log).await;
    let control = mounted(client, false);
    let read = |since: Option<&str>| Transcript {
        agent: "child".into(),
        seq: None,
        since: since.map(str::to_string),
        tail: None,
        audit: false,
    };
    let me = || from_client("claude-code");
    read(None).execute(control.clone(), me()).await.unwrap();

    // A batch of forty-five calls, every result but the first's already logged.
    shared.append(1, fan_out(45, None)).unwrap();
    for i in 1..45 {
        shared
            .append(
                1,
                crate::record::log::Payload::tool_result(
                    format!("toolu_{i}"),
                    RawResult::text("ok"),
                    WireState::Raw,
                ),
            )
            .unwrap();
    }

    let batch = read(None).execute(control.clone(), me()).await.unwrap();
    assert!(
        batch.split_once('\n').unwrap().0.ends_with("— since: 1.40"),
        "{batch}"
    );
    assert!(batch.contains("1.1  bash `cmd 0` → running\n"), "{batch}");
    assert!(
        batch.contains("1.2  bash `cmd 1` → ok, it saw all of it\n"),
        "{batch}"
    );

    // The first call's result lands between the reads.
    shared
        .append(
            1,
            crate::record::log::Payload::tool_result(
                "toolu_0",
                RawResult::text("done"),
                WireState::Raw,
            ),
        )
        .unwrap();
    let rest = read(Some("1.40"))
        .execute(control.clone(), me())
        .await
        .unwrap();
    assert!(rest.starts_with("transcript of child, seq 1\n"), "{rest}");
    assert!(rest.contains("1.40  bash `cmd 39` → ok"), "{rest}");
    assert!(
        !rest.contains("result:"),
        "nothing the first page folded repeats: {rest}"
    );

    let late = read(None).execute(control.clone(), me()).await.unwrap();
    assert_eq!(
        late,
        "transcript of child, new since your last read: seq 46\n\
         1.1  result: ok, it saw all of it\n"
    );
}

/// The command line reads the conversation too; `--audit` is the entry-by-entry
/// grain, and either line's seq fetches the whole entry.
#[tokio::test]
async fn the_command_line_reads_the_audit_grain_on_request() {
    let mut log = Log::in_memory();
    log.append(1, crate::record::log::Payload::user("hello transcript"))
        .unwrap();
    let (_shared, client) = session_over(log).await;
    let control = mounted(client, true);
    let text = Transcript {
        agent: "child".into(),
        seq: None,
        since: None,
        tail: None,
        audit: true,
    }
    .execute(control.clone(), RequestContext::default())
    .await
    .unwrap();
    let line = text
        .lines()
        .find(|l| l.contains("hello transcript"))
        .unwrap_or_else(|| panic!("no user line in transcript:\n{text}"));
    assert!(line.contains(" user "), "{line}");
    let seq: u64 = line.split_whitespace().next().unwrap().parse().unwrap();

    let fetched = Entries {
        seqs: vec![seq],
        agent: Default::default(),
    }
    .execute(control, RequestContext::default())
    .await
    .unwrap();
    let entry = &fetched.entries[0];
    assert_eq!(entry["seq"], seq);
    assert_eq!(entry["payload"]["User"][0]["Text"], "hello transcript");
}

/// A `Proposed` config edit as a `Payload` — the spotter's prefix-promotion shape,
/// inert until an orchestrator resolves it (docs/permissions.md).
fn proposed_edit(command: &str) -> crate::record::log::Payload {
    crate::record::log::Payload::ConfigEdit(crate::record::log::ConfigEdit::new(
        crate::record::log::EditState::Proposed,
        crate::record::log::ConfigChange::Command {
            command: command.into(),
        },
    ))
}

/// `proposal` over the real router: committing folds the queued change into the
/// effective config and drains it from `state.proposals`; cancelling drains it
/// without applying anything; an unknown `seq` is an error naming it.
///
/// The proposals are filed with `Session::append` after construction — the
/// pending-proposals queue is populated by the live append path, not folded from a
/// log a `Session` is merely opened over.
#[tokio::test]
async fn proposal_commits_and_cancels_through_the_client_executor() {
    let (shared, client) = session_over(Log::in_memory()).await;
    let commit_seq = shared.append(0, proposed_edit("npm")).unwrap();
    let cancel_seq = shared.append(0, proposed_edit("cargo")).unwrap();
    let control = mounted(client, true);
    let proposal = |seq, cancel, note: &str| Proposal {
        seq,
        cancel,
        note: note.into(),
        agent: Default::default(),
    };

    let result = proposal(commit_seq, false, "looks safe")
        .execute(control.clone(), RequestContext::default())
        .await;
    assert_eq!(result.unwrap(), format!("committed {commit_seq}"));
    let result = proposal(cancel_seq, true, "not now")
        .execute(control.clone(), RequestContext::default())
        .await;
    assert_eq!(result.unwrap(), format!("cancelled {cancel_seq}"));

    let remaining = State {
        agent: Default::default(),
    }
    .execute(control.clone(), RequestContext::default())
    .await
    .unwrap();
    assert_eq!(
        remaining.state.get("proposals").cloned(),
        Some(serde_json::json!([])),
        "both proposals drained: {:?}",
        remaining.state
    );

    let err = proposal(999, false, "?")
        .execute(control, RequestContext::default())
        .await
        .unwrap_err();
    assert!(err.to_string().contains("999"), "{err}");
}

/// Mounted against the host, a call that names no agent is an error naming the
/// argument, not a discovery of whatever is live: the mount's session selection is
/// explicit per call (docs/operating.md). The host path here has no listener, so the
/// error also says the host is not up.
#[tokio::test]
async fn an_unbound_mount_requires_agent() {
    let executor = ClientExecutor::new(
        PathBuf::from("/nonexistent/efference/host.sock"),
        Fallback::None,
    );
    let err = match executor.client(None).await {
        Ok(_) => panic!("an unbound mount resolved a session"),
        Err(e) => e.to_string(),
    };
    assert!(err.contains("pass `agent`"), "{err}");
    assert!(err.contains("no host at"), "{err}");
}

/// A call over MCP is named from the caller's `clientInfo`, without the caller saying
/// anything (docs/control-api.md); no caller name (the command line) means the
/// operator.
#[test]
fn source_comes_from_client_info() {
    assert_eq!(
        args::turn_source(&from_client("claude-code"), None).as_deref(),
        Some("mcp[claude-code]")
    );
    assert_eq!(args::turn_source(&RequestContext::default(), None), None);
}

/// A mount that has reported its name but holds no claimed address is attributed to the
/// unaddressable bracket form, never to the pair it proposed: the host may have given that
/// pair to another live mount, and naming it would impersonate that mount. The form still
/// reads as MCP, so pace holds apply, and the mount still sees its own turn as "you".
#[test]
fn unregistered_mount_is_attributed_unaddressably() {
    use crate::record::names::sources::{agent_source, is_mount_address, source_name};

    let executor = ClientExecutor::new(
        PathBuf::from("/nonexistent/efference/host.sock"),
        Fallback::None,
    );
    let rooms = RoomState::mount_at(executor.clone(), PathBuf::from("."));
    rooms.observe(Some("claude-code".into()));
    // The proposal exists at this point; the executor must expose no address for it.
    assert_eq!(executor.mount_address(), None);

    let context = from_client("claude-code");
    let source = args::turn_source(&context, executor.mount_address().as_deref())
        .expect("an MCP call carries a source");
    assert_eq!(source, "mcp[claude-code]");
    assert!(!is_mount_address(&source));
    assert!(agent_source(Some(&source)));
    assert_eq!(source_name(&source), "claude-code");
    assert_eq!(
        args::reader_name(&context, executor.mount_address().as_deref()).as_deref(),
        Some("claude-code")
    );
}

/// A state body with a phase marker, so a test can tell which answer it holds.
const STATE_BODY: &str = r#"{"loop_phase":{"phase":"requesting"}}"#;

/// A client executor over an in-memory host whose wait responses include `efference-settled`
/// from `header(n)`, `n` counting the wait requests so far (`None` sends no header),
/// plus the counter. Reads without `wait` answer the same body, unmarked.
fn waiting_executor(
    header: fn(usize) -> Option<&'static str>,
) -> (ClientExecutor, Client, Arc<std::sync::atomic::AtomicUsize>) {
    let waits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = Arc::clone(&waits);
    let handler = move |conn: trillium::Conn| {
        let counted = Arc::clone(&counted);
        async move {
            let mut conn = conn.with_status(200).with_body(STATE_BODY);
            if conn.querystring().contains("wait") {
                let n = counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if let Some(value) = header(n) {
                    if value == "false" {
                        // A capped wait is a long one on a real host; the pause also
                        // lets the caller's deadline fire between polls.
                        tokio::time::sleep(Duration::from_millis(50)).await;
                    }
                    conn = conn.with_response_header("efference-settled", value);
                }
            }
            conn.halt()
        }
    };
    let client = Client::with_connector(trillium_testing::ServerConnector::new(handler));
    (
        ClientExecutor::defaulting_to(client.clone(), "child"),
        client,
        waits,
    )
}

/// A client answering every request with the state body, recording each nonempty
/// request body — the wire a send goes out on, with nothing deciding behind it.
fn recording_client() -> (ClientExecutor, Client, Arc<std::sync::Mutex<Vec<String>>>) {
    let recorded = Arc::new(std::sync::Mutex::new(Vec::new()));
    let keeper = Arc::clone(&recorded);
    let handler = move |mut conn: trillium::Conn| {
        let keeper = Arc::clone(&keeper);
        async move {
            let body = conn.request_body_string().await.unwrap_or_default();
            if !body.is_empty() {
                keeper.lock().unwrap().push(body);
            }
            conn.with_status(200).with_body(STATE_BODY).halt()
        }
    };
    let client = Client::with_connector(trillium_testing::ServerConnector::new(handler));
    (
        ClientExecutor::defaulting_to(client.clone(), "child"),
        client,
        recorded,
    )
}

/// A capped answer is polled again; the call ends on the first settled one.
#[tokio::test(start_paused = true)]
async fn capped_answers_are_repolled_until_settled() {
    let (executor, client, waits) =
        waiting_executor(|n| Some(if n < 2 { "false" } else { "true" }));
    let result = executor
        .settle_within(&client, None, client.settle())
        .await
        .unwrap();
    assert!(result.settled);
    assert_eq!(waits.load(std::sync::atomic::Ordering::SeqCst), 3);
}

/// Every answer capped, and `timeout_s` runs out: the current state, unsettled.
#[tokio::test(start_paused = true)]
async fn timeout_s_ends_a_run_of_capped_answers_unsettled() {
    let (executor, client, _) = waiting_executor(|_| Some("false"));
    let result = executor
        .settle_within(&client, Some(1), client.settle())
        .await
        .unwrap();
    assert!(!result.settled);
    assert_eq!(result.body, STATE_BODY);
}

/// A host that sends no header is an older host: its answer is a settled one.
#[tokio::test]
async fn an_answer_without_the_header_counts_as_settled() {
    let (executor, client, waits) = waiting_executor(|_| None);
    let result = executor
        .settle_within(&client, None, client.settle())
        .await
        .unwrap();
    assert!(result.settled);
    assert_eq!(waits.load(std::sync::atomic::Ordering::SeqCst), 1);
}

/// A marked mount whose registration never landed refuses its message instead of
/// sending it unproven: the bounded wait runs out first. The clock is paused, so the
/// bound elapses virtually; the fake host answers only the state read.
#[tokio::test(start_paused = true)]
async fn an_unregistered_mounts_message_refuses_instead_of_sending() {
    let (executor, _client, _waits) = waiting_executor(|_| None);
    executor.mark_mount();
    let refused = Message {
        agent: "child".into(),
        text: "hello".into(),
        words: Vec::new(),
        reply_to: None,
    }
    .execute(
        Control::new(Executor::Client(executor), false),
        from_client("claude-code"),
    )
    .await
    .expect_err("no registration, no send")
    .to_string();
    assert_eq!(
        refused,
        "this mount's room identity is not registered yet; retry after a room verb \
         registers it"
    );
}

/// A message sent while the mount's registration is still landing waits for it: the
/// send goes out carrying the credential and the address the registration claimed,
/// not the bracket form. Real time — the registration lands 100 ms in, inside the
/// bound. The fake host only records, and decides nothing, so no host-less router is
/// ever asked to judge a credential it cannot verify.
#[tokio::test]
async fn a_message_racing_its_registration_sends_its_credential() {
    use crate::clients::control_tools::executor::MountIdentity;

    let (executor, _client, recorded) = recording_client();
    executor.mark_mount();
    let racer = executor.clone();
    let address = "mcp/claude-code/1";
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        racer.set_mount_identity(MountIdentity::new("mcp_credential", address));
    });
    Message {
        agent: "child".into(),
        text: "hello".into(),
        words: Vec::new(),
        reply_to: None,
    }
    .execute(
        Control::new(Executor::Client(executor), false),
        from_client("claude-code"),
    )
    .await
    .expect("the registration landed inside the bound");
    let bodies = recorded.lock().unwrap().clone();
    assert_eq!(bodies.len(), 1, "one send went out: {bodies:#?}");
    let body: Value = serde_json::from_str(&bodies[0]).expect("the send is json");
    assert_eq!(body["participant"], "mcp_credential", "{body}");
    assert_eq!(
        body["source"], address,
        "the send is attributed to the address the registration claimed"
    );
}

/// A driver that is not a mount keeps the ordinary path: its eligible send queues
/// unattributed, with no credential read waited on and no refusal.
#[tokio::test]
async fn a_non_mount_drivers_message_queues_ordinarily() {
    let (shared, client) = session_over(Log::in_memory()).await;
    let control = mounted(client, false);
    Message {
        agent: "child".into(),
        text: "hello".into(),
        words: Vec::new(),
        reply_to: None,
    }
    .execute(control, RequestContext::default())
    .await
    .expect("the ordinary path queues the turn");
    let queued = shared.queued_turns();
    assert_eq!(queued.len(), 1, "{queued:#?}");
    assert_eq!(queued[0].source, None, "the operator voice, unattributed");
}

mod restart;
mod surfaces;
mod tool_bytes;
