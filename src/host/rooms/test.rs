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
    let page = rooms.history(&a, "proj", None, 10, true, None).unwrap();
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
    let page = rooms.history(&a, "proj", None, 10, true, None).unwrap();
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
        rooms.history(&b, "proj", None, 10, true, None),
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
    let first = rooms.history(&a, "proj", None, 2, true, None).unwrap();
    assert_eq!(first.events.len(), 2);
    assert!(first.truncated);
    assert_eq!(first.events[0].text.as_deref(), Some("0"));
    let next = first.next;
    let rest = rooms
        .history(&a, "proj", Some(next), 10, true, None)
        .unwrap();
    assert_eq!(rest.events.len(), 3);
    assert!(!rest.truncated);
    assert_eq!(rest.events[0].text.as_deref(), Some("2"));
    // A read at the end of the log answers the request's own cursor, so a caller that
    // stores `next` never rewinds.
    let empty = rooms
        .history(&a, "proj", Some(rest.next), 10, true, None)
        .unwrap();
    assert!(empty.events.is_empty());
    assert_eq!(empty.next, rest.next);
}

#[test]
fn a_participant_is_attributed_to_its_claimed_address_not_its_id() {
    let rooms = Rooms::default();
    let (id, address, joined) = rooms
        .register("claude-code/busy-harbor", Some("proj".to_string()))
        .unwrap();
    assert_eq!(joined, vec!["proj".to_string()]);
    let member = participant(&id);
    assert!(rooms.is_member(&member, "proj"));
    assert_eq!(rooms.label(&member), address.clone());
    let page = rooms
        .history(&member, "proj", None, 10, true, None)
        .unwrap();
    assert_eq!(page.events[0].kind, RoomEventKind::Joined);
    assert_eq!(page.events[0].from, address.clone());
}

#[test]
fn a_taken_address_walks_to_the_next_free_pair_and_a_released_one_is_free_again() {
    let rooms = Rooms::default();
    let (first, first_address, _) = rooms.register("claude-code/busy-harbor", None).unwrap();
    assert_eq!(first_address, "claude-code/busy-harbor");
    let (second, second_address, _) = rooms.register("claude-code/busy-harbor", None).unwrap();
    assert_ne!(second_address, first_address);
    assert!(
        second_address.starts_with("claude-code/"),
        "{second_address}"
    );

    // A claimed address is released with its mount, so the next claimant gets it back.
    // No burn list: this is the same pair the first mount proposed.
    assert!(rooms.disconnect(&first));
    let (_, reused, _) = rooms.register("claude-code/busy-harbor", None).unwrap();
    assert_eq!(reused, "claude-code/busy-harbor");
    // The walk never renamed or moved the live mount.
    assert_eq!(rooms.address(&second), Some(second_address));
}

#[test]
fn a_proposal_that_is_not_an_address_falls_back_to_mcp_and_a_fresh_pair() {
    let rooms = Rooms::default();
    let (_, address, _) = rooms.register("Claude Desktop", None).unwrap();
    assert!(address.starts_with("mcp/"), "{address}");
    assert!(crate::record::names::sources::is_mount_address(&address));
}

#[test]
fn a_pair_outside_the_word_lists_is_replaced_with_a_member() {
    let rooms = Rooms::default();
    let (_, address, _) = rooms.register("claude-code/not-a-word-pair", None).unwrap();
    let (harness, pair) = address_parts(&address).expect("the host hands back an address");
    assert_eq!(harness, "claude-code");
    assert!(slug::pair_index(pair).is_some(), "{address}");
}

#[test]
fn a_harness_is_reduced_to_the_canonical_alphabet_and_length() {
    let rooms = Rooms::default();
    // Address-shaped, but with doubled and edge hyphens the canonical alphabet forbids.
    let (_, address, _) = rooms.register("-claude--code-/busy-harbor", None).unwrap();
    let (harness, pair) = address_parts(&address).expect("the host hands back an address");
    assert_eq!(harness, "claude-code");
    assert_eq!(pair, "busy-harbor");

    let max = crate::protocol::rooms::MOUNT_ADDRESS_MAX_CHARS;
    let long = format!("{}/busy-harbor", "h".repeat(max + 20));
    let (_, address, _) = rooms.register(&long, None).unwrap();
    assert!(address.chars().count() <= max, "{address}");
    let (harness, pair) = address_parts(&address).expect("the host hands back an address");
    assert_eq!(pair, "busy-harbor");
    assert!(harness.chars().all(|ch| ch.is_ascii_lowercase()));
}

