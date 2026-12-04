//! `/turns` and `/approvals`: submitting a user turn, recalling one, and resolving the
//! approval gate (docs/control-api.md, docs/permissions.md).

use super::*;
use crate::host::Host;
use crate::protocol::answers::{StatusBody, StatusWord};
use crate::protocol::turns::{
    Landing, QueuedTurn, TurnAccepted, UNKNOWN_PARTICIPANT, WithdrawnTurns,
};
use crate::record::log::{ReferenceAccess, ReferenceTargetKind};
use crate::routes::host_http::host_of;
use crate::session::Decider;
use crate::session::Session;
use crate::session::named_turns::{MountSender, NotDelivered};

/// Enqueue a user turn (also seeds turn 1). 202 — watch the stream for the
/// response; submission is decoupled from inference. A session still starting queues
/// it, and it is the first turn the session runs (`starting.rs`).
///
/// A turn answers a pending `ask` only by naming it. An unnamed send is either refused
/// or left as a verified mount's inbox note; the ask stays pending (docs/control-api.md).
pub(super) async fn submit_turn(mut conn: Conn) -> Conn {
    let shared = shared_of(&conn);
    let starting = starting_of(&conn);
    if shared.is_none() && starting.is_none() {
        return missing_state(conn);
    }
    let wait = wants_wait(conn.querystring());
    let body = conn.request_body_string().await.unwrap_or_default();
    let mut parsed = match parse_turn(&body) {
        Ok(parsed) => parsed,
        Err(message) => return fail(conn, ErrorCode::BadRequest, message),
    };
    let host = host_of(&conn);
    let sender = match resolve_mount_sender(
        shared.as_deref(),
        host.as_deref(),
        parsed.participant.as_deref(),
    ) {
        Ok(sender) => sender,
        Err(body) => return respond(conn, &body),
    };
    let submission_id = parsed
        .submission_id
        .take()
        .unwrap_or_else(mint_submission_id);
    let landing = match (shared, starting) {
        (Some(shared), _) => {
            // Both spellings normalize here, into one submitted document: the
            // legacy form resolves its uploads and attaches them after the
            // prose; the structured form validates in full before anything
            // queues (docs/control-api.md).
            let landing = match submit_to_session(
                &shared,
                host.as_deref(),
                parsed,
                &submission_id,
                sender.as_ref(),
            )
            .await
            {
                Ok(landing) => landing,
                Err(body) => return respond(conn, &body),
            };
            // `?wait`: hold the connection until the turn reaches a gate or completes,
            // then answer with the resulting state — "act → read state" in one
            // round-trip (docs/permissions.md). A note waits on nothing: no turn was
            // submitted, so it answers at once.
            if wait && !matches!(landing, Landing::Noted) {
                return settle_and_state(&shared, conn).await;
            }
            landing
        }
        (None, Some(starting)) => {
            let ParsedTurn {
                form,
                source,
                attachments,
                answers,
                ..
            } = parsed;
            // The attachment store is the session's, and exists once it has started;
            // both spellings refuse to attach before that.
            if names_an_upload(&form, &attachments) {
                let refusal = starting.refusal();
                return fail(conn, ErrorCode::Starting, refusal);
            }
            // A starting session has asked nothing, so a named question is not pending.
            if let Some(reference) = answers {
                let message = format!(
                    "not delivered: {} is still starting and has asked nothing; {reference} \
                     does not identify a question it is waiting on",
                    starting.id()
                );
                return respond(
                    conn,
                    &ErrorBody::new(ErrorCode::NotDelivered, message).with_detail(Value::Null),
                );
            }
            let turn = match submitted_turn(
                None,
                host.as_deref(),
                form,
                &attachments,
                &submission_id,
                source.as_deref(),
            )
            .await
            {
                Ok(turn) => turn,
                Err(message) => return fail(conn, ErrorCode::BadRequest, message),
            };
            if let Err(refusal) = starting.submit(turn) {
                return fail(conn, ErrorCode::Starting, refusal);
            }
            if wait {
                return settle_starting(&starting, conn).await;
            }
            Landing::Queued
        }
        (None, None) => return missing_state(conn),
    };
    // The id is informational here: the turn's effects — including the `User` entry
    // carrying this id — can arrive on the stream before this body resolves, so
    // clients must not sequence state on it (docs/control-api.md).
    views::answer(
        conn,
        202,
        TurnAccepted {
            status: StatusWord::Accepted,
            submission_id,
            delivery: landing,
        },
    )
}

