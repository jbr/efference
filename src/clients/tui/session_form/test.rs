use super::*;
use crate::clients::tui::{TuiEvent, harness::Screenplay, state::UiMode};
use crate::config::user_config::ModelSelection;
use crate::inference::{
    Effective, EffectiveOptions, EffectiveTriage, ResolvedOptions, SelectionSource, SessionOptions,
    TriageChoice,
};
use crate::record::log::Provider;
use ratatui::{buffer::Buffer, layout::Rect, style::Style};

mod fixtures;
pub(in crate::clients::tui::session_form) use fixtures::*;

/// The index of the row a field's issue attaches to is not what this asserts —
/// only that the untouched draft resolves, so `Start session` is live without
/// the operator editing anything.
#[test]
fn an_untouched_draft_resolves_from_the_hosts_defaults() {
    let mut form = form();
    let resolved = form.resolved.as_ref().expect("the opening preview landed");
    assert!(resolved.issues.is_empty(), "{:?}", resolved.issues);
    assert_eq!(
        resolved
            .effective
            .main
            .value
            .as_ref()
            .map(|s| (s.connection.as_str(), s.model.as_str())),
        Some(("work", "claude-sonnet-4-5"))
    );
    // Nothing was edited, so creation sends no overrides; it pins the main and
    // shared triage the preview showed (docs/control-api.md).
    let pins = form
        .draft
        .preview_pins(form.resolved.as_ref().expect("a preview landed"))
        .expect("the untouched roles are pinned");
    assert_eq!(
        pins.main
            .as_ref()
            .map(|pin| (pin.connection.as_str(), pin.model.as_str())),
        Some(("work", "claude-sonnet-4-5"))
    );
    assert_eq!(pins.triage, Some(crate::inference::TriagePin::Shared));
    assert_eq!(
        key(&mut form, KeyCode::Enter),
        Action::Create {
            options: SessionOptions::default(),
            pins: Some(pins),
            worktree: false,
        }
    );
}

/// Creation is refused while a field the host flagged is still unresolved,
/// rather than spending a round trip to be told what is already on screen.
#[test]
fn a_flagged_field_holds_creation_and_names_the_control() {
    let mut form = form();
    // Main → `blank`, the disabled connection, whose credential did not load:
    // chipped like any other, with the model typed.
    open_picker(&mut form, Role::Main);
    type_str(&mut form, "blank");
    press(&mut form, KeyCode::Enter);
    type_str(&mut form, "gpt-5.6");
    press(&mut form, KeyCode::Enter);
    assert_eq!(form.page, Page::Form);
    let resolved = form.resolved.as_ref().expect("a preview landed");
    assert_eq!(
        resolved
            .issues
            .iter()
            .map(|i| i.field.as_ref())
            .collect::<Vec<_>>(),
        ["model"]
    );
    // A field with an issue has neither a value nor a source: the two nulls are
    // what distinguishes it from a field nothing named.
    assert!(resolved.effective.main.value.is_none());
    assert!(resolved.effective.main.source.is_none());
    form.selected = 0;
    assert_eq!(key(&mut form, KeyCode::Enter), Action::Continue);
    assert!(!form.creating);
}

/// The draft carries the connection and the native model id as two fields, so a
/// model id containing a slash is never re-split as a connection prefix.
#[test]
fn a_native_id_with_a_slash_keeps_its_connection_separate() {
    let mut form = form();
    open_picker(&mut form, Role::Triage);
    type_str(&mut form, "work");
    press(&mut form, KeyCode::Enter);
    // The typed id is the only row, so `/` is a character rather than a chip.
    type_str(&mut form, "vendor/new-model");
    press(&mut form, KeyCode::Enter);
    assert_eq!(
        form.draft.role(Role::Triage),
        Some(&RoleDraft {
            connection: "work".into(),
            model: "vendor/new-model".into(),
        })
    );
    assert_eq!(
        form.draft.to_options().triage,
        Some(TriageChoice::Separate {
            connection: Some("work".into()),
            model: "vendor/new-model".into(),
            auto_choice: false,
        })
    );
}

