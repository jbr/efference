use super::*;
use crate::record::log::{Keep, RawResult, ToolCall, Triaged};

fn entry(seq: u64, payload: Payload) -> LogEntry {
    LogEntry::new(seq, payload).with_turn(1)
}

fn assistant(text: Vec<ContentBlock>, calls: Vec<ToolCall>) -> Payload {
    Payload::assistant(AssistantOutput::from_legacy_messages(vec![], text, calls))
}

/// A user turn, an assistant turn with markdown + a tool call, and a tool
/// result — the three shapes the transcript is built from.
fn sample_log() -> Vec<LogEntry> {
    vec![
        entry(1, Payload::user("hello there")),
        entry(
            2,
            assistant(
                vec![ContentBlock::Text("**bold** plan".into())],
                vec![ToolCall::new(
                    "bash",
                    "toolu_1",
                    serde_json::json!({ "command": "echo hi" }),
                )],
            ),
        ),
        entry(
            3,
            Payload::tool_result(
                "toolu_1",
                RawResult::text("line one\nline two"),
                WireState::Raw,
            ),
        ),
    ]
}

/// The document's top-level nodes with each call item opened into its entries — the
/// flat sequence a whole transcript renders (a call item only groups them so the
/// renderer can fold it; docs/tui.md).
fn flat<'d, 'a>(nodes: &'d [DocumentNode<'a>]) -> Vec<&'d DocumentNode<'a>> {
    nodes
        .iter()
        .flat_map(|n| match n {
            DocumentNode::CallItem { nodes, .. } => nodes.iter().collect::<Vec<_>>(),
            other => vec![other],
        })
        .collect()
}

/// The kinds of the document's top-level entries, in order.
fn kinds(doc: &Document<'_>) -> Vec<EntryKind> {
    flat(&doc.nodes)
        .into_iter()
        .filter_map(|n| match n {
            DocumentNode::Entry { kind, .. } => Some(*kind),
            _ => None,
        })
        .collect()
}

/// The header text of the first entry of `kind`.
fn header_of(doc: &Document<'_>, want: EntryKind) -> String {
    flat(&doc.nodes)
        .into_iter()
        .find_map(|n| match n {
            DocumentNode::Entry {
                kind,
                header: Some(h),
                ..
            } if *kind == want => Some(h.iter().map(|s| s.text.as_ref()).collect()),
            _ => None,
        })
        .unwrap_or_default()
}

#[test]
fn projects_a_flat_sequence_of_entries() {
    let doc = project(
        &sample_log(),
        &LiveTail::default(),
        &ViewState::default(),
        Gate::default(),
        &[],
    );

    // The transcript is flat: one entry per top-level thing on the wire, with the
    // call and its result as *separate* entries (they are separate wire blocks, and
    // a result is not part of the call's content — docs/tui.md).
    assert_eq!(
        kinds(&doc),
        vec![
            EntryKind::UserMessage,
            EntryKind::AssistantMessage,
            EntryKind::ToolCall,
            EntryKind::ToolResult,
        ]
    );

    // The call leads with its signature (no intent here, so no title row): a bash
    // call is its command, after the prompt, with no role/seq label.
    let signature = flat(&doc.nodes)
        .into_iter()
        .find_map(|n| match n {
            DocumentNode::Entry { kind, blocks, .. } if *kind == EntryKind::ToolCall => {
                match blocks.first() {
                    Some(DocumentNode::Signature { view, .. }) => Some(view.clone()),
                    _ => None,
                }
            }
            _ => None,
        })
        .expect("the call's first block is its signature");
    assert_eq!(signature.tool, "bash");
    assert_eq!(signature.target.as_deref(), Some("echo hi"));
    assert!(
        header_of(&doc, EntryKind::ToolCall).is_empty(),
        "no title without an intent"
    );

    // The result entry names its wire state, and holds the output.
    assert_eq!(header_of(&doc, EntryKind::ToolResult), "result (raw)");
    let code = collect_code(&doc.nodes);
    assert!(code.contains("line one"), "result body present: {code}");
}

#[test]
fn a_long_result_renders_whole() {
    // The position this unit exists for: the operator sees what the agent sees, so
    // no line budget reaches a tool result (docs/positions.md).
    let body: String = (1..=400).map(|n| format!("line {n}\n")).collect();
    let log = vec![
        entry(
            1,
            assistant(
                vec![],
                vec![ToolCall::new(
                    "bash",
                    "toolu_1",
                    serde_json::json!({ "command": "seq 400" }),
                )],
            ),
        ),
        entry(
            2,
            Payload::tool_result("toolu_1", RawResult::text(body.clone()), WireState::Raw),
        ),
    ];
    let doc = project(
        &log,
        &LiveTail::default(),
        &ViewState::default(),
        Gate::default(),
        &[],
    );
    let code = collect_code(&doc.nodes);
    for n in [1, 9, 200, 400] {
        assert!(code.contains(&format!("line {n}\n")), "line {n} present");
    }
}