/// The body's spelling, normalized at the gate: the legacy prose form, or the
/// structured document form (docs/control-api.md). `parse_turn` guarantees one
/// of the two and nothing else.
enum TurnForm {
    Legacy {
        text: String,
    },
    Structured {
        content: Vec<UserSegment>,
        references: BTreeMap<String, SubmittedReference>,
    },
}

/// A parsed `POST /turns` body: the spelling it normalized to, plus the
/// metadata every spelling carries (docs/control-api.md). Gate-internal —
/// [`TurnBody`] is the wire shape, this is what the gate works with.
struct ParsedTurn {
    form: TurnForm,
    submission_id: Option<String>,
    source: Option<String>,
    attachments: Vec<String>,
    answers: Option<String>,
    participant: Option<String>,
}

/// Parse a `POST /turns` body and check what a body alone can be refused for —
/// including which spelling it is: the legacy `text` (with optional
/// `attachments`), or the structured `content` with `references` — never both,
/// never neither — and a structured turn may not also carry `attachments`
/// (docs/control-api.md).
fn parse_turn(body: &str) -> Result<ParsedTurn, String> {
    let turn =
        serde_json::from_str::<TurnBody>(body).map_err(|e| format!("bad /turns body: {e}"))?;
    let TurnBody {
        text,
        content,
        references,
        submission_id,
        source,
        attachments,
        answers,
        participant,
    } = turn;
    let form =
        match (text, content, references) {
            (Some(text), None, None) => TurnForm::Legacy { text },
            (None, Some(content), Some(references)) => TurnForm::Structured {
                content,
                references,
            },
            (None, None, None) => return Err("the turn carries no text".to_string()),
            _ => return Err(
                "submit either `text` (with optional `attachments`) or `content` together with \
                 `references`, not both"
                    .to_string(),
            ),
        };
    // A structured turn names its uploads as `references`; a separate list
    // would be a second, unchecked spelling of the same thing, so it is
    // refused rather than ignored.
    if matches!(&form, TurnForm::Structured { .. }) && !attachments.is_empty() {
        return Err(
            "a structured turn carries its attachments as `content` occurrences with \
             `references` definitions, not a separate `attachments` list"
                .to_string(),
        );
    }
    if submission_id
        .as_ref()
        .is_some_and(|id| id.len() > SUBMISSION_ID_MAX || id.is_empty())
    {
        return Err(format!("submission_id must be 1–{SUBMISSION_ID_MAX} bytes"));
    }
    // The kickoff's source is the harness's alone: the clients leave a turn carrying
    // it out of the transcript, so a client claiming it would be submitting a turn the
    // operator never sees (docs/context.md).
    if source.as_deref() == Some(crate::record::names::sources::KICKOFF_SOURCE) {
        return Err(format!(
            "source `{}` is reserved for the harness's first turn",
            crate::record::names::sources::KICKOFF_SOURCE
        ));
    }
    // Likewise a hand-off brief's: the clients render it as the predecessor's brief,
    // which only `hand_off` writes (docs/tools.md).
    if source
        .as_deref()
        .and_then(crate::record::names::sources::handoff_predecessor)
        .is_some()
    {
        return Err("a `handoff[…]` source is reserved for a hand-off brief".to_string());
    }
    Ok(ParsedTurn {
        form,
        submission_id,
        source,
        attachments,
        answers,
        participant,
    })
}

fn not_delivered(session: Option<&Session>, message: String) -> ErrorBody {
    let detail = session.map_or(Value::Null, |session| session.topic_json(Topic::Ask));
    ErrorBody::new(ErrorCode::NotDelivered, message).with_detail(detail)
}

/// [`not_delivered`] with a machine-readable `reason` merged into `detail`, for the one
/// refusal a client may recover from without a person (docs/control-api.md). The ask
/// detail is kept: when a question is pending it stays in the same object beside the
/// reason, so a client reading `detail` for the ask still finds it.
fn not_delivered_reasoned(session: Option<&Session>, message: String, reason: &str) -> ErrorBody {
    let detail = session.map_or(Value::Null, |session| session.topic_json(Topic::Ask));
    let detail = match detail {
        Value::Object(mut map) => {
            map.insert("reason".to_string(), Value::String(reason.to_string()));
            Value::Object(map)
        }
        // No ask to carry (the ask topic is an object or null); the reason is the detail.
        _ => serde_json::json!({ "reason": reason }),
    };
    ErrorBody::new(ErrorCode::NotDelivered, message).with_detail(detail)
}