/// With no configured triage, nothing overridden resolves to sharing main's
/// client; `r` on the row puts it back there after a pick.
#[test]
fn r_on_a_role_row_clears_the_pick() {
    use crate::inference::SelectionSource;
    let mut form = form();
    assert_eq!(
        form.resolved.as_ref().unwrap().effective.triage.source,
        Some(SelectionSource::SharedMain)
    );
    open_picker(&mut form, Role::Triage);
    type_str(&mut form, "lab");
    press(&mut form, KeyCode::Enter);
    type_str(&mut form, "gpt-5.6-mini");
    press(&mut form, KeyCode::Enter);
    assert!(matches!(form.draft.triage, TriageDraft::Separate(_)));
    form.selected = 4;
    press(&mut form, KeyCode::Char('r'));
    assert_eq!(form.draft.triage, TriageDraft::Inherit);
    assert_eq!(
        form.resolved.as_ref().unwrap().effective.triage.source,
        Some(SelectionSource::SharedMain)
    );
}

/// The worktree toggle is client-only: `⏎` flips it, `r` puts it back, and the
/// choice rides in the creation. Neither gesture previews, because the host
/// resolves no worktree value (docs/worktrees.md).
#[test]
fn the_worktree_toggle_flips_and_rides_in_the_creation() {
    let mut form = form();
    assert!(!form.draft.worktree);
    form.selected = 5;
    assert_eq!(key(&mut form, KeyCode::Enter), Action::Continue);
    assert!(form.draft.worktree);
    // `r` resets it to the shared checkout, with no round trip.
    assert_eq!(key(&mut form, KeyCode::Char('r')), Action::Continue);
    assert!(!form.draft.worktree);
    // Toggled on, the creation carries it; the preview options never do.
    press(&mut form, KeyCode::Enter);
    assert!(form.draft.worktree);
    form.selected = 0;
    let pins = form
        .draft
        .preview_pins(form.resolved.as_ref().expect("a preview landed"));
    assert_eq!(
        key(&mut form, KeyCode::Enter),
        Action::Create {
            options: SessionOptions::default(),
            pins,
            worktree: true,
        }
    );
}

/// Where the host says a worktree cannot start, the row is neither drawn nor
/// reachable, and a draft that had it on loses it; where it says one can, the row is
/// drawn (docs/worktrees.md).
#[test]
fn the_worktree_row_is_absent_where_the_preview_says_it_cannot_start() {
    let rendered = |form: &Form| drawn(form, 12);
    let mut form = form();
    assert!(form.resolved.as_ref().unwrap().worktree);
    assert_eq!(form.rows(), 6);
    assert!(rendered(&form).contains("worktree"));

    form.selected = 5;
    press(&mut form, KeyCode::Enter);
    assert!(form.draft.worktree);

    let mut answer = resolve(&SessionOptions::default());
    answer.worktree = false;
    form.pending = vec![SessionOptions::default()];
    assert_eq!(form.preview_returned(Ok(answer)), Action::Continue);
    assert_eq!(form.rows(), 5);
    assert!(!form.draft.worktree, "the draft's knob is cleared");
    assert_eq!(form.selected, 4, "a cursor on the vanished row moves up");
    assert!(!rendered(&form).contains("worktree"));

    for _ in 0..10 {
        press(&mut form, KeyCode::Down);
    }
    assert_eq!(form.selected, 4, "the cursor cannot reach a sixth row");
    form.selected = 0;
    let pins = form
        .draft
        .preview_pins(form.resolved.as_ref().expect("a preview landed"));
    assert_eq!(
        key(&mut form, KeyCode::Enter),
        Action::Create {
            options: SessionOptions::default(),
            pins,
            worktree: false,
        }
    );
}

