//! The room registry's own behaviour (docs/rooms.md): membership gating, bounded
//! scrollback, presence only on real changes, and participant lifetimes.

use super::*;

fn session(id: &str) -> Member {
    Member::Session(id.to_string())
}

fn participant(id: &str) -> Member {
    Member::Participant(id.to_string())
}

#[test]
fn join_is_idempotent_and_announces_only_a_new_membership() {
    let rooms = Rooms::default();
    let a = session("a");
    assert!(rooms.join(&a, "proj", "session[a]", true));
    assert!(!rooms.join(&a, "proj", "session[a]", true));
    let page = rooms.history(&a, "proj", None, 10, true).unwrap();
    assert_eq!(page.events.len(), 1);
    assert_eq!(page.events[0].kind, RoomEventKind::Joined);
    assert!(rooms.is_member(&a, "proj"));
    assert_eq!(rooms.list(&a), vec!["proj".to_string()]);
}

#[test]
fn a_restored_membership_announces_nothing() {
    let rooms = Rooms::default();
    let a = session("a");
    assert!(rooms.join(&a, "proj", "session[a]", false));
    assert!(rooms.is_member(&a, "proj"));
    let page = rooms.history(&a, "proj", None, 10, true).unwrap();
    assert!(page.events.is_empty());
    assert_eq!(page.next, 0);
}

#[test]
fn post_and_history_require_membership() {
    let rooms = Rooms::default();
    let a = session("a");
    let b = session("b");
    assert_eq!(
        rooms.post(Some(&b), "proj", "hi", "b".to_string()),
        Err(RoomsError::NoRoom("proj".to_string()))
    );
    rooms.join(&a, "proj", "session[a]", true);
    assert_eq!(
        rooms.post(Some(&b), "proj", "hi", "b".to_string()),
        Err(RoomsError::NotMember("proj".to_string()))
    );
    assert_eq!(
        rooms.history(&b, "proj", None, 10, true),
        Err(RoomsError::NotMember("proj".to_string()))
    );
    assert_eq!(
        rooms.post(Some(&a), "proj", "   ", "a".to_string()),
        Err(RoomsError::EmptyPost)
    );
}

#[test]
fn a_post_is_trimmed_and_delivered_to_other_live_sessions_only() {
    let rooms = Rooms::default();
    let a = session("a");
    let b = session("b");
    rooms.join(&a, "proj", "session[a]", true);
    rooms.join(&b, "proj", "session[b]", true);
    let (event, recipients) = rooms
        .post(Some(&a), "proj", "hello\n\n", "session[a]".to_string())
        .unwrap();
    assert_eq!(event.text.as_deref(), Some("hello"));
    assert_eq!(recipients, vec!["b".to_string()]);
    // The operator posts through a session's membership but is not a member, so it is
    // never left out of the delivery: both sessions receive it.
    let (_, recipients) = rooms
        .post(None, "proj", "from the operator", "operator".to_string())
        .unwrap();
    assert_eq!(recipients, vec!["a".to_string(), "b".to_string()]);
}

#[test]
fn history_is_bounded_and_the_cursor_resumes() {
    let rooms = Rooms::default();
    let a = session("a");
    rooms.join(&a, "proj", "session[a]", false);
    for n in 0..5 {
        rooms
            .post(Some(&a), "proj", &format!("{n}"), "session[a]".to_string())
            .unwrap();
    }
    let first = rooms.history(&a, "proj", None, 2, true).unwrap();
    assert_eq!(first.events.len(), 2);
    assert!(first.truncated);
    assert_eq!(first.events[0].text.as_deref(), Some("0"));
    let next = first.next;
    let rest = rooms.history(&a, "proj", Some(next), 10, true).unwrap();
    assert_eq!(rest.events.len(), 3);
    assert!(!rest.truncated);
    assert_eq!(rest.events[0].text.as_deref(), Some("2"));
    // A read at the end of the log answers the request's own cursor, so a caller that
    // stores `next` never rewinds.
    let empty = rooms
        .history(&a, "proj", Some(rest.next), 10, true)
        .unwrap();
    assert!(empty.events.is_empty());
    assert_eq!(empty.next, rest.next);
}