/// Why a carried participant credential was refused before delivery. Only
/// [`UnknownParticipant`](Self::UnknownParticipant) is the host registry's definitive
/// refusal of a stale credential — the one a mount may recover from by registering
/// again. A server with no registry to consult cannot make that claim, so its refusal
/// is not marked (docs/control-api.md).
enum MountSenderError {
    /// The body carries a credential and this server has no registry to resolve it.
    NoRegistry(String),
    /// The host's registry does not hold the credential: unknown or expired.
    UnknownParticipant(String),
}

/// The proven sender of a mount's eligible send (docs/tools.md): the public address
/// the host derived from the private participant credential the body carries. `None`
/// when the body carries no credential — an unproven sender takes the ordinary turn
/// path. An error when the body carries a credential: with a host, one the host's
/// registry does not hold; with no host, there is no registry to verify it against.
/// Either way the send fails closed — refused before any delivery rather than
/// downgraded to unproven.
fn mount_sender(
    host: Option<&Host>,
    participant: Option<&str>,
) -> Result<Option<MountSender>, MountSenderError> {
    let Some(participant) = participant else {
        return Ok(None);
    };
    let Some(host) = host else {
        // A carried credential must be one the server can vouch for; with no registry
        // to resolve it against, the claim cannot be verified, so it fails closed.
        return Err(MountSenderError::NoRegistry(
            "not delivered: this send carries a room participant credential, and this \
             server has no room registry to verify it against; submit through the host \
             channel"
                .to_string(),
        ));
    };
    host.participant_address(participant)
        .map(|address| Some(MountSender { address }))
        .map_err(|_| {
            MountSenderError::UnknownParticipant(
                "not delivered: this mount's room participant is unknown or has expired"
                    .to_string(),
            )
        })
}

/// Resolve the turn's carried credential into its proven sender, or the
/// `not_delivered` body to answer with: the registry's marked refusal when it does not
/// hold the credential, the plain one otherwise (docs/control-api.md).
fn resolve_mount_sender(
    session: Option<&Session>,
    host: Option<&Host>,
    participant: Option<&str>,
) -> Result<Option<MountSender>, ErrorBody> {
    match mount_sender(host, participant) {
        Ok(sender) => Ok(sender),
        Err(MountSenderError::UnknownParticipant(message)) => Err(not_delivered_reasoned(
            session,
            message,
            UNKNOWN_PARTICIPANT,
        )),
        Err(MountSenderError::NoRegistry(message)) => Err(not_delivered(session, message)),
    }
}

/// Describe each named upload as the turn will carry it. Described at submission rather than when
/// the loop dequeues the turn, so a refusal reaches the client that sent it.
fn resolve_attachments(
    shared: &Session,
    names: &[String],
) -> Result<Vec<crate::record::log::attachment::Arrival>, String> {
    if names.is_empty() {
        return Ok(Vec::new());
    }
    let store = shared
        .composer_store()
        .ok_or("this session has no attachment store")?;
    names
        .iter()
        .map(|name| {
            store
                .arrival(name)
                .map_err(|e| format!("attachment `{name}`: {e}"))
        })
        .collect()
}

/// Normalize either body spelling into the turn it submits (docs/control-api.md):
/// the legacy form resolves its uploads against the session, the structured form
/// validates in full. `session` is `None` for a session still starting, which has
/// no store to resolve against — and cannot reach here with attachments, since
/// that route refuses them first.
async fn submitted_turn(
    session: Option<&Session>,
    host: Option<&Host>,
    form: TurnForm,
    attachments: &[String],
    submission_id: &str,
    source: Option<&str>,
) -> Result<SubmittedTurn, String> {
    match form {
        TurnForm::Legacy { text } => {
            let arrivals = match session {
                Some(session) => resolve_attachments(session, attachments)?,
                None if attachments.is_empty() => Vec::new(),
                None => return Err("attachments need a started session".to_string()),
            };
            Ok(SubmittedTurn::new(text, submission_id)
                .sourced(source.map(str::to_string))
                .with_attachments(arrivals))
        }
        TurnForm::Structured {
            content,
            references,
        } => {
            let document = validate_document(session, host, content, references).await?;
            Ok(SubmittedTurn::structured(document, submission_id)
                .sourced(source.map(str::to_string)))
        }
    }
}