/// A reply that arrives after the draft moved on describes a draft nobody is
/// looking at: it is dropped, and the current draft is re-sent.
#[test]
fn a_superseded_preview_is_dropped_and_re_requested() {
    let mut form = form();
    // `r` resets a field, so the cursor has to be on one.
    press(&mut form, KeyCode::Down);
    let sent = match key(&mut form, KeyCode::Char('r')) {
        Action::Preview(options) => options,
        other => panic!("expected a preview request, got {other:?}"),
    };
    // Edit again before answering, then answer the earlier request.
    form.draft.effort = Some("high".into());
    let stale = resolve(&sent);
    match form.preview_returned(Ok(stale)) {
        Action::Preview(options) => assert_eq!(options.effort.as_deref(), Some("high")),
        other => panic!("expected a re-request, got {other:?}"),
    }
}

#[test]
fn a_typed_model_id_is_accepted_and_reset_and_back() {
    let mut form = form();
    open_picker(&mut form, Role::Main);
    type_str(&mut form, "lab");
    press(&mut form, KeyCode::Enter);
    type_str(&mut form, "gpt-5.6-luna");
    press(&mut form, KeyCode::Enter);
    assert_eq!(
        form.draft.role(Role::Main),
        Some(&RoleDraft {
            connection: "lab".into(),
            model: "gpt-5.6-luna".into(),
        })
    );
    form.selected = 1;
    press(&mut form, KeyCode::Char('r'));
    assert_eq!(form.draft.main, None);
}

#[test]
fn failed_creation_preserves_every_edit() {
    let mut form = form();
    // Main → `lab`, with a model id typed into the picker.
    open_picker(&mut form, Role::Main);
    type_str(&mut form, "lab");
    press(&mut form, KeyCode::Enter);
    type_str(&mut form, "gpt-5.6-luna");
    press(&mut form, KeyCode::Down);
    press(&mut form, KeyCode::Enter);
    assert_eq!(form.page, Page::Form);
    let draft = form.draft.clone();
    press(&mut form, KeyCode::Up);
    let Action::Create {
        options,
        pins,
        worktree,
    } = key(&mut form, KeyCode::Enter)
    else {
        panic!("a resolved draft starts creating")
    };
    assert!(form.creating);
    form.creation_failed("the host refused: demo".into());
    assert_eq!(form.draft, draft);
    assert!(!form.creating);
    assert_eq!(form.note.as_deref(), Some("the host refused: demo"));
    // The same draft is still what a retry would send.
    assert_eq!(
        key(&mut form, KeyCode::Enter),
        Action::Create {
            options,
            pins,
            worktree,
        }
    );
}

#[test]
fn paste_is_text_not_form_commands() {
    let mut form = form();
    press(&mut form, KeyCode::Down);
    form.paste("r\n");
    assert_eq!(form.draft.main, None);
    press(&mut form, KeyCode::Enter);
    form.paste("lab/gpt\n");
    // The newline is not a keystroke: the pasted text lands in the query and
    // Enter is still the operator's to press.
    assert!(matches!(&form.page, Page::Picker { query, .. } if query.text() == "lab/gpt"));
    assert_eq!(form.draft.main, None);
}

#[test]
fn render_is_rect_relative_and_survives_small_viewports() {
    let styles = render::Styles {
        text: Style::default(),
        title: Style::default(),
        hint: Style::default(),
        selected: Style::default(),
    };
    let mut form = form();
    for (w, h) in [(80, 15), (40, 9), (1, 1), (0, 0)] {
        let mut origin = Buffer::empty(Rect::new(0, 0, w, h));
        let area = Rect::new(3, 4, w, h);
        let mut shifted = Buffer::empty(area);
        form.render(&mut origin, Rect::new(0, 0, w, h), styles);
        form.render(&mut shifted, area, styles);
        assert_eq!(origin.content, shifted.content);
    }
    form.selected = 4;
    let area = Rect::new(0, 0, 50, 9);
    let mut buf = Buffer::empty(area);
    form.render(&mut buf, area, styles);
    let text: String = buf
        .content
        .iter()
        .map(ratatui::buffer::Cell::symbol)
        .collect();
    assert!(text.contains("triage model"), "{text}");
}

