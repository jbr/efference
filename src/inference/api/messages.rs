//! The Messages dialect's own spellings (docs/transport.md): what its responses and
//! requests call the things every dialect has. The stream side is `assembler.rs`.

use super::*;

/// The `usage` object on a response. [`Self::normalized`] restates it as the harness's
/// [`Usage`]; its `input_tokens` is already only the uncached part, so nothing is
/// subtracted here as the other dialects' readers do.
///
/// Every field needs both `#[serde(default)]` and [`null_or_missing`], because
/// providers report a count they have nothing to say about in two different
/// ways: Anthropic omits the field, while OpenRouter-fronted upstreams send it
/// present with an explicit `null`. `default` alone covers only the absent case;
/// a present `null` still hits the `u64` and errors the whole response away.
// `expecting` is the text of the parse error a response with no usage object leaves in
// the log.
#[derive(Deserialize)]
#[serde(expecting = "struct Usage")]
pub(super) struct WireUsage {
    #[serde(default, deserialize_with = "null_or_missing")]
    input_tokens: u64,
    #[serde(default, deserialize_with = "null_or_missing")]
    output_tokens: u64,
    #[serde(default, deserialize_with = "null_or_missing")]
    cache_creation_input_tokens: u64,
    #[serde(default, deserialize_with = "null_or_missing")]
    cache_read_input_tokens: u64,
}

impl WireUsage {
    pub(super) fn normalized(&self) -> Usage {
        Usage {
            input: self.input_tokens,
            output: self.output_tokens,
            cache_write: self.cache_creation_input_tokens,
            cache_read: self.cache_read_input_tokens,
        }
    }
}

/// Deserialize a `u64` that a provider may send as an explicit JSON `null` (or omit
/// entirely, when paired with `#[serde(default)]`), folding both to 0.
fn null_or_missing<'de, D>(deserializer: D) -> Result<u64, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Option::<u64>::deserialize(deserializer)?.unwrap_or_default())
}

/// A `usage` object read as its token counts and its inline cost together.
#[derive(Deserialize)]
pub(super) struct UsageWithCost {
    #[serde(flatten)]
    pub(super) usage: WireUsage,
    #[serde(flatten)]
    pub(super) cost: UsageCost,
}

/// `tool_choice` in the Messages spelling. A forced choice also sets
/// `disable_parallel_tool_use`, because its answer is one verdict; `auto` omits the field.
#[derive(Serialize)]
pub(super) struct WireToolChoice {
    #[serde(rename = "type")]
    kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<&'static str>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    disable_parallel_tool_use: bool,
}

impl From<ToolChoice> for WireToolChoice {
    fn from(choice: ToolChoice) -> Self {
        match choice {
            ToolChoice::Auto => Self {
                kind: "auto",
                name: None,
                disable_parallel_tool_use: false,
            },
            ToolChoice::Forced(name) => Self {
                kind: "tool",
                name: Some(name),
                disable_parallel_tool_use: true,
            },
        }
    }
}