/// Submit to a session that has started: the document validates in full before
/// anything queues (docs/control-api.md), then the turn is queued by name
/// (`named_turns.rs`). An error is the body sent to the client, so the caller keeps
/// the connection.
async fn submit_to_session(
    session: &Session,
    host: Option<&Host>,
    parsed: ParsedTurn,
    submission_id: &str,
    sender: Option<&MountSender>,
) -> Result<Landing, ErrorBody> {
    let ParsedTurn {
        form,
        source,
        attachments,
        answers,
        ..
    } = parsed;
    let source = source.as_deref();
    let turn = match submitted_turn(
        Some(session),
        host,
        form,
        &attachments,
        submission_id,
        source,
    )
    .await
    {
        Ok(turn) => turn,
        Err(message) => return Err(ErrorBody::new(ErrorCode::BadRequest, message)),
    };
    session
        .submit_named_turn(turn, answers.as_deref(), sender)
        .map_err(|refusal| {
            let id = session.identity().map(|identity| identity.id);
            let message = refusal.message(id.as_deref().unwrap_or("the session"), source);
            match refusal {
                // The log refused the note's append: an internal failure, not a refusal
                // the sender can act on beyond retrying.
                NotDelivered::NotRecorded { .. } => ErrorBody::new(ErrorCode::Internal, message),
                _ => not_delivered(Some(session), message),
            }
        })
}

/// Whether either spelling names an upload: the legacy `attachments` list, or a
/// structured reference whose target is an attachment.
fn names_an_upload(form: &TurnForm, attachments: &[String]) -> bool {
    match form {
        TurnForm::Legacy { .. } => !attachments.is_empty(),
        TurnForm::Structured { references, .. } => references
            .values()
            .any(|reference| matches!(reference.target, SubmittedTarget::Attachment { .. })),
    }
}

/// A filesystem definition's structural checks (docs/control-api.md): an access that requests
/// read or write, an absolute path in normal form, and a target the filesystem reports as an
/// existing entry of the claimed kind. No session is needed, so a turn submitted to a starting
/// session validates here too; nothing is authorized here — that is decided when the turn is
/// admitted (docs/permissions.md). The access stored is the one submitted; normalization (write
/// implies read) happens when the grant is computed.
async fn validate_filesystem(
    label: String,
    original: String,
    path: String,
    kind: ReferenceTargetKind,
    access: ReferenceAccess,
) -> Result<ReferenceDefinition, String> {
    if access.normalized().is_none() {
        return Err(format!(
            "filesystem reference `{original}`: no access requested — a reference grants read, \
             and optionally write, so it must ask for at least one"
        ));
    }
    let target = std::path::Path::new(&path);
    if !target.is_absolute() {
        return Err(format!(
            "filesystem reference `{original}`: `{path}` is not an absolute path"
        ));
    }
    // Refused, not collapsed: the stored path is what the reference means, and a spelling with
    // `..` in it would name a different target from the one the policy sees. Symlinks are
    // deliberately not resolved — the path is kept as submitted and the classifier judges it as
    // written.
    if crate::config::policy::lexical_normalize(target) != target {
        return Err(format!(
            "filesystem reference `{original}`: `{path}` is not in normal form — send an absolute \
             path with no `.` or `..` segments"
        ));
    }
    // A target with no filesystem entry is a submission error, not something to grant and
    // discover later. Metadata follows symlinks, matching the spelling kept, and reports
    // existence and kind only — whether the session can read the contents is the grant's
    // question, not the gate's. The call is a filesystem round trip, so it runs on the blocking
    // pool rather than on a runtime thread.
    let stat = std::path::PathBuf::from(&path);
    let metadata = tokio::task::spawn_blocking(move || std::fs::metadata(&stat))
        .await
        .map_err(|e| {
            format!(
                "filesystem reference `{original}`: the check on `{path}` did not complete: {e}"
            )
        })?
        .map_err(|e| {
            format!("filesystem reference `{original}`: `{path}` cannot be inspected: {e}")
        })?;
    match kind {
        ReferenceTargetKind::File if !metadata.is_file() => {
            return Err(format!(
                "filesystem reference `{original}`: `{path}` is not a file"
            ));
        }
        ReferenceTargetKind::Directory if !metadata.is_dir() => {
            return Err(format!(
                "filesystem reference `{original}`: `{path}` is not a directory"
            ));
        }
        _ => {}
    }
    Ok(ReferenceDefinition::filesystem(
        label, original, path, kind, access,
    ))
}