/// `n` does not open the form on its own: it asks the host where a session would
/// be created and what connections exist, and the reply is what opens it.
#[test]
fn opening_the_form_reads_the_host_first() {
    let mut play = Screenplay::new(100, 30);
    play.state.open_sessions();
    play.event(TuiEvent::Sessions(Ok(Vec::new())));
    while play.took_host_cmd().is_some() {}
    play.route_key(KeyCode::Char('n'), KeyModifiers::NONE);
    assert!(matches!(
        play.took_host_cmd(),
        Some(crate::clients::tui::HostCmd::NewSession)
    ));
    assert!(matches!(&play.state.ui_mode, UiMode::Sessions(menu) if menu.form.is_none()));
    play.event(TuiEvent::NewSession(Ok(context())));
    assert!(matches!(&play.state.ui_mode, UiMode::Sessions(menu) if menu.form.is_some()));
    // Opening resolves the untouched draft without an edit.
    assert!(matches!(
        play.took_host_cmd(),
        Some(crate::clients::tui::HostCmd::Preview(_))
    ));
}

/// The form owns Escape and Ctrl-C: neither reaches the attached session's loop,
/// and cancelling returns to the listing rather than quitting.
#[test]
fn embedded_cancel_returns_to_sessions_without_quitting() {
    let mut play = Screenplay::new(100, 30);
    play.state.open_sessions();
    play.event(TuiEvent::Sessions(Ok(Vec::new())));
    while play.took_host_cmd().is_some() {}
    play.route_key(KeyCode::Char('n'), KeyModifiers::NONE);
    play.event(TuiEvent::NewSession(Ok(context())));
    while play.took_host_cmd().is_some() {}
    play.route_key(KeyCode::Down, KeyModifiers::NONE);
    play.route_key(KeyCode::Enter, KeyModifiers::NONE);
    play.route_key(KeyCode::Esc, KeyModifiers::NONE);
    assert!(matches!(&play.state.ui_mode, UiMode::Sessions(menu) if menu.form.is_some()));
    play.route_key(KeyCode::Esc, KeyModifiers::NONE);
    assert!(matches!(&play.state.ui_mode, UiMode::Sessions(menu) if menu.form.is_none()));
    play.route_key(KeyCode::Char('n'), KeyModifiers::NONE);
    play.event(TuiEvent::NewSession(Ok(context())));
    assert!(!play.key_quits(KeyCode::Char('c'), KeyModifiers::CONTROL));
    assert!(matches!(&play.state.ui_mode, UiMode::Sessions(menu) if menu.form.is_none()));
}

/// A paste with the form open over the switcher lands in the form, not in the
/// composer underneath it.
#[test]
fn a_paste_reaches_the_embedded_form_not_the_composer() {
    let mut play = Screenplay::new(100, 30);
    play.state.open_sessions();
    play.event(TuiEvent::Sessions(Ok(Vec::new())));
    while play.took_host_cmd().is_some() {}
    play.route_key(KeyCode::Char('n'), KeyModifiers::NONE);
    play.event(TuiEvent::NewSession(Ok(context())));
    while play.took_host_cmd().is_some() {}
    // Enter on the main-model row opens the model picker and its query.
    play.route_key(KeyCode::Down, KeyModifiers::NONE);
    play.route_key(KeyCode::Enter, KeyModifiers::NONE);
    play.state.handle_paste("gpt");
    assert!(play.state.composer.text().is_empty());
    let UiMode::Sessions(menu) = &play.state.ui_mode else {
        panic!("the switcher closed");
    };
    let form = menu.form.as_ref().expect("the form closed");
    assert!(
        matches!(&form.page, Page::Picker { query, .. } if query.text() == "gpt"),
        "{:?}",
        form.page
    );
}

/// A created session is the one the TUI attaches to next, in the working root
/// the form created it in (docs/inbox.md).
#[test]
fn creation_switches_to_the_new_session() {
    let mut play = Screenplay::new(100, 30);
    play.state.open_sessions();
    play.event(TuiEvent::Sessions(Ok(Vec::new())));
    while play.took_host_cmd().is_some() {}
    play.route_key(KeyCode::Char('n'), KeyModifiers::NONE);
    play.event(TuiEvent::NewSession(Ok(context())));
    assert!(play.event_quits(TuiEvent::Created(Ok("brave-otter".into()))));
    assert_eq!(
        play.state.switch_to,
        Some(crate::clients::tui::Exit::Switch {
            id: "brave-otter".into(),
        })
    );
}