#[test]
fn a_failed_result_is_marked_on_the_result_not_the_call() {
    // The call is a call regardless of how it went; `✗` belongs to the entry that
    // actually failed, now that the two are separate.
    let log = vec![
        entry(
            1,
            assistant(
                vec![],
                vec![ToolCall::new(
                    "bash",
                    "toolu_1",
                    serde_json::json!({ "command": "false" }),
                )],
            ),
        ),
        entry(
            2,
            Payload::tool_result("toolu_1", RawResult::error("boom"), WireState::Raw),
        ),
    ];
    let doc = project(
        &log,
        &LiveTail::default(),
        &ViewState::default(),
        Gate::default(),
        &[],
    );
    let marker = |want: EntryKind| {
        flat(&doc.nodes)
            .into_iter()
            .find_map(|n| match n {
                DocumentNode::Entry { kind, marker, .. } if *kind == want => {
                    Some(marker.as_ref()?.text.to_string())
                }
                _ => None,
            })
            .unwrap_or_default()
    };
    // The call carries no marker at all: the signature's prompt is part of it, and a
    // call is a call regardless of how it went.
    assert_eq!(marker(EntryKind::ToolCall), "");
    assert_eq!(marker(EntryKind::ToolResult), "✗ ");
}

#[test]
fn triaged_wire_supersedes_raw() {
    // A call and its triaged result (a result is only rendered as part of its
    // call's exchange, so the call must be present).
    let log = vec![
        entry(
            4,
            assistant(
                vec![],
                vec![ToolCall::new(
                    "bash",
                    "toolu_9",
                    serde_json::json!({ "command": "noise" }),
                )],
            ),
        ),
        entry(
            5,
            Payload::tool_result(
                "toolu_9",
                RawResult::text("RAW-NOISE\nthe kept line"),
                WireState::from(
                    Triaged::new(Keep::Ranges(vec![(2, 2)])).with_note("the triaged summary"),
                ),
            ),
        ),
    ];
    let doc = project(
        &log,
        &LiveTail::default(),
        &ViewState::default(),
        Gate::default(),
        &[],
    );
    let code: String = collect_code(&doc.nodes);
    assert!(
        code.contains("the kept line"),
        "shows the kept line: {code}"
    );
    assert!(
        !code.contains("RAW-NOISE"),
        "hides the dropped raw line: {code}"
    );

    // The triager's note is *about* the result, so it is its own annotation entry
    // beside it rather than a line inside the result's body (docs/tui.md).
    assert!(
        !code.contains("the triaged summary"),
        "the note is not part of the result's content: {code}"
    );
    let annotations: String = flat(&doc.nodes)
        .into_iter()
        .filter(|n| {
            matches!(
                n,
                DocumentNode::Entry {
                    kind: EntryKind::Annotation,
                    ..
                }
            )
        })
        .map(|n| collect_text(std::slice::from_ref(n)))
        .collect();
    assert!(
        annotations.contains("the triaged summary"),
        "the note renders as its own annotation: {annotations}"
    );
}

#[test]
fn raw_toggle_shows_full_raw_over_the_selection() {
    // A triaged result (the same shape as `triaged_wire_supersedes_raw`).
    let log = vec![
        entry(
            4,
            assistant(
                vec![],
                vec![ToolCall::new(
                    "bash",
                    "toolu_9",
                    serde_json::json!({ "command": "noise" }),
                )],
            ),
        ),
        entry(
            5,
            Payload::tool_result(
                "toolu_9",
                RawResult::text("RAW-NOISE\nthe kept line"),
                WireState::from(
                    Triaged::new(Keep::Ranges(vec![(2, 2)])).with_note("the triaged summary"),
                ),
            ),
        ),
    ];
    let mut view = ViewState::default();

    // Default: the selection, raw hidden, no `· raw` marker on the header.
    let doc = project(&log, &LiveTail::default(), &view, Gate::default(), &[]);
    let code = collect_code(&doc.nodes);
    assert!(code.contains("the kept line"), "selection shown: {code}");
    assert!(
        !code.contains("RAW-NOISE"),
        "dropped raw line hidden: {code}"
    );
    assert!(
        !header_of(&doc, EntryKind::ToolResult).contains("raw"),
        "no raw marker by default"
    );

    // Flip to raw: the full raw content, and the header flags the override.
    view.toggle_raw("toolu_9");
    let doc = project(&log, &LiveTail::default(), &view, Gate::default(), &[]);
    let code = collect_code(&doc.nodes);
    assert!(code.contains("RAW-NOISE"), "full raw now shown: {code}");
    assert!(
        header_of(&doc, EntryKind::ToolResult).contains("raw"),
        "the result header marks the raw view"
    );
}

