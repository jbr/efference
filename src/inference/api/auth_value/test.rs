use super::*;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime};

use crate::config::env_table::Masker;

fn counting(values: Vec<Result<String, String>>) -> (AuthValue, Arc<AtomicUsize>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    let initial = "old".to_string();
    let value = AuthValue::reloadable(
        Provider::Anthropic,
        initial,
        sync_reload(move || {
            let n = seen.fetch_add(1, Ordering::SeqCst);
            values.get(n).cloned().unwrap_or(Ok("old".into()))
        }),
    );
    (value, calls)
}

#[test]
fn a_literal_has_no_source_and_compares_as_its_value() {
    let value = AuthValue::from("Bearer k");
    assert_eq!(value.get(), "Bearer k");
    assert_eq!(value, "Bearer k");
}

#[tokio::test]
async fn a_literal_reports_that_it_cannot_be_re_read() {
    assert_eq!(AuthValue::from("k").reload("k").await, Reloaded::NoSource);
}

#[tokio::test]
async fn a_changed_source_replaces_the_value() {
    let (value, calls) = counting(vec![Ok("new".into())]);
    assert_eq!(value.reload("old").await, Reloaded::Replaced);
    assert_eq!(value.get(), "new");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn an_unchanged_source_leaves_the_value_and_says_so() {
    let (value, _) = counting(vec![Ok("old".into())]);
    assert_eq!(value.reload("old").await, Reloaded::Unchanged);
    assert_eq!(value.get(), "old");
}

#[tokio::test]
async fn an_unreadable_source_carries_its_own_words() {
    let (value, _) = counting(vec![Err("no auth.json".into())]);
    assert_eq!(
        value.reload("old").await,
        Reloaded::Failed("no auth.json".into())
    );
    assert_eq!(value.get(), "old");
}

/// The interface's whole point: a session holds a clone, and replacing the value at
/// the connection is visible through it without rebuilding anything.
#[tokio::test]
async fn a_clone_reads_through_to_the_replacement() {
    let (connection, _) = counting(vec![Ok("new".into())]);
    let session = connection.clone();
    assert_eq!(session.get(), "old");
    connection.reload("old").await;
    assert_eq!(session.get(), "new");
}

/// Several sessions failing on the same token cost one read: whoever gets there
/// second finds the value already past what it sent, and retries on it.
#[tokio::test]
async fn failures_on_one_token_read_the_source_once() {
    let (value, calls) = counting(vec![Ok("new".into())]);
    let other = value.clone();
    assert_eq!(value.reload("old").await, Reloaded::Replaced);
    assert_eq!(other.reload("old").await, Reloaded::Replaced);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(value.get(), "new");
}

/// A caller that sent the value now in place is the one that actually needs the
/// source read, however many reloads came before it.
#[tokio::test]
async fn a_failure_on_the_current_value_does_read_the_source() {
    let (value, calls) = counting(vec![Ok("new".into()), Ok("newer".into())]);
    assert_eq!(value.reload("old").await, Reloaded::Replaced);
    assert_eq!(value.reload("new").await, Reloaded::Replaced);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(value.get(), "newer");
}

#[test]
fn the_value_is_never_debug_printed() {
    assert_eq!(format!("{:?}", AuthValue::from("sk-secret")), "[redacted]");
}

/// A replacement is masked wherever the value it replaces was (docs/secrets.md).
/// Without this the credential that arrives mid-session is the one that is *not*
/// redacted, which inverts the protection.
#[tokio::test]
async fn a_replacement_is_masked_in_the_sessions_holding_it() {
    let masker = Arc::new(Masker::default());
    masker.absorb_secret(&[("codex".into(), "old".into())]);
    let (value, _) = counting(vec![Ok("new".into())]);
    value.mask_replacements_in("codex", &masker);

    assert_eq!(value.reload("old").await, Reloaded::Replaced);
    assert!(
        !masker.mask("token new here").contains("new"),
        "the replacement is redacted: {}",
        masker.mask("token new here")
    );
    assert!(
        !masker.mask("token old here").contains("old"),
        "and the value it replaced stays redacted"
    );
}

/// A refreshed token arrives as a header value, `Bearer <token>`, but the model
/// can only ever see the bare token, so that is what has to be masked.
#[tokio::test]
async fn a_replacement_is_masked_bare_not_with_its_auth_prefix() {
    let provider = Provider::OpenAICodex;
    let masker = Arc::new(Masker::default());
    masker.absorb_secret(&[("codex".into(), "stale-token-0001".into())]);
    let value = AuthValue::reloadable(
        provider,
        provider.auth_header_value("stale-token-0001"),
        sync_reload(move || Ok(provider.auth_header_value("fresh-token-0002"))),
    );
    value.mask_replacements_in("codex", &masker);

    let header = provider.auth_header_value("stale-token-0001");
    assert_eq!(value.reload(&header).await, Reloaded::Replaced);
    assert_eq!(value.get(), "Bearer fresh-token-0002");

    let masked = masker.mask("the refresh gave fresh-token-0002 and not stale-token-0001");
    assert!(
        !masked.contains("fresh-token-0002") && !masked.contains("stale-token-0001"),
        "both tokens are redacted bare: {masked}"
    );
}

/// The cell outlives the sessions using it, so a dead session's masker must not
/// be retained by it.
#[tokio::test]
async fn a_masker_is_held_weakly() {
    let (value, _) = counting(vec![Ok("new".into())]);
    let masker = Arc::new(Masker::default());
    value.mask_replacements_in("codex", &masker);
    let weak = Arc::downgrade(&masker);
    drop(masker);
    assert_eq!(weak.strong_count(), 0, "nothing keeps it alive");
    assert_eq!(value.reload("old").await, Reloaded::Replaced);
}

/// A value from a login on `codex`, with `renew_at` as its deadline, re-read through
/// `results` in order. The causes each read was given are recorded.
fn login(
    renew_at: Option<SystemTime>,
    results: Vec<Result<Reread, ReloadError>>,
) -> (AuthValue, Arc<Mutex<Vec<ReloadCause>>>) {
    let causes = Arc::new(Mutex::new(Vec::new()));
    let seen = causes.clone();
    let value = AuthValue::login(
        Provider::OpenAICodex,
        "codex",
        AuthHeaders {
            value: "old".into(),
            account: Some("acct-old".into()),
        },
        renew_at,
        reading(results, seen),
    );
    (value, causes)
}

/// A reloader answering each read with the next of `results`, recording its cause.
fn reading(
    results: Vec<Result<Reread, ReloadError>>,
    causes: Arc<Mutex<Vec<ReloadCause>>>,
) -> Reload {
    Box::new(move |cause| {
        let n = {
            let mut causes = causes.lock().unwrap();
            causes.push(cause);
            causes.len() - 1
        };
        let result = results
            .get(n)
            .cloned()
            .unwrap_or_else(|| panic!("read {n} has no scripted answer"));
        Box::pin(async move { result })
    })
}

fn reads(causes: &Arc<Mutex<Vec<ReloadCause>>>) -> usize {
    causes.lock().unwrap().len()
}

fn in_a_day() -> SystemTime {
    SystemTime::now() + Duration::from_secs(60 * 60 * 24)
}

fn fresh(value: &str, renew_at: Option<SystemTime>) -> Reread {
    Reread {
        value: value.into(),
        account: Some("acct-new".into()),
        renew_at,
    }
}

fn refused(token: &str) -> ReloadError {
    ReloadError::Refused(Refusal::new(
        "OpenAI refused the ChatGPT login".into(),
        Some(token.into()),
    ))
}

/// The case `efference dev models` hit: a listing probe sent the value loaded
/// at launch, which had passed its expiry, with nothing to renew it.
#[tokio::test]
async fn a_value_past_its_deadline_is_renewed_before_it_is_sent() {
    let next = Some(in_a_day());
    let (value, causes) = login(Some(SystemTime::UNIX_EPOCH), vec![Ok(fresh("new", next))]);
    let sent = value.current().await.unwrap();
    assert_eq!(sent.value, "new");
    assert_eq!(
        sent.account.as_deref(),
        Some("acct-new"),
        "the account moves with the value"
    );
    assert_eq!(value.renew_at(), next);
    assert_eq!(value.current().await.unwrap().value, "new");
    assert_eq!(reads(&causes), 1, "renewed once, then current");
    assert!(causes.lock().unwrap()[0] == ReloadCause::Due);
}

#[tokio::test]
async fn a_value_before_its_deadline_is_sent_without_a_read() {
    let (value, causes) = login(Some(in_a_day()), vec![]);
    assert_eq!(value.current().await.unwrap().value, "old");
    assert_eq!(reads(&causes), 0);
}

/// The old value may still be accepted until its real expiry, so a failed
/// renewal sends it anyway — and waits [`RENEW_RETRY`] before trying again rather
/// than asking the issuer on every request. A temporary failure is not a refusal.
#[tokio::test]
async fn a_temporary_failure_keeps_the_value_and_backs_off() {
    let (value, causes) = login(
        Some(SystemTime::UNIX_EPOCH),
        vec![Err(ReloadError::Temporary("429".into()))],
    );
    let before = SystemTime::now();
    assert_eq!(value.current().await.unwrap().value, "old");
    let after = SystemTime::now();
    let retry = value.renew_at().expect("a retry is scheduled");
    assert!(
        retry >= before + RENEW_RETRY && retry <= after + RENEW_RETRY,
        "the next attempt is RENEW_RETRY out"
    );
    assert_eq!(value.current().await.unwrap().value, "old");
    assert_eq!(reads(&causes), 1, "nothing is read before the retry");
    assert_eq!(value.needs_login(), None);
}

/// A refused renewal puts the connection in the needs-login state: the request that
/// met it, and every request after it, is answered without a read, and a rejection's
/// re-read reads nothing either.
#[tokio::test]
async fn a_refused_renewal_needs_login_and_reads_nothing_more() {
    let (value, causes) = login(Some(SystemTime::UNIX_EPOCH), vec![Err(refused("rt-1"))]);
    let needs = value.current().await.expect_err("refused");
    assert_eq!(needs.connection, "codex");
    assert_eq!(needs.reason, "OpenAI refused the ChatGPT login");
    assert_eq!(value.current().await, Err(needs.clone()));
    assert_eq!(
        value.reload("old").await,
        Reloaded::NeedsLogin(needs.clone())
    );
    assert_eq!(value.needs_login(), Some(needs));
    assert_eq!(reads(&causes), 1);
}

/// A provider's rejection reads the source with the rejected value, which a login
/// source refreshes on whatever its deadline, and a refusal there enters the state.
#[tokio::test]
async fn a_refusal_on_a_rejection_re_read_needs_login() {
    let (value, causes) = login(Some(in_a_day()), vec![Err(refused("rt-1"))]);
    let Reloaded::NeedsLogin(needs) = value.reload("old").await else {
        panic!("the refusal is reported as needing login");
    };
    assert_eq!(needs.connection, "codex");
    assert!(causes.lock().unwrap()[0] == ReloadCause::Rejected("old".into()));
    assert!(value.current().await.is_err());
    assert_eq!(reads(&causes), 1);
}

/// While the connection needs login, the renewal task reads the source once a minute,
/// passing the refused login so the source sends nothing for it, and adopts the first
/// different login it finds — its value and its account — which clears the state.
#[tokio::test(start_paused = true)]
async fn a_new_login_is_adopted_at_the_next_minute() {
    let causes = Arc::new(Mutex::new(Vec::new()));
    let value = AuthValue::awaiting_login(
        Provider::OpenAICodex,
        "codex",
        Refusal::new("no ChatGPT login stored".into(), None),
        reading(
            vec![
                Err(ReloadError::Refused(Refusal::new(
                    "still none".into(),
                    None,
                ))),
                Ok(fresh("new", Some(in_a_day()))),
            ],
            causes.clone(),
        ),
    );
    let watch = value.watch_login();
    tokio::spawn(value.clone().keep_renewed());

    tokio::time::sleep(Duration::from_secs(59)).await;
    assert_eq!(reads(&causes), 0, "nothing is read before the minute");
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(reads(&causes), 1);
    assert!(causes.lock().unwrap()[0] == ReloadCause::Refused(None));
    assert_eq!(
        value.needs_login().map(|needs| needs.reason),
        Some("no ChatGPT login stored".into()),
        "a read that finds no new login leaves the state as it was"
    );
    assert!(!watch.has_changed().unwrap(), "and does not wake a watcher");

    tokio::time::sleep(Duration::from_secs(60)).await;
    assert_eq!(reads(&causes), 2);
    assert_eq!(value.needs_login(), None);
    assert!(watch.has_changed().unwrap(), "the clearing wakes a watcher");
    let sent = value.current().await.unwrap();
    assert_eq!(sent.value, "new");
    assert_eq!(sent.account.as_deref(), Some("acct-new"));
}

/// A refusal of the login already refused changes nothing; a refusal of another one
/// replaces the reason the state holds.
#[tokio::test]
async fn a_refusal_of_the_same_login_changes_nothing() {
    let (value, _) = login(Some(SystemTime::UNIX_EPOCH), vec![Err(refused("rt-1"))]);
    let _ = value.current().await;
    let watch = value.watch_login();
    value.refuse(Refusal::new("the same, again".into(), Some("rt-1".into())));
    assert!(!watch.has_changed().unwrap());
    assert_eq!(
        value.needs_login().unwrap().reason,
        "OpenAI refused the ChatGPT login"
    );
    value.refuse(Refusal::new(
        "another login refused".into(),
        Some("rt-2".into()),
    ));
    assert!(watch.has_changed().unwrap());
    assert_eq!(value.needs_login().unwrap().reason, "another login refused");
}

/// What tests a stored refresh token at host launch: a value already due is
/// renewed without waiting.
#[tokio::test(start_paused = true)]
async fn keeping_a_due_value_renewed_renews_it_at_once() {
    let (value, causes) = login(
        Some(SystemTime::UNIX_EPOCH),
        vec![Ok(fresh("new", Some(in_a_day())))],
    );
    tokio::spawn(value.clone().keep_renewed());
    tokio::task::yield_now().await;
    assert_eq!(value.get(), "new");
    assert_eq!(reads(&causes), 1);
}

/// A session created after a renewal masks the value as it stands, which no boot
/// value names (docs/secrets.md).
#[tokio::test]
async fn joining_a_masker_masks_the_value_as_it_stands() {
    let (value, _) = login(
        Some(SystemTime::UNIX_EPOCH),
        vec![Ok(fresh("renewed-0001", None))],
    );
    let _ = value.current().await;
    let masker = Arc::new(Masker::default());
    value.mask_replacements_in("codex", &masker);
    assert!(!masker.mask("it is renewed-0001").contains("renewed-0001"));
}