#[test]
fn a_missing_participants_label_is_not_routable() {
    let label = participant("gone").label(&BTreeMap::new());
    assert!(
        !crate::record::names::sources::is_mount_address(&label),
        "{label}"
    );
    assert!(
        crate::record::names::sources::agent_source(Some(&label)),
        "{label}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn simultaneous_registrations_of_one_proposal_never_share_an_address() {
    let rooms = Arc::new(Rooms::default());
    let mut tasks = Vec::new();
    for _ in 0..8 {
        let rooms = Arc::clone(&rooms);
        tasks.push(tokio::spawn(async move {
            rooms
                .register("claude-code/busy-harbor", None)
                .expect("the host claims an address")
                .1
        }));
    }
    let mut claimed = std::collections::BTreeSet::new();
    for task in tasks {
        let address = task.await.expect("the registration task runs");
        assert!(
            claimed.insert(address.clone()),
            "{address} was claimed twice"
        );
    }
    assert_eq!(claimed.len(), 8);
}

#[test]
fn an_expired_mount_releases_its_address_for_reuse() {
    let rooms = Rooms::default();
    let (first, first_address, _) = rooms.register("claude-code/busy-harbor", None).unwrap();
    {
        let mut inner = rooms.lock();
        inner.participants.get_mut(&first).unwrap().last_seen =
            Instant::now() - PARTICIPANT_TTL - Duration::from_secs(1);
    }
    rooms.expire();
    assert_eq!(rooms.address(&first), None);
    // Expiry is a disconnect like any other: the paired address is free again.
    let (_, reused, _) = rooms.register("claude-code/busy-harbor", None).unwrap();
    assert_eq!(reused, first_address);
}

#[test]
fn a_participant_outside_a_registered_project_starts_in_no_rooms() {
    let rooms = Rooms::default();
    let (id, _address, joined) = rooms.register("claude-code/busy-harbor", None).unwrap();
    assert!(joined.is_empty());
    assert!(rooms.list(&participant(&id)).is_empty());
}

#[test]
fn disconnect_drops_every_membership_and_announces_each_leave() {
    let rooms = Rooms::default();
    let (id, address, _) = rooms
        .register("mcp/busy-harbor", Some("proj".to_string()))
        .unwrap();
    let member = participant(&id);
    let label = address.clone();
    rooms.join(&member, "other", &label, true);
    assert!(rooms.disconnect(&id));
    assert!(!rooms.disconnect(&id));
    assert!(rooms.list(&member).is_empty());
    let observer = session("observer");
    rooms.join(&observer, "proj", "session[observer]", false);
    let page = rooms
        .history(&observer, "proj", None, 10, true, None)
        .unwrap();
    assert_eq!(page.events.last().unwrap().kind, RoomEventKind::Left);
    assert_eq!(page.events.last().unwrap().from, label);
    // A room that no longer has any member still answers history to a member of it;
    // the observer proves the room outlives the participant.
    assert!(rooms.is_member(&observer, "proj"));
}

#[test]
fn a_fresh_participant_survives_an_expiry_sweep_and_an_unknown_one_is_refused() {
    let rooms = Rooms::default();
    let (id, _address, _) = rooms.register("mcp/busy-harbor", None).unwrap();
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
    let page = rooms.history(&a, "proj", None, 10, false, None).unwrap();
    assert_eq!(page.events.len(), 1);
    assert_eq!(page.events[0].text.as_deref(), Some("hello"));
    assert_eq!(page.next, 3, "the cursor moves across the hidden joins");
    // Reading on from there is empty but still answers the cursor it was given, so an
    // operator's poll cannot stall on a page of presence it did not see.
    let page = rooms
        .history(&a, "proj", Some(page.next), 10, false, None)
        .unwrap();
    assert!(page.events.is_empty());
    assert_eq!(page.next, 3);
}

#[tokio::test]
async fn direct_messages_resolve_by_public_address_and_stay_in_their_inbox() {
    let rooms = Rooms::default();
    let (first, first_address, _) = rooms.register("claude-code/busy-harbor", None).unwrap();
    let (second, second_address, _) = rooms.register("claude-code/busy-harbor", None).unwrap();
    // Two mounts proposing the same address are still two identities and two inboxes.
    assert_ne!(first_address, second_address);
    assert_eq!(rooms.address(&first), Some(first_address.clone()));

    let (seq, to) = rooms
        .send_direct("session[alice]", &first_address, "  hello\n")
        .unwrap();
    assert_eq!(seq, 1);
    assert_eq!(to, first_address.clone());
    assert_eq!(rooms.peek_direct(&first).unwrap().messages.len(), 1);
    assert!(rooms.peek_direct(&second).unwrap().messages.is_empty());

    // The public address routes; only the private participant id names an inbox.
    assert_eq!(
        rooms.take_direct(&first_address, None).await,
        Err(RoomsError::UnknownParticipant)
    );
}

#[tokio::test]
async fn a_direct_inbox_is_bounded_and_a_take_removes_what_it_returns() {
    let rooms = Rooms::default();
    let (id, address, _) = rooms.register("mcp/busy-harbor", None).unwrap();
    for n in 0..DIRECT_INBOX_LIMIT {
        rooms
            .send_direct("session[a]", &address, &n.to_string())
            .unwrap();
    }
    assert_eq!(
        rooms.send_direct("session[a]", &address, "one too many"),
        Err(RoomsError::InboxFull(address.clone()))
    );
    let taken = rooms.take_direct(&id, None).await.unwrap();
    assert_eq!(taken.messages.len(), DIRECT_INBOX_LIMIT);
    assert_eq!(taken.messages[0].text, "0");
    let last = taken.messages.last().unwrap();
    assert_eq!(last.text, (DIRECT_INBOX_LIMIT - 1).to_string());
    assert_eq!(last.seq, DIRECT_INBOX_LIMIT as u64);
    // The take is destructive: a second read has nothing.
    assert!(
        rooms
            .take_direct(&id, None)
            .await
            .unwrap()
            .messages
            .is_empty()
    );
}

#[test]
fn a_peek_does_not_consume() {
    let rooms = Rooms::default();
    let (id, address, _) = rooms.register("mcp/busy-harbor", None).unwrap();
    rooms.send_direct("session[a]", &address, "hello").unwrap();
    assert_eq!(rooms.peek_direct(&id).unwrap().messages.len(), 1);
    assert_eq!(rooms.peek_direct(&id).unwrap().messages.len(), 1);
}

#[test]
fn a_disconnected_mount_loses_its_address_and_inbox() {
    let rooms = Rooms::default();
    let (id, address, _) = rooms.register("mcp/busy-harbor", None).unwrap();
    rooms.send_direct("session[a]", &address, "hello").unwrap();
    assert!(rooms.disconnect(&id));
    assert_eq!(rooms.address(&id), None);
    assert_eq!(
        rooms.send_direct("session[a]", &address, "again"),
        Err(RoomsError::NoMount(address.clone()))
    );
    assert_eq!(rooms.peek_direct(&id), Err(RoomsError::UnknownParticipant));
}
#[test]
fn a_send_refuses_a_stale_mount_before_the_backstop_sweep_runs() {
    let rooms = Rooms::default();
    let (id, address, _) = rooms.register("mcp/busy-harbor", None).unwrap();
    // Age the participant past the TTL without letting the periodic sweep run: the send
    // must still refuse the address rather than fill an inbox no live mount will read.
    {
        let mut inner = rooms.lock();
        inner.participants.get_mut(&id).unwrap().last_seen =
            Instant::now() - PARTICIPANT_TTL - Duration::from_secs(1);
    }
    assert_eq!(
        rooms.send_direct("session[a]", &address, "late"),
        Err(RoomsError::NoMount(address.clone()))
    );
}

#[tokio::test]
async fn a_waiting_take_wakes_for_an_arrival() {
    let rooms = Arc::new(Rooms::default());
    let (id, address, _) = rooms.register("mcp/busy-harbor", None).unwrap();
    let waiting = {
        let rooms = Arc::clone(&rooms);
        let id = id.clone();
        tokio::spawn(async move { rooms.take_direct(&id, Some(Duration::from_secs(2))).await })
    };
    // Let the wait arm its notification before the send.
    tokio::time::sleep(Duration::from_millis(20)).await;
    rooms.send_direct("session[a]", &address, "ping").unwrap();
    let inbox = waiting.await.unwrap().unwrap();
    assert_eq!(inbox.messages.len(), 1);
    assert_eq!(inbox.messages[0].text, "ping");
}

#[tokio::test]
async fn a_waiting_peek_wakes_for_an_arrival_without_consuming() {
    let rooms = Arc::new(Rooms::default());
    let (id, address, _) = rooms.register("mcp/busy-harbor", None).unwrap();
    let waiting = {
        let rooms = Arc::clone(&rooms);
        let id = id.clone();
        tokio::spawn(async move {
            rooms
                .peek_direct_waiting(&id, Some(Duration::from_secs(2)))
                .await
        })
    };
    // Let the wait arm its notification before the send.
    tokio::time::sleep(Duration::from_millis(20)).await;
    rooms.send_direct("session[a]", &address, "ping").unwrap();
    let inbox = waiting.await.unwrap().unwrap();
    assert_eq!(inbox.messages.len(), 1);
    assert_eq!(inbox.messages[0].text, "ping");
    // The peek handed nothing over: the message is still the inbox's to take.
    assert_eq!(rooms.peek_direct(&id).unwrap().messages.len(), 1);
    let taken = rooms.take_direct(&id, None).await.unwrap();
    assert_eq!(taken.messages.len(), 1);
}

#[test]
fn a_follow_hides_only_the_readers_own_post_and_advances_the_cursor() {
    let rooms = Rooms::default();
    let (first, _first_address, _) = rooms.register("claude-code/busy-harbor", None).unwrap();
    let (second, _second_address, _) = rooms.register("claude-code/busy-harbor", None).unwrap();
    let first = participant(&first);
    let second = participant(&second);
    rooms.join(&first, "proj", &rooms.label(&first), true);
    rooms.join(&second, "proj", &rooms.label(&second), true);
    let own = rooms
        .post(Some(&first), "proj", "mine", rooms.label(&first))
        .unwrap()
        .0;
    let sibling = rooms
        .post(Some(&second), "proj", "theirs", rooms.label(&second))
        .unwrap()
        .0;

    // The follow-style read skips the reader's own post, keeps a same-named mount's, and
    // still moves its cursor across the skipped one.
    let page = rooms
        .history(&first, "proj", Some(own.cursor - 1), 10, true, Some(&first))
        .unwrap();
    assert_eq!(page.events.len(), 1, "{page:?}");
    assert_eq!(page.events[0].text.as_deref(), Some("theirs"));
    assert_eq!(page.next, sibling.cursor);

    // An explicit read has no exclusion and sees the own post.
    let explicit = rooms
        .history(&first, "proj", Some(own.cursor - 1), 10, true, None)
        .unwrap();
    assert!(
        explicit
            .events
            .iter()
            .any(|event| event.text.as_deref() == Some("mine")),
        "{explicit:?}"
    );
}

#[tokio::test]
async fn a_waiting_follow_answers_a_page_of_only_its_own_posts() {
    let rooms = Rooms::default();
    let (id, _address, _) = rooms
        .register("mcp/busy-harbor", Some("proj".to_string()))
        .unwrap();
    let member = participant(&id);
    let own = rooms
        .post(Some(&member), "proj", "mine", rooms.label(&member))
        .unwrap()
        .0;
    // A page the read hides entirely still answers, so the caller resumes from `next`
    // instead of waiting out the poll for an event it will never show.
    let page = tokio::time::timeout(
        Duration::from_secs(1),
        rooms.history_waiting(
            &member,
            "proj",
            Some(own.cursor - 1),
            10,
            true,
            Some(Duration::from_secs(30)),
        ),
    )
    .await
    .expect("an advanced page returns without waiting out the poll")
    .unwrap();
    assert!(page.events.is_empty());
    assert_eq!(page.next, own.cursor);
}