#[test]
fn live_tail_renders_after_committed_entries_and_clears_on_commit() {
    let mut live = LiveTail::default();
    live.assistant.push_str("streaming…");
    live.push_tool_output("toolu_1", "partial out");

    let doc = project(
        &sample_log(),
        &live,
        &ViewState::default(),
        Gate::default(),
        &[],
    );
    assert!(
        collect_text(&doc.nodes).contains("partial out"),
        "live tool output renders"
    );

    // Committing the assistant entry clears the live assistant buffer.
    live.commit(&entry(
        4,
        assistant(vec![ContentBlock::Text("done".into())], vec![]),
    ));
    assert!(
        live.assistant.is_empty(),
        "assistant buffer cleared on commit"
    );
}

/// Render the projection to a ratatui TestBackend and confirm the transcript
/// text reaches the screen (mirrors ferritin's `render_to_test_backend`).
#[test]
fn renders_transcript_to_a_test_backend() {
    use crate::clients::tui::render_context::{OutputMode, RenderContext};
    use crate::clients::tui::state::InteractiveState;
    use crate::clients::tui::theme::InteractiveTheme;
    use ratatui::{Terminal, backend::TestBackend};

    let rc = RenderContext::new()
        .with_interactive(true)
        .with_output_mode(OutputMode::Tty)
        .with_terminal_width(80);
    let theme = InteractiveTheme::from_render_context(&rc);
    let (_tx, rx) = crossbeam_channel::unbounded();
    let (senders, _receivers) = crate::clients::tui::senders::Senders::channels();
    let mut state = InteractiveState::new(rx, senders, rc, theme);
    state.document.document = project(
        &sample_log(),
        &LiveTail::default(),
        &ViewState::default(),
        Gate::default(),
        &[],
    );

    let mut terminal = Terminal::new(TestBackend::new(80, 60)).unwrap();
    terminal.draw(|f| state.render_frame(f)).unwrap();

    let buf = terminal.backend().buffer();
    let mut screen = String::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            screen.push_str(buf[(x, y)].symbol());
        }
    }
    assert!(screen.contains("hello there"), "user prompt on screen");
    assert!(screen.contains("plan"), "assistant prose on screen");
    // The call reads as its command after the prompt; its result sits below it.
    assert!(
        screen.contains("› echo hi"),
        "the call's signature on screen"
    );
}