/// Validate a structured submission and resolve it into the stored document
/// (docs/control-api.md): ids checked and preserved verbatim — never renamed —
/// every occurrence resolved to a definition, no unused definitions (a
/// definition with no occurrence still defines a target the model would not
/// read), attachment definitions used exactly once
/// and resolved against the session's store, agent identities confirmed
/// against the host's live registry, and a filesystem target checked for form — absolute,
/// in normal form, an entry the filesystem reports of the claimed kind — with its access
/// checked to request read or write. A filesystem reference grants nothing here: it
/// authorizes at admission, and that is where the access is normalized (docs/permissions.md).
async fn validate_document(
    session: Option<&Session>,
    host: Option<&Host>,
    content: Vec<UserSegment>,
    references: BTreeMap<String, SubmittedReference>,
) -> Result<UserContent, String> {
    for id in references.keys() {
        if id.is_empty()
            || id.len() > REFERENCE_ID_MAX
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
        {
            return Err(format!(
                "reference id `{id}` must be 1–{REFERENCE_ID_MAX} bytes of ASCII letters, \
                 digits, `.`, `-` or `_`"
            ));
        }
        if references[id].label.is_empty() || references[id].label.len() > REFERENCE_LABEL_MAX {
            return Err(format!(
                "reference `{id}` label must be 1–{REFERENCE_LABEL_MAX} bytes"
            ));
        }
    }
    // Every occurrence resolves, and the count per id feeds the exactly-once
    // rule for attachments.
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for segment in &content {
        if let UserSegment::Reference(id) = segment {
            if !references.contains_key(id) {
                return Err(format!("reference `{id}` is used but not defined"));
            }
            *counts.entry(id.as_str()).or_default() += 1;
        }
    }
    let mut stored = BTreeMap::new();
    // The same store name under two ids would post the upload twice, so the
    // exactly-once rule spans definitions, not just one id's occurrences.
    let mut attachment_names: BTreeMap<String, String> = BTreeMap::new();
    for (id, reference) in references {
        let count = counts.get(id.as_str()).copied().unwrap_or(0);
        if count == 0 {
            return Err(format!("reference `{id}` is defined but never used"));
        }
        let definition = match reference.target {
            SubmittedTarget::Filesystem {
                original,
                path,
                target,
                access,
            } => validate_filesystem(reference.label, original, path, target, access).await?,
            SubmittedTarget::Attachment { name } => {
                if count > 1 {
                    return Err(format!(
                        "attachment `{name}` is referenced {count} times; each upload is \
                         referenced exactly once"
                    ));
                }
                if let Some(first) = attachment_names.get(name.as_str()) {
                    return Err(format!(
                        "attachment `{name}` is defined as both `{first}` and `{id}`; each \
                         upload is referenced exactly once"
                    ));
                }
                attachment_names.insert(name.clone(), id.clone());
                let store = session
                    .and_then(Session::composer_store)
                    .ok_or("this session has no attachment store")?;
                let arrival = store
                    .arrival(&name)
                    .map_err(|e| format!("attachment `{name}`: {e}"))?;
                ReferenceDefinition::attachment(arrival)
            }
            SubmittedTarget::Agent { session: agent } => {
                let known = host.is_some_and(|host| host.listed(&agent).is_some());
                if !known {
                    return Err(match host {
                        Some(_) => format!("unknown agent session `{agent}` on this host"),
                        None => "agent references need the host registry; submit through the host \
                             channel"
                            .to_string(),
                    });
                }
                ReferenceDefinition::agent(reference.label, agent)
            }
        };
        stored.insert(id, definition);
    }
    Ok(UserContent {
        content,
        references: stored,
    })
}

