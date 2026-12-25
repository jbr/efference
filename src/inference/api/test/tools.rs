//! One [`ToolDefinition`] in each dialect's spelling, and in the log's (docs/transport.md).

use super::*;
use serde_json::json;

/// A tool with every part, and a connected server's tool that has no description.
fn tools() -> [ToolDefinition; 2] {
    [
        ToolDefinition::new("bash", "run", json!({"type": "object", "properties": {}})),
        ToolDefinition {
            name: "fake__ping".into(),
            description: None,
            input_schema: json!({"type": "object"}),
        },
    ]
}

/// A missing description is left out of a Messages entry and is a `null` in the other two.
#[test]
fn each_dialect_matches_expected_wire_bytes() {
    let tools = tools();
    assert_eq!(
        serde_json::to_string(&messages::tool_definitions(&tools)).unwrap(),
        concat!(
            r#"[{"description":"run","input_schema":{"properties":{},"type":"object"},"name":"bash"},"#,
            r#"{"input_schema":{"type":"object"},"name":"fake__ping"}]"#,
        )
    );
    assert_eq!(
        serde_json::to_string(&responses::tool_definitions(&tools)).unwrap(),
        concat!(
            r#"[{"description":"run","name":"bash","parameters":{"properties":{},"type":"object"},"strict":false,"type":"function"},"#,
            r#"{"description":null,"name":"fake__ping","parameters":{"type":"object"},"strict":false,"type":"function"}]"#,
        )
    );
    assert_eq!(
        serde_json::to_string(&crate::inference::api::completions::tool_definitions(
            &tools
        ))
        .unwrap(),
        concat!(
            r#"[{"function":{"description":"run","name":"bash","parameters":{"properties":{},"type":"object"}},"type":"function"},"#,
            r#"{"function":{"description":null,"name":"fake__ping","parameters":{"type":"object"}},"type":"function"}]"#,
        )
    );
}

/// The recorded entry has the bytes a Messages request sends, which is how sessions have
/// always been recorded. The pins of real tools' bytes are written against it.
#[test]
fn the_recorded_entry_has_the_messages_bytes_and_reads_back() {
    let tools = tools();
    let recorded: Vec<Value> = tools.iter().map(ToolDefinition::recorded).collect();
    assert_eq!(
        serde_json::to_string(&recorded).unwrap(),
        serde_json::to_string(&messages::tool_definitions(&tools)).unwrap()
    );
    for (tool, entry) in tools.iter().zip(&recorded) {
        assert_eq!(ToolDefinition::from_recorded(entry).unwrap(), *tool);
    }
}

/// An entry that would not be written back as it stands is refused rather than read with
/// a part missing.
#[test]
fn a_recorded_entry_in_another_shape_is_refused() {
    for entry in [
        json!({"description": "no name", "input_schema": {}}),
        json!({"name": "no_schema"}),
        json!({"name": "null_description", "description": null, "input_schema": {}}),
        json!({"name": "extra", "input_schema": {}, "strict": true}),
    ] {
        let error = ToolDefinition::from_recorded(&entry)
            .unwrap_err()
            .to_string();
        assert!(error.contains(&entry.to_string()), "{error}");
    }
}