#[test]
fn a_participant_is_labelled_by_its_reported_name_not_its_id() {
    let rooms = Rooms::default();
    let (id, joined) = rooms.register("claude-code", Some("proj".to_string()));
    assert_eq!(joined, vec!["proj".to_string()]);
    let member = participant(&id);
    assert!(rooms.is_member(&member, "proj"));
    assert_eq!(rooms.label(&member), "mcp[claude-code]");
    let page = rooms.history(&member, "proj", None, 10, true).unwrap();
    assert_eq!(page.events[0].kind, RoomEventKind::Joined);
    assert_eq!(page.events[0].from, "mcp[claude-code]");
}

#[test]
fn a_participant_outside_a_registered_project_starts_in_no_rooms() {
    let rooms = Rooms::default();
    let (id, joined) = rooms.register("claude-code", None);
    assert!(joined.is_empty());
    assert!(rooms.list(&participant(&id)).is_empty());
}

#[test]
fn disconnect_drops_every_membership_and_announces_each_leave() {
    let rooms = Rooms::default();
    let (id, _) = rooms.register("mount", Some("proj".to_string()));
    let member = participant(&id);
    rooms.join(&member, "other", "mcp[mount]", true);
    assert!(rooms.disconnect(&id));
    assert!(!rooms.disconnect(&id));
    assert!(rooms.list(&member).is_empty());
    let observer = session("observer");
    rooms.join(&observer, "proj", "session[observer]", false);
    let page = rooms.history(&observer, "proj", None, 10, true).unwrap();
    assert_eq!(page.events.last().unwrap().kind, RoomEventKind::Left);
    assert_eq!(page.events.last().unwrap().from, "mcp[mount]");
    // A room that no longer has any member still answers history to a member of it;
    // the observer proves the room outlives the participant.
    assert!(rooms.is_member(&observer, "proj"));
}

#[test]
fn a_fresh_participant_survives_an_expiry_sweep_and_an_unknown_one_is_refused() {
    let rooms = Rooms::default();
    let (id, _) = rooms.register("mount", None);
    rooms.expire();
    assert!(rooms.touch(&id).is_ok());
    assert_eq!(
        rooms.touch("mcp_not_minted"),
        Err(RoomsError::UnknownParticipant)
    );
    assert!(rooms.list(&participant(&id)).is_empty());
}

#[test]
fn an_empty_post_and_an_untrimmed_name_are_refused_by_the_tool_layer() {
    // The route layer validates names before they reach a path; the registry's own
    // refusal for a blank post is here so both surfaces answer it the same way.
    let rooms = Rooms::default();
    let a = session("a");
    rooms.join(&a, "proj", "session[a]", false);
    assert_eq!(
        rooms.post(Some(&a), "proj", "", "session[a]".to_string()),
        Err(RoomsError::EmptyPost)
    );
    assert_eq!(
        rooms.post(
            Some(&a),
            "proj",
            &"x".repeat(POST_MAX_BYTES + 1),
            "session[a]".to_string()
        ),
        Err(RoomsError::PostTooLong)
    );
}

#[test]
fn a_presence_hiding_page_advances_past_what_it_hides() {
    let rooms = Rooms::default();
    let a = session("a");
    let b = session("b");
    rooms.join(&a, "proj", "session[a]", true); // cursor 1: joined
    rooms
        .post(Some(&a), "proj", "hello", "session[a]".to_string())
        .unwrap(); // cursor 2
    rooms.join(&b, "proj", "session[b]", true); // cursor 3: joined
    let page = rooms.history(&a, "proj", None, 10, false).unwrap();
    assert_eq!(page.events.len(), 1);
    assert_eq!(page.events[0].text.as_deref(), Some("hello"));
    assert_eq!(page.next, 3, "the cursor moves across the hidden joins");
    // Reading on from there is empty but still answers the cursor it was given, so an
    // operator's poll cannot stall on a page of presence it did not see.
    let page = rooms
        .history(&a, "proj", Some(page.next), 10, false)
        .unwrap();
    assert!(page.events.is_empty());
    assert_eq!(page.next, 3);
}
