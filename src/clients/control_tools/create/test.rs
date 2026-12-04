//! The create verb's triage selection (docs/tools.md).

use super::*;
use serde_json::json;

/// The request a call with `body` builds. Both the in-process and the remote
/// path build it here, so one mapping test covers both surfaces.
fn request(body: serde_json::Value) -> Result<CreateSession> {
    let create: Create = serde_json::from_value(body).expect("the call parses");
    create.request(std::env::current_dir().unwrap(), Default::default())
}

/// Nothing supplied leaves the request without a triage, so creation's own
/// default applies.
#[test]
fn no_triage_selection_sends_none() {
    let request = request(json!({})).unwrap();
    assert_eq!(request.options.triage, None);
}

/// A shared triage reaches the wire as the tagged choice the creation route
/// takes.
#[test]
fn shared_triage_is_sent() {
    let request = request(json!({"triage_shared": true})).unwrap();
    assert_eq!(request.options.triage, Some(TriageChoice::Shared));
    let body = serde_json::to_value(&request).unwrap();
    assert_eq!(body["triage"], json!({"mode": "shared"}));
}

/// A separate triage carries the one opaque slug, unsplit: the host resolves it
/// as it resolves main's model.
#[test]
fn separate_triage_is_sent_as_a_slug() {
    let request = request(json!({"triage_model": "openai/small"})).unwrap();
    assert_eq!(
        request.options.triage,
        Some(TriageChoice::separate("openai/small".to_string(), false))
    );
    let body = serde_json::to_value(&request).unwrap();
    assert_eq!(
        body["triage"],
        json!({"mode": "separate", "model": "openai/small", "auto_choice": false})
    );
}

/// Naming both is refused rather than silently picking one.
#[test]
fn conflicting_triage_selections_are_refused() {
    let Err(error) = request(json!({"triage_shared": true, "triage_model": "openai/small"})) else {
        panic!("the pair conflicts");
    };
    assert!(
        error.to_string().contains("conflicting triage selection"),
        "{error}"
    );
}
/// A retired temperature's compatibility is presence, not a numeric parse: a
/// number and any other non-null value both reach the request and are carried to
/// the host, while null and omission are the same non-request (docs/control-api.md).
#[test]
fn a_retired_temperature_survives_the_request() {
    for value in [json!(42), json!("hot")] {
        let request = request(json!({"temperature": value})).unwrap();
        assert!(request.options.temperature.is_some(), "{value}");
        let body = serde_json::to_value(&request).unwrap();
        assert!(
            body.get("temperature")
                .is_some_and(|temperature| !temperature.is_null()),
            "the value is carried to the host: {body}"
        );
    }
    for body in [json!({}), json!({"temperature": null})] {
        let request = request(body).unwrap();
        assert!(request.options.temperature.is_none());
    }
}