/// Withdraw the pending-queue suffix beginning at this submission id — recall
/// (docs/control-api.md). Always 200: the loop may have dequeued the turn already,
/// and "popped nothing" is a race outcome the client renders, not an error. The
/// response is authoritative — a client splices only what came back.
pub(super) async fn withdraw_turns(conn: Conn) -> Conn {
    let shared = shared_of(&conn);
    let starting = starting_of(&conn);
    let Some(id) = conn.param("submission_id").map(str::to_string) else {
        return fail(conn, ErrorCode::BadRequest, "missing submission id");
    };
    let popped = match (shared, starting) {
        (Some(shared), _) => shared.withdraw_turns(&id),
        (None, Some(starting)) => starting.withdraw(&id),
        (None, None) => return missing_state(conn),
    };
    let withdrawn: Vec<QueuedTurn> = popped.iter().map(QueuedTurn::from).collect();
    views::answer(conn, 200, WithdrawnTurns { withdrawn })
}

/// Resolve the pending approval gate, addressed by the call awaiting it. A
/// `PUT` with the id as a real precondition: the decision applies only to
/// the gate the client is looking at.
pub(super) async fn resolve_approval(mut conn: Conn) -> Conn {
    let Some(shared) = shared_of(&conn) else {
        return missing_state(conn);
    };
    let id = CallId(conn.param("call_id").unwrap_or_default().to_string());
    let wait = wants_wait(conn.querystring());
    let body = conn.request_body_string().await.unwrap_or_default();
    let decision = match serde_json::from_str::<DecisionBody>(&body) {
        Ok(d) => d,
        Err(e) => {
            return fail(
                conn,
                ErrorCode::BadRequest,
                format!("bad decision body: {e}"),
            );
        }
    };
    let approval = match decision.decision.as_str() {
        "approve" => Approval::Approve,
        "abort" => Approval::Abort,
        "redirect" => Approval::Redirect(decision.message.unwrap_or_default()),
        "config_edit" => match decision.change {
            Some(change) => Approval::ConfigEdit {
                change,
                note: decision.note.unwrap_or_default(),
            },
            None => {
                return fail(
                    conn,
                    ErrorCode::BadRequest,
                    "config_edit decision requires a change",
                );
            }
        },
        // Well-formed JSON naming a decision this daemon doesn't implement: the
        // client is version-skewed rather than buggy, which is the distinction
        // `InvalidDecision` exists to carry (errors.rs).
        other => {
            return fail(
                conn,
                ErrorCode::InvalidDecision,
                format!("unknown decision: {other}"),
            );
        }
    };
    let decider = Decider::default()
        .with_source(decision.source)
        .with_note_submission(decision.note_submission);
    if shared.resolve_approval(&id, approval, decider) {
        // `?wait`: hold until the turn reaches its *next* gate or completes — so a
        // multi-gate turn is driven as a clean "approve → read state" loop.
        if wait {
            settle_and_state(&shared, conn).await
        } else {
            views::answer(conn, 200, StatusBody::new(StatusWord::Resolved))
        }
    } else {
        // The precondition failed: that id is not the pending gate — already
        // resolved, or the loop moved on. 409 with the *current* gate as
        // corrective detail (`null` = none pending), so a client re-renders
        // without a second round-trip — an unqualified 404 could not tell
        // "that gate moved" from "there is no such call".
        respond(
            conn,
            &ErrorBody::new(
                ErrorCode::GateMoved,
                "that call is not the pending approval gate",
            )
            .with_detail(shared.topic_json(Topic::Gate)),
        )
    }
}

/// Escalate the pending approval gate to the operator (docs/permissions.md): the call
/// stays held, and the gate topic, the status and a push say who escalated it and the
/// note. The route is an operator client's, so the escalation goes to the operator. The
/// id is a precondition, as on `PUT /approvals/:call_id`.
pub(super) async fn escalate_approval(mut conn: Conn) -> Conn {
    let Some(shared) = shared_of(&conn) else {
        return missing_state(conn);
    };
    let id = CallId(conn.param("call_id").unwrap_or_default().to_string());
    let body = conn.request_body_string().await.unwrap_or_default();
    let body = match serde_json::from_str::<EscalationBody>(&body) {
        Ok(body) => body,
        Err(e) => {
            return fail(
                conn,
                ErrorCode::BadRequest,
                format!("bad escalation body: {e}"),
            );
        }
    };
    let note = body.note.filter(|note| !note.trim().is_empty());
    if shared.escalate(&id, body.source, None, note) {
        views::answer(conn, 200, StatusBody::new(StatusWord::Escalated))
    } else {
        respond(
            conn,
            &ErrorBody::new(
                ErrorCode::GateMoved,
                "that call is not the pending approval gate",
            )
            .with_detail(shared.topic_json(Topic::Gate)),
        )
    }
}