/// A refused creation keeps the form open with its edits and the host's reason,
/// because nothing was minted to reconcile with.
#[test]
fn a_refused_creation_keeps_the_form_open() {
    let mut play = Screenplay::new(100, 30);
    play.state.open_sessions();
    play.event(TuiEvent::Sessions(Ok(Vec::new())));
    while play.took_host_cmd().is_some() {}
    play.route_key(KeyCode::Char('n'), KeyModifiers::NONE);
    play.event(TuiEvent::NewSession(Ok(context())));
    play.event(TuiEvent::Created(Err("model: not configured".into())));
    assert!(matches!(&play.state.ui_mode, UiMode::Sessions(menu) if menu.form.is_some()));
    assert_eq!(play.state.switch_to, None);
}

#[test]
fn embedded_form_snapshots() {
    let mut play = Screenplay::new(100, 30);
    play.state.open_sessions();
    play.event(TuiEvent::Sessions(Ok(Vec::new())));
    while play.took_host_cmd().is_some() {}
    play.route_key(KeyCode::Char('n'), KeyModifiers::NONE);
    assert!(matches!(
        play.took_host_cmd(),
        Some(crate::clients::tui::HostCmd::NewSession)
    ));
    play.event(TuiEvent::NewSession(Ok(context())));
    play.snapshot("session_form_embedded_unresolved");
    let options = match play.took_host_cmd() {
        Some(crate::clients::tui::HostCmd::Preview(options)) => options,
        other => panic!("expected a preview request, got {other:?}"),
    };
    play.event(TuiEvent::Preview(Ok(resolve(&options))));
    play.snapshot("session_form_embedded");
    play.event(TuiEvent::Created(Err(
        "model: connection \"blank\" is unavailable".into(),
    )));
    play.snapshot("session_form_creation_error");
}

/// The form borrows the full-screen theme's styles, each of which carries its own
/// surface's background; lent as-is they painted a band under every gutter, a box
/// under each source label, and a filled blank status row. No cell of the drawn
/// form carries a background: its surface is whatever it is drawn on.
#[test]
fn the_form_paints_no_backgrounds_of_its_own() {
    let theme = crate::clients::tui::theme::InteractiveTheme::from_render_context(
        &crate::clients::tui::render_context::RenderContext::new(),
    );
    let styles = render::Styles::from(&theme);
    let area = Rect::new(0, 0, 80, 15);
    let mut buffer = Buffer::empty(area);
    form().render(&mut buffer, area, styles);
    let painted: Vec<_> = buffer
        .content
        .iter()
        .filter(|cell| cell.bg != ratatui::style::Color::Reset)
        .map(|cell| cell.symbol().to_string())
        .collect();
    assert!(painted.is_empty(), "cells with a background: {painted:?}");
}

fn ctrl(form: &mut Form, c: char) {
    let action = form.handle(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL));
    settle(form, action);
}

#[test]
fn ctrl_n_and_ctrl_p_move_the_form_and_pickers() {
    let mut form = Form::new(context());
    ctrl(&mut form, 'n');
    ctrl(&mut form, 'n');
    assert_eq!(form.selected, 2);
    ctrl(&mut form, 'p');
    assert_eq!(form.selected, 1);
    // Ctrl-r is not the plain-r reset.
    ctrl(&mut form, 'r');
    assert_eq!(form.selected, 1);
    press(&mut form, KeyCode::Enter);
    ctrl(&mut form, 'n');
    assert!(matches!(form.page, Page::Picker { selected: 1, .. }));
    ctrl(&mut form, 'p');
    assert!(matches!(form.page, Page::Picker { selected: 0, .. }));
}

