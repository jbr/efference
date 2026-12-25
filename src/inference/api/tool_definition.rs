//! A tool as the harness advertises it (docs/transport.md), in no dialect's spelling.
//! Each encoder writes its own entry from it, and the log keeps one spelling of its own.

use serde_json::{Value, json};

/// One tool of a request's `tools[]`. It does not implement `Serialize`: what is sent is a
/// dialect encoder's to spell, and what is recorded is [`Self::recorded`].
#[derive(Clone, Debug, PartialEq)]
pub struct ToolDefinition {
    /// The name on the wire, namespaced where the tool's server is.
    pub name: String,
    /// `None` for a connected server's tool that has none.
    pub description: Option<String>,
    /// The arguments' JSON Schema. A [`Value`], whose object keys serialize sorted, so one
    /// definition is always the same bytes (docs/log-and-projection.md).
    pub input_schema: Value,
}

impl ToolDefinition {
    pub fn new(
        name: impl Into<String>,
        description: impl Into<String>,
        input_schema: Value,
    ) -> Self {
        Self {
            name: name.into(),
            description: Some(description.into()),
            input_schema,
        }
    }

    /// The entry the log's `tools[]` record holds (`Telemetry::Tools`,
    /// docs/log-and-projection.md). This is the log's format: a change to it makes every
    /// resumed session report that its tools changed.
    pub fn recorded(&self) -> Value {
        let mut entry = json!({ "name": self.name, "input_schema": self.input_schema });
        if let Some(description) = &self.description {
            entry["description"] = json!(description);
        }
        entry
    }

    /// Read a recorded entry back. An entry with anything [`Self::recorded`] would not
    /// write is refused, since a request rebuilt from it would not be the one that was sent.
    pub fn from_recorded(entry: &Value) -> Result<Self, UnreadableTool> {
        let text = |key: &str| entry.get(key).and_then(Value::as_str).map(str::to_string);
        text("name")
            .map(|name| Self {
                name,
                description: text("description"),
                input_schema: entry.get("input_schema").cloned().unwrap_or(Value::Null),
            })
            .filter(|definition| definition.recorded() == *entry)
            .ok_or_else(|| UnreadableTool(entry.to_string()))
    }
}

/// A recorded `tools[]` entry that is not a [`ToolDefinition`].
#[derive(Debug)]
pub struct UnreadableTool(String);

impl std::fmt::Display for UnreadableTool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the log records a tool in an unknown shape: {}", self.0)
    }
}

impl std::error::Error for UnreadableTool {}
