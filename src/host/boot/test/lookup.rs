//! The boot-time model metadata lookup: what a refused one reports, and what a
//! served one leaves alone, and the temperature a provider is not sent
//! (docs/transport.md).

use super::{Root, drop_boot, failure, listing_endpoint, prepare, request_for};
use crate::inference::testing::upstream::{Canned, ScriptedUpstream};

/// A described endpoint that refuses every listing read with `status` and `body`:
/// the shape of a provider that does not serve the requested slug. Held by the
/// caller for the test's length, since dropping it closes the port.
fn refusing_listing(status: u16, body: &'static str) -> (ScriptedUpstream, String) {
    let upstream = ScriptedUpstream::new(move |_| Canned::json(status, body));
    let base = format!("{}/v1", upstream.bind());
    (upstream, base)
}

/// A refused lookup fails the creation, and the diagnostic keeps the lookup's own
/// cause — status and body — beside the attempted model and the provider asked. The
/// catalog pointer is an optional next step, not a finding that the slug is unknown:
/// the same diagnostic covers an unreachable provider, where spelling has no part in
/// the failure (docs/model-catalog.md).
#[tokio::test]
async fn a_failed_lookup_keeps_its_cause_and_offers_the_catalog() {
    let root = Root::new("lookup-refused");
    let (_listing, base) = refusing_listing(404, r#"{"error":{"message":"no such model"}}"#);

    let error = failure(
        prepare(request_for(&base, root.path(), "lookup-refused", None)).await,
        "a refused lookup must fail preparation",
    );
    let diagnostic = error.to_string();

    assert!(
        diagnostic.contains("\"m\""),
        "names the attempted model: {diagnostic}"
    );
    assert!(
        diagnostic.contains("custom-responses"),
        "names the provider that was asked: {diagnostic}"
    );
    assert!(
        diagnostic.contains("returned 404") && diagnostic.contains("no such model"),
        "keeps the lookup's own cause, status and body: {diagnostic}"
    );
    assert!(
        diagnostic.contains("efference://models"),
        "offers the catalog: {diagnostic}"
    );
    assert!(
        diagnostic.contains("connection/model"),
        "says what the catalog is for: {diagnostic}"
    );
    assert!(
        !diagnostic.contains("unknown model") && !diagnostic.contains("does not exist"),
        "the hint phrases no verdict on the slug: {diagnostic}"
    );
}

/// The success path is untouched by the pointer: a served listing still boots the
/// session, and the ceilings it reports are the ones the listing carried.
#[tokio::test]
async fn a_served_lookup_boots_with_the_listed_ceilings() {
    let root = Root::new("lookup-served");
    let (_listing, base) =
        listing_endpoint(r#"{"data":[{"id":"m","max_input_tokens":1000,"max_tokens":100}]}"#);

    let boot = prepare(request_for(&base, root.path(), "lookup-served", None))
        .await
        .expect("a served lookup boots");
    assert_eq!(
        boot.capabilities.context_length,
        Some(1000),
        "the context ceiling comes from the listing"
    );
    assert_eq!(
        boot.capabilities.max_output_tokens,
        Some(100),
        "so does the output cap"
    );
    drop_boot(boot);
}

/// A temperature on the direct Anthropic connection, whose API refuses sampling
/// parameters, is reported once at boot rather than refused, so a session that recorded
/// one still launches and resumes; every other provider is sent its temperature, and
/// a session that set none has nothing to report (docs/transport.md).
#[test]
fn an_unsent_temperature_is_reported_not_refused() {
    use crate::host::boot::model::unsent_temperature;
    use crate::record::log::{Provider, WireDialect};

    let notice = unsent_temperature(Provider::Anthropic, Some(30))
        .expect("the direct connection sends no temperature");
    assert!(
        notice.contains("30") && notice.contains("not sent") && notice.contains("2026-10-21"),
        "names the value, that it is not sent, and the version: {notice}"
    );
    assert_eq!(unsent_temperature(Provider::Anthropic, None), None);
    for provider in [
        Provider::OpenRouter,
        Provider::Custom(WireDialect::Messages),
        Provider::OpenAI,
    ] {
        assert_eq!(unsent_temperature(provider, Some(30)), None, "{provider:?}");
    }
}
