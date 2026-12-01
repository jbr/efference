use super::*;

/// The shared triage reads the agent's transcript, so its fork reads the agent's cache;
/// a separate triage model reads the text view.
#[test]
fn the_view_follows_the_triage_configuration() {
    let endpoint = crate::inference::api::Endpoint::from_credentials(
        crate::record::log::Provider::Anthropic,
        "sk-ant-xyz",
        None,
        None,
    )
    .unwrap();
    assert_eq!(Triager::shared().view(), TriageView::Transcript);
    let own = Triager::own(Client::new(endpoint.for_triage(), "small", "persona"));
    assert_eq!(own.view(), TriageView::Text);
}