/// All paragraph/header span text in the tree — for content that isn't a code
/// block (the live tail's dimmed lines, entry headers).
fn collect_text(nodes: &[DocumentNode<'_>]) -> String {
    let mut out = String::new();
    for node in nodes {
        match node {
            DocumentNode::Paragraph { spans } => {
                for span in spans {
                    out.push_str(&span.text);
                }
                out.push('\n');
            }
            DocumentNode::Lines { lines } => {
                for spans in lines {
                    for span in spans {
                        out.push_str(&span.text);
                    }
                    out.push('\n');
                }
            }
            DocumentNode::Entry { header, blocks, .. } => {
                for span in header.iter().flatten() {
                    out.push_str(&span.text);
                }
                out.push('\n');
                out.push_str(&collect_text(blocks));
            }
            DocumentNode::CallItem { nodes, .. } => out.push_str(&collect_text(nodes)),
            _ => {}
        }
    }
    out
}

fn collect_code(nodes: &[DocumentNode<'_>]) -> String {
    let mut out = String::new();
    for node in nodes {
        match node {
            DocumentNode::CodeBlock { code, .. } => {
                out.push_str(code);
                out.push('\n');
            }
            // A triaged result's kept lines (docs/tui.md) — content like any other
            // code body, just carrying its original line numbers.
            DocumentNode::NumberedCode { lines, .. } => {
                for (_, text) in lines {
                    out.push_str(text);
                    out.push('\n');
                }
            }
            DocumentNode::Entry { blocks, .. } => out.push_str(&collect_code(blocks)),
            DocumentNode::CallItem { nodes, .. } => out.push_str(&collect_code(nodes)),
            _ => {}
        }
    }
    out
}

/// A result the control channel truncated says so in its header, so a body that
/// stops mid-output is not read as the whole of what the tool returned
/// (docs/control-api.md). The tag is the source — the TUI never measures the string
/// itself, which is only ever the prefix it was sent.
#[test]
fn an_elided_result_names_the_elision_in_its_header() {
    let mut log = sample_log();
    let Payload::ToolResult { raw, .. } = &mut log[2].payload else {
        panic!("the sample's third entry is the result");
    };
    raw.content = "x".repeat(16 * 1024);
    raw.content_elided = Some(crate::record::log::ContentElision {
        kept_bytes: 16 * 1024,
        total_bytes: 256 * 1024,
    });

    let doc = project(
        &log,
        &LiveTail::default(),
        &ViewState::default(),
        Gate::default(),
        &[],
    );
    let header = header_of(&doc, EntryKind::ToolResult);
    assert!(
        header.contains("16 KiB of 256 KiB shown"),
        "the header names what was kept and what exists: {header}"
    );

    // A whole result carries no marker at all.
    let plain = project(
        &sample_log(),
        &LiveTail::default(),
        &ViewState::default(),
        Gate::default(),
        &[],
    );
    assert_eq!(header_of(&plain, EntryKind::ToolResult), "result (raw)");
}

/// The kickoff is part of the session's opening, like the preamble: it is not
/// drawn as a turn, so the agent's greeting is the first thing in the transcript
/// (docs/context.md). Any other sourced turn still renders.
#[test]
fn the_kickoff_turn_is_not_drawn() {
    let mut kickoff = entry(0, Payload::user("greet them"));
    kickoff.source = Some(crate::record::names::sources::KICKOFF_SOURCE.to_string());
    let mut sourced = entry(2, Payload::user("from web"));
    sourced.source = Some("web".to_string());
    let log = vec![
        kickoff,
        entry(
            1,
            assistant(vec![ContentBlock::Text("Welcome".into())], vec![]),
        ),
        sourced,
    ];
    let doc = project(
        &log,
        &LiveTail::default(),
        &ViewState::default(),
        Gate::default(),
        &[],
    );
    assert_eq!(
        kinds(&doc),
        vec![EntryKind::AssistantMessage, EntryKind::UserMessage]
    );
}

/// A hand-off brief is the predecessor speaking (docs/tools.md): drawn as the
/// harness's note of the hand-off with the brief under it, never as the operator's
/// turn.
#[test]
fn a_handoff_brief_is_drawn_as_the_predecessors_note() {
    let mut brief = entry(0, Payload::user("carry on"));
    brief.source = Some(crate::record::names::sources::handoff_source("old-leaf"));
    let doc = project(
        &[brief],
        &LiveTail::default(),
        &ViewState::default(),
        Gate::default(),
        &[],
    );
    assert_eq!(kinds(&doc), vec![EntryKind::Annotation]);
}

/// A turn another client submitted leads with its `source:`, kept out of the
/// markdown: a source like `mcp[claude-code]` read as a link reference and lost its
/// brackets.
#[test]
fn a_sourced_turn_keeps_its_source_verbatim() {
    let mut turn = entry(1, Payload::user("Groom the backlog."));
    turn.source = Some("mcp[claude-code]".into());
    let doc = project(
        &[turn],
        &LiveTail::default(),
        &ViewState::default(),
        Gate::default(),
        &[],
    );
    let text = collect_text(&doc.nodes);
    assert!(
        text.contains("mcp[claude-code]: Groom the backlog."),
        "the source reads as written: {text}"
    );
}

/// A `Worktree` entry renders as one muted notice line per event, the shape a
/// `Resumed` entry uses (docs/worktrees.md): the branch on add and restore, the
/// outcome on remove, keep, and failure. A failed setup's exit status is on the
/// line itself; git's setup output is not drawn.
#[test]
fn a_worktree_entry_renders_as_a_notice_line() {
    use crate::record::log::{Checkout, WorktreeEvent, WorktreeEventKind};
    let notice = |kind| {
        let log = [entry(
            1,
            Payload::Worktree(WorktreeEvent {
                path: "/code/example/.efference/worktrees/brave-otter".into(),
                branch: "efference/brave-otter".into(),
                kind,
            }),
        )];
        let doc = project(
            &log,
            &LiveTail::default(),
            &ViewState::default(),
            Gate::default(),
            &[],
        );
        assert_eq!(kinds(&doc), vec![EntryKind::Annotation]);
        collect_text(&doc.nodes).trim().to_string()
    };
    let checkout = |exit_code| Checkout {
        base: "abc123".into(),
        exit_code,
        output: "Updating files: 96%\rUpdating files: 100%\r".into(),
    };
    assert_eq!(
        notice(WorktreeEventKind::Added(checkout(Some(0)))),
        "⟢ worktree added on efference/brave-otter"
    );
    assert_eq!(
        notice(WorktreeEventKind::Restored(checkout(Some(3)))),
        "⟢ worktree restored from efference/brave-otter (setup failed: exit 3)"
    );
    assert_eq!(
        notice(WorktreeEventKind::Restored(checkout(None))),
        "⟢ worktree restored from efference/brave-otter (setup failed: git ended by signal)"
    );
    assert_eq!(
        notice(WorktreeEventKind::Removed {
            branch_deleted: true
        }),
        "⟢ worktree removed (branch deleted)"
    );
    assert_eq!(
        notice(WorktreeEventKind::Removed {
            branch_deleted: false
        }),
        "⟢ worktree removed (branch kept)"
    );
    assert_eq!(
        notice(WorktreeEventKind::Kept {
            reason: "uncommitted changes".into()
        }),
        "⟢ worktree kept: uncommitted changes"
    );
    assert_eq!(
        notice(WorktreeEventKind::RemoveFailed {
            error: "cannot remove".into()
        }),
        "⟢ worktree removal failed: cannot remove"
    );
}

/// A `Resumed` notice carries one leading glyph, not two: `render_resumed` is the
/// wire notice and already opens with `⟢`, so the annotation supplies none.
#[test]
fn a_resumed_notice_carries_one_glyph() {
    let log = [entry(
        1,
        Payload::Resumed(crate::record::log::Resumed::new(45_000)),
    )];
    let doc = project(
        &log,
        &LiveTail::default(),
        &ViewState::default(),
        Gate::default(),
        &[],
    );
    assert_eq!(
        collect_text(&doc.nodes).trim(),
        "⟢ Session resumed after 45s."
    );
}

/// A refusal of earlier thinking is one notice line, without the provider's advice to
/// whoever wrote the request.
#[test]
fn refused_thinking_is_a_notice_line() {
    let log = [entry(
        1,
        Payload::ThinkingRefused {
            refusal: "Remove the block".into(),
        },
    )];
    let doc = project(
        &log,
        &LiveTail::default(),
        &ViewState::default(),
        Gate::default(),
        &[],
    );
    assert_eq!(kinds(&doc), vec![EntryKind::Annotation]);
    let text = collect_text(&doc.nodes);
    assert!(
        text.trim().starts_with("⟢ Claude refused some of"),
        "{text}"
    );
    assert!(!text.contains("Remove the block"), "{text}");
}

/// A summary whose range ends before the first entry this log holds has no entry to be
/// drawn after (see `CallIndex`), so it is drawn at its own position: the rule naming
/// its range, then its text.
#[test]
fn a_summary_with_no_entry_to_follow_is_drawn_in_place() {
    let log = [
        entry(5, Payload::user("carry on")),
        entry(
            6,
            Payload::Summary(Summary::consolidation(1, 3, "Account of the survey.")),
        ),
    ];
    let doc = project(
        &log,
        &LiveTail::default(),
        &ViewState::default(),
        Gate::default(),
        &[],
    );
    let text = collect_text(&doc.nodes);
    let at = |needle: &str| {
        text.find(needle)
            .unwrap_or_else(|| panic!("{needle:?} missing:\n{text}"))
    };
    assert!(
        at("carry on") < at("⊙ consolidated #1–#3 · 0 entries")
            && at("⊙ consolidated #1–#3") < at("Account of the survey."),
        "the summary follows the turn before it, its rule and then its text:\n{text}"
    );
}

/// fs-mcp spells the size field `BYTES:`; logs written before that say `LENGTH:`.
/// Both leave the path field, and a windowed read's trailing `LINES:`, out of it.
#[test]
fn read_marker_takes_the_path_before_either_size_field() {
    use super::tools::{ReadMarker, read_marker};
    for line in [
        "==tok BEGIN src/a.rs, BYTES: 9 tok==",
        "==tok BEGIN src/a.rs, LENGTH: 9 tok==",
        "==tok BEGIN src/a.rs, BYTES: 9, LINES: 2-3 tok==",
    ] {
        assert_eq!(
            read_marker(line),
            Some(ReadMarker::Begin("src/a.rs".to_string())),
            "{line}"
        );
    }
    assert_eq!(
        read_marker("==tok END src/a.rs, BYTES: 9 tok=="),
        Some(ReadMarker::End)
    );
}
