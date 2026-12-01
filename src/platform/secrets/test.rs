use super::*;

#[test]
fn names_are_prefixed_by_population() {
    assert_eq!(inference_name("work"), "inference:work");
    assert_eq!(
        mcp_name("https://mcp.example/mcp"),
        "mcp:https://mcp.example/mcp"
    );
}

#[test]
fn memory_store_round_trips_replaces_and_deletes() {
    let secrets = Secrets::in_memory();
    assert_eq!(secrets.get("inference:a").unwrap(), None);
    secrets.set("inference:a", "one").unwrap();
    assert_eq!(secrets.get("inference:a").unwrap().as_deref(), Some("one"));
    secrets.set("inference:a", "two").unwrap();
    assert_eq!(secrets.get("inference:a").unwrap().as_deref(), Some("two"));
    secrets.delete("inference:a").unwrap();
    assert_eq!(secrets.get("inference:a").unwrap(), None);
    // Absent is not an error.
    secrets.delete("inference:a").unwrap();
}

#[test]
fn errors_name_the_operation_and_item_but_never_the_value() {
    let error = SecretError {
        operation: "write",
        name: "inference:a".into(),
        detail: "keychain locked".into(),
    };
    assert_eq!(
        error.to_string(),
        "could not write secret `inference:a`: keychain locked"
    );
}

/// Detection connects to nothing: the platform store is opened by the first
/// operation, so a store that cannot be opened fails that operation, naming
/// its item and carrying the store's reason. A failed open is not kept; each
/// operation tries again.
#[test]
fn a_store_that_cannot_be_opened_fails_the_operation_that_needed_it() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static OPENS: AtomicUsize = AtomicUsize::new(0);
    fn no_session_bus() -> Result<(), OpenError> {
        OPENS.fetch_add(1, Ordering::SeqCst);
        Err(OpenError {
            reason: "no session bus".to_string(),
            absent: true,
        })
    }
    let failure = |operation, name: &str| SecretError {
        operation,
        name: name.to_string(),
        detail: "no session bus".to_string(),
    };

    let secrets = Secrets::native(no_session_bus);
    assert_eq!(secrets.describe(), native::DESCRIPTION);
    assert_eq!(
        OPENS.load(Ordering::SeqCst),
        0,
        "constructing opened the store"
    );

    let error = secrets.get("inference:anthropic").unwrap_err();
    assert_eq!(error, failure("read", "inference:anthropic"));
    assert_eq!(
        error.to_string(),
        "could not read secret `inference:anthropic`: no session bus"
    );
    assert_eq!(OPENS.load(Ordering::SeqCst), 1);

    assert_eq!(
        secrets.set("oauth:codex", "grant").unwrap_err(),
        failure("write", "oauth:codex")
    );
    assert_eq!(
        secrets.delete("root").unwrap_err(),
        failure("delete", "root")
    );
    // Setup's early open keeps the classification the operations drop.
    assert_eq!(
        secrets.open(),
        Err(OpenError {
            reason: "no session bus".to_string(),
            absent: true,
        })
    );
    assert_eq!(OPENS.load(Ordering::SeqCst), 4);
}