#[test]
fn the_picker_query_takes_the_composer_editing_binds() {
    let mut form = Form::new(context());
    open_picker(&mut form, Role::Main);
    type_str(&mut form, "12345");
    ctrl(&mut form, 'a');
    ctrl(&mut form, 'k');
    assert!(matches!(&form.page, Page::Picker { query, .. } if query.text().is_empty()));
    press(&mut form, KeyCode::Char('7'));
    press(&mut form, KeyCode::Char('8'));
    ctrl(&mut form, 'b');
    ctrl(&mut form, 'd');
    assert!(matches!(&form.page, Page::Picker { query, .. } if query.text() == "7"));
}

/// "Same as main" is an explicit override, distinct from leaving triage
/// untouched: the former sends the shared mode and is never a pin, while the
/// latter is omitted and pinned as the shared outcome the preview showed.
#[test]
fn same_as_main_is_an_explicit_override_distinct_from_omission() {
    let mut form = form();
    assert_eq!(form.draft.to_options().triage, None);
    assert_eq!(
        form.draft
            .preview_pins(form.resolved.as_ref().unwrap())
            .and_then(|pins| pins.triage),
        Some(crate::inference::TriagePin::Shared)
    );

    open_picker(&mut form, Role::Triage);
    // The triage root's first row is the explicit shared choice.
    press(&mut form, KeyCode::Enter);
    assert_eq!(form.draft.triage, TriageDraft::Shared);
    assert_eq!(form.draft.to_options().triage, Some(TriageChoice::Shared));
    // It is a request, not a pin; the untouched main still is one.
    let pins = form
        .draft
        .preview_pins(form.resolved.as_ref().expect("a preview landed"));
    assert!(pins.as_ref().is_none_or(|pins| pins.triage.is_none()));
    assert!(pins.as_ref().and_then(|pins| pins.main.as_ref()).is_some());

    // `r` returns the row to omission, so the two states remain distinct.
    form.selected = 4;
    press(&mut form, KeyCode::Char('r'));
    assert_eq!(form.draft.triage, TriageDraft::Inherit);
}

/// Editing main refreshes the untouched suggestions without rewriting the
/// edit, and the launch pins the refreshed values rather than re-resolving.
#[test]
fn a_main_edit_refreshes_untouched_pins_and_keeps_the_edit() {
    let mut form = form();
    open_picker(&mut form, Role::Main);
    type_str(&mut form, "lab");
    press(&mut form, KeyCode::Enter);
    press(&mut form, KeyCode::Down);
    let Action::Preview(request) = key(&mut form, KeyCode::Enter) else {
        panic!("committing a main pick previews");
    };
    let edited = form.draft.main.clone().expect("the pick is in the draft");
    assert_eq!(
        request.connection.as_deref(),
        Some(edited.connection.as_str())
    );
    assert_eq!(request.model.as_deref(), Some(edited.model.as_str()));

    // The reply for the edited draft: main is the request, the untouched
    // spotter and triage refresh around it.
    let refreshed = ResolvedOptions {
        effective: EffectiveOptions {
            main: Effective {
                value: Some(ModelSelection {
                    connection: edited.connection.clone(),
                    provider: Provider::OpenAI,
                    model: edited.model.clone(),
                }),
                source: Some(SelectionSource::Request),
            },
            spotter: Effective {
                value: Some(ModelSelection {
                    connection: "lab".into(),
                    provider: Provider::OpenAI,
                    model: "gpt-5.6-mini".into(),
                }),
                source: Some(SelectionSource::MainProvider),
            },
            triage: Effective {
                value: Some(EffectiveTriage::Shared),
                source: Some(SelectionSource::SharedMain),
            },
            effort: Effective {
                value: None,
                source: Some(SelectionSource::ProviderDefault),
            },
        },
        issues: Vec::new(),
        worktree: true,
        cwd: None,
    };
    assert_eq!(form.preview_returned(Ok(refreshed)), Action::Continue);

    // The reply never rewrites the draft; the untouched suggestion did move.
    assert_eq!(form.draft.main.as_ref(), Some(&edited));
    assert_eq!(
        form.resolved
            .as_ref()
            .unwrap()
            .effective
            .spotter
            .value
            .as_ref()
            .map(|selection| selection.model.as_str()),
        Some("gpt-5.6-mini")
    );

    form.selected = 0;
    let Action::Create { options, pins, .. } = key(&mut form, KeyCode::Enter) else {
        panic!("the edited draft starts creating")
    };
    assert_eq!(options.connection.as_deref(), Some("lab"));
    assert_eq!(options.model.as_deref(), Some(edited.model.as_str()));
    let pins = pins.expect("the untouched roles are pinned");
    assert!(pins.main.is_none(), "an edited main is not a pin");
    assert_eq!(
        pins.spotter
            .as_ref()
            .map(|pin| (pin.connection.as_str(), pin.model.as_str())),
        Some(("lab", "gpt-5.6-mini"))
    );
    assert_eq!(pins.triage, Some(crate::inference::TriagePin::Shared));
}

