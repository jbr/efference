# Custom connection recipes

efference has built-in connections for the OpenAI API, Codex with ChatGPT sign-in (OAuth), OpenRouter, the Anthropic API, and TypeSafe (for the permission spotter only). For these, use `efference setup`; see [Credentials](credentials.md) for sign-in and API key options. The recipes below are for **additional providers** you can connect to directly through a compatible OpenAI Chat Completions or Responses API.
<!-- src: src/record/log/provider.rs::Provider; src/setup/manage.rs; src/config/user_config.rs::ConnectionConfig; src/inference/api/provider/http.rs -->

## Add a connection

1. Copy the table for your provider into `~/.efference/config.toml`. Copy only the tables you intend to use.
   <!-- src: src/config/user_config.rs::CONFIG_RELATIVE_PATH, InferenceConfig, ConnectionConfig -->
2. Make the provider's API key available in the named environment variable before starting efference. The `key` field is the **variable name**, not the API key itself. To use a keychain or another credential source instead, see [Credentials](credentials.md).
   <!-- src: src/inference/registry.rs; src/bin/efference/serve.rs::refuse_broken_connections -->
3. If you have a host running, restart it. In a new session, enter the model as `<connection>/<model-id>`, using the table name after `connections.` and the exact API model ID from the provider. Choose a model that supports streaming and function tools on the API in the recipe; a model that can chat isn't necessarily suitable for a coding session.
   <!-- src: src/bin/efference/serve.rs::host; src/inference/registry.rs::parse_model; src/inference/api/provider/dialect.rs; src/inference/api/test/completions.rs -->

Use the base URL as shown. efference appends `/chat/completions` for `dialect = "completions"` or `/responses` for `dialect = "responses"`. These are connection examples, not a guarantee that every model on the service works with efference.
<!-- src: src/inference/api/provider/http.rs -->

## DeepSeek

Use the [DeepSeek API](https://api-docs.deepseek.com/), which lists the current API model IDs in its quickstart.

```toml
[connections.deepseek]
dialect = "completions"
base-url = "https://api.deepseek.com"
auth = { kind = "env", key = "DEEPSEEK_API_KEY" }
```
<!-- src: src/config/user_config.rs::ConnectionConfig; src/inference/api/provider/http.rs -->

## Google Gemini

Use a Gemini API key from Google AI Studio and Google's [OpenAI compatibility endpoint](https://ai.google.dev/gemini-api/docs/openai), not a Vertex AI endpoint. See the [Gemini model catalog](https://ai.google.dev/gemini-api/docs/models).

```toml
[connections.gemini]
dialect = "completions"
base-url = "https://generativelanguage.googleapis.com/v1beta/openai"
auth = { kind = "env", key = "GEMINI_API_KEY" }
```
<!-- src: src/config/user_config.rs::ConnectionConfig; src/inference/api/provider/http.rs -->

## Groq

Use the [GroqCloud Chat Completions API](https://console.groq.com/docs/api-reference). Check the [Groq model catalog](https://console.groq.com/docs/models) for the ID of the model you want to run.

```toml
[connections.groq]
dialect = "completions"
base-url = "https://api.groq.com/openai/v1"
auth = { kind = "env", key = "GROQ_API_KEY" }
```
<!-- src: src/config/user_config.rs::ConnectionConfig; src/inference/api/provider/http.rs -->

## Meta

Use the [Meta Model API](https://dev.meta.ai/docs/api-reference) with the Responses dialect. See Meta's [quickstart](https://dev.meta.ai/docs/quickstart) for API access and model selection.

```toml
[connections.meta]
dialect = "responses"
base-url = "https://api.meta.ai/v1"
auth = { kind = "env", key = "META_API_KEY" }
```
<!-- src: src/config/user_config.rs::ConnectionConfig; src/inference/api/provider/http.rs -->

## Mistral

Use the [Mistral Chat API](https://docs.mistral.ai/api/endpoint/chat) and choose a model from the [Mistral model catalog](https://docs.mistral.ai/models).

```toml
[connections.mistral]
dialect = "completions"
base-url = "https://api.mistral.ai/v1"
auth = { kind = "env", key = "MISTRAL_API_KEY" }
```
<!-- src: src/config/user_config.rs::ConnectionConfig; src/inference/api/provider/http.rs -->

## Moonshot AI (Kimi)

Use the international [Kimi Chat Completions API](https://platform.kimi.ai/docs/api/chat). That reference lists the model IDs accepted by the endpoint.

```toml
[connections.kimi]
dialect = "completions"
base-url = "https://api.moonshot.ai/v1"
auth = { kind = "env", key = "MOONSHOT_API_KEY" }
```
<!-- src: src/config/user_config.rs::ConnectionConfig; src/inference/api/provider/http.rs -->

## OpenCode Go

This URL is for the [OpenCode Go plan](https://opencode.ai/docs/console/go/), not pay-as-you-go. Choose a model available through Chat Completions; the [OpenCode harness setup docs](https://opencode.ai/docs/console/harnesses/) show which API paths to use. Go requires a stable conversation ID. With `session-header` set, efference sends its session ID as `x-opencode-session`.
<!-- src: src/inference/registry.rs; src/inference/api/test/completions.rs::configured_session_header_is_stable_across_retries_turns_and_roles -->

```toml
[connections.opencode]
dialect = "completions"
base-url = "https://opencode.ai/inference/go/openai/v1"
auth = { kind = "env", key = "OPENCODE_API_KEY" }
session-header = "x-opencode-session"
```
<!-- src: src/config/user_config.rs::ConnectionConfig; src/inference/api/provider/http.rs -->

## xAI (Grok)

Use xAI's [Responses API](https://docs.x.ai/developers/model-capabilities/text/generate-text) and choose a model from the [xAI model catalog](https://docs.x.ai/developers/models).

```toml
[connections.xai]
dialect = "responses"
base-url = "https://api.x.ai/v1"
auth = { kind = "env", key = "XAI_API_KEY" }
```
<!-- src: src/config/user_config.rs::ConnectionConfig; src/inference/api/provider/http.rs -->

## Z.AI (GLM Coding Plan)

Use the dedicated [GLM Coding Plan endpoint](https://docs.z.ai/devpack/quick-start), not the general-purpose Z.AI API URL. The plan docs list the available models.

```toml
[connections.z-ai]
dialect = "completions"
base-url = "https://api.z.ai/api/coding/paas/v4"
auth = { kind = "env", key = "Z_AI_API_KEY" }
```
<!-- src: src/config/user_config.rs::ConnectionConfig; src/inference/api/provider/http.rs -->