/// A launch is refused while a preview is outstanding, and a reply for an older
/// draft cannot become the snapshot the launch pins.
#[test]
fn a_pending_preview_refuses_start_and_a_stale_reply_is_not_pinned() {
    let mut form = form();
    form.selected = 1;
    let Action::Preview(_sent) = key(&mut form, KeyCode::Char('r')) else {
        panic!("resetting a field previews");
    };
    form.selected = 0;
    assert_eq!(key(&mut form, KeyCode::Enter), Action::Continue);
    assert_eq!(
        form.note.as_deref(),
        Some("waiting for the host to resolve this draft…")
    );

    // The draft moves on before the reset's reply lands. The reply describes
    // the older draft, so the current draft is re-requested instead.
    form.draft.effort = Some("high".into());
    let stale = resolve(&SessionOptions::default());
    match form.preview_returned(Ok(stale)) {
        Action::Preview(options) => assert_eq!(options.effort.as_deref(), Some("high")),
        other => panic!("expected a re-request, got {other:?}"),
    }
    // Still refused: the outstanding reply is the current draft's.
    assert_eq!(key(&mut form, KeyCode::Enter), Action::Continue);

    // Its answer is what a launch then sends.
    let current = resolve(&SessionOptions {
        effort: Some("high".into()),
        ..SessionOptions::default()
    });
    assert_eq!(form.preview_returned(Ok(current)), Action::Continue);
    let Action::Create { options, .. } = key(&mut form, KeyCode::Enter) else {
        panic!("the resolved draft starts creating")
    };
    assert_eq!(options.effort.as_deref(), Some("high"));
}

/// The container's launch command carries the pins the preview showed, so the
/// host does not resolve a fresh (possibly changed) history at creation.
#[test]
fn the_launch_command_carries_the_pins_the_preview_showed() {
    let mut play = Screenplay::new(100, 30);
    play.state.open_sessions();
    play.event(TuiEvent::Sessions(Ok(Vec::new())));
    while play.took_host_cmd().is_some() {}
    play.route_key(KeyCode::Char('n'), KeyModifiers::NONE);
    assert!(matches!(
        play.took_host_cmd(),
        Some(crate::clients::tui::HostCmd::NewSession)
    ));
    play.event(TuiEvent::NewSession(Ok(context())));
    let options = match play.took_host_cmd() {
        Some(crate::clients::tui::HostCmd::Preview(options)) => options,
        other => panic!("expected a preview request, got {other:?}"),
    };
    play.event(TuiEvent::Preview(Ok(resolve(&options))));
    play.route_key(KeyCode::Enter, KeyModifiers::NONE);
    match play.took_host_cmd() {
        Some(crate::clients::tui::HostCmd::Create {
            options,
            pins,
            worktree,
        }) => {
            assert_eq!(options, SessionOptions::default());
            assert!(!worktree);
            let pins = pins.expect("the untouched roles are pinned");
            assert_eq!(
                pins.main
                    .as_ref()
                    .map(|pin| (pin.connection.as_str(), pin.model.as_str())),
                Some(("work", "claude-sonnet-4-5"))
            );
            assert_eq!(pins.triage, Some(crate::inference::TriagePin::Shared));
        }
        other => panic!("expected a creation, got {other:?}"),
    }
}
