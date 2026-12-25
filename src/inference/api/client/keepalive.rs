//! The cache keepalive ping and the triage-lineage primer (docs/transport.md).

use super::*;

use crate::inference::api::messages::UsageWithCost;

/// Why a keepalive ping failed (docs/transport.md). A distinct type from the
/// transport's boxed [`Error`] because the keepalive loop's retry decision is a
/// function of the HTTP status: a request the upstream rejects as malformed will
/// be rejected identically on the next tick, so the loop must be able to read the
/// status structurally rather than parse an error string.
#[derive(Debug)]
pub enum KeepaliveError {
    /// The upstream answered with a non-2xx. `status` is `None` when the response
    /// carried no status line at all; `body` is the upstream's text.
    Status { status: Option<u16>, body: String },
    /// Anything before or after the status: connection failure, unreadable body,
    /// a response that did not parse.
    Other(Error),
    /// Nothing was sent: the connection needs login (docs/transport.md). The beat is
    /// skipped and the keepalive stays on, since a new login lets the next one
    /// through.
    NeedsLogin(NeedsLogin),
}

impl KeepaliveError {
    pub fn other(e: impl Into<Error>) -> Self {
        Self::Other(e.into())
    }

    /// Whether this failure will recur identically on the next ping — the upstream
    /// rejected the request itself, not the moment. True for the 4xx range except
    /// 408 (request timeout) and 429 (rate limit), which describe the moment, and
    /// 401 and 403, which describe the credential: the credential is a shared cell
    /// its source can replace under a running host (`AuthValue`), so a rejected one
    /// may be accepted by the next ping.
    pub fn is_permanent(&self) -> bool {
        match self {
            Self::Status {
                status: Some(s), ..
            } => (400..500).contains(s) && ![401, 403, 408, 429].contains(s),
            _ => false,
        }
    }

    /// Whether the body contains a condition no retry changes before it resets — the
    /// Codex backend's `usage_limit_reached` arrives as a 429, classified from the status
    /// alone as a moment (`api/failure.rs`). The same request would succeed after a
    /// reset, so this is not [`is_permanent`](Self::is_permanent).
    pub fn is_exhausted(&self) -> bool {
        match self {
            Self::Status { body, .. } => classify_body(body) == FailureClass::Terminal,
            Self::Other(_) | Self::NeedsLogin(_) => false,
        }
    }

    /// When an exhausted limit resets, in epoch milliseconds, where present in the body
    /// (`error.resets_at`, in seconds, on the Codex backend).
    pub fn resets_at(&self) -> Option<u64> {
        let Self::Status { body, .. } = self else {
            return None;
        };
        let value: Value = serde_json::from_str(body).ok()?;
        let secs = value.get("error")?.get("resets_at")?.as_u64()?;
        Some(secs.saturating_mul(1000))
    }
}

impl std::fmt::Display for KeepaliveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Status {
                status: Some(status),
                body,
            } => write!(f, "keepalive returned {status}: {body}"),
            Self::Status { status: None, body } => {
                write!(f, "keepalive returned no status: {body}")
            }
            Self::Other(e) => f.write_str(&with_sources(e.as_ref())),
            Self::NeedsLogin(needs) => write!(f, "{needs}"),
        }
    }
}

impl std::error::Error for KeepaliveError {}

impl Client {
    /// A cache-keepalive ping (docs/transport.md): a **non-streaming**
    /// round-trip over the same prefix a real turn would send, capped at
    /// [`Provider::keepalive_output_cap`] (`max_tokens: 0` on Anthropic, 16 on
    /// OpenRouter, which reads 0 as unset). Returns only the `usage`; of the ping, the log
    /// has its request stages and no assistant entry.
    ///
    /// Non-streaming because `max_tokens: 0` is rejected with `stream: true`. The
    /// prefix bytes must match a real request's **exactly** or the ping writes a
    /// *new* cache entry instead of refreshing the live one — which is why it
    /// takes the caller's request — turns, `tools`, and `tool_choice` — and reuses the
    /// client's own `system`, rather than reconstructing any of them. A request the
    /// forced-choice fallback sent ([`SentRequest::unforced`]) goes out as the fallback
    /// did: thinking off, or adaptive at `low` where the thinking-off recovery's
    /// record replaces that spelling (docs/transport.md).
    ///
    /// On the Responses and Completions dialects the ping is an ordinary streamed
    /// request with the output capped at [`Provider::keepalive_output_cap`]
    /// ([`Self::streamed_keepalive`]). `origin` tags the ping's stages: `Keepalive` for
    /// the main loop, `TriageKeepalive` for the triage lineage (docs/transport.md).
    pub async fn keepalive(
        &self,
        origin: RequestOrigin,
        request: &SentRequest,
    ) -> Result<RequestUsage, KeepaliveError> {
        let triage_client = request
            .triage_reasoning
            .map(|mode| self.for_triage_reasoning(mode));
        let client = triage_client.as_ref().unwrap_or(self);
        let unforced;
        let client = if request.unforced {
            unforced = client.unforced();
            &unforced
        } else {
            client
        };
        client
            .ping(origin, &request.turns, &request.tools, request.choice)
            .await
    }

    /// [`Self::keepalive`] on the client the request goes out on.
    async fn ping(
        &self,
        origin: RequestOrigin,
        turns: &[WireTurn],
        tools: &[ToolDefinition],
        tool_choice: ToolChoice,
    ) -> Result<RequestUsage, KeepaliveError> {
        if matches!(
            self.dialect(),
            WireDialect::Responses | WireDialect::Completions
        ) {
            return self
                .with_origin(origin)
                .streamed_keepalive(turns, tools, tool_choice)
                .await;
        }
        self.ping_with_thinking_dropped(origin, turns, tools, tool_choice)
            .await
    }

    /// One Messages ping: a single POST, with the setting for refused thinking where this
    /// client's requests carry it.
    pub(super) async fn messages_ping(
        &self,
        origin: RequestOrigin,
        turns: &[WireTurn],
        tools: &[ToolDefinition],
        tool_choice: ToolChoice,
    ) -> Result<RequestUsage, KeepaliveError> {
        let messages = encode_messages(turns, self.image_placement(), self.breakpoint_placement());
        // The turn's own envelope, thinking and effort included (docs/transport.md): on
        // Anthropic a ping whose thinking differs from the turn's misses the
        // message-level cache and writes a fresh entry instead of refreshing the live
        // one. `max_tokens: 0` takes thinking on and any effort.
        let request = self.messages_request(
            &messages,
            tools,
            tool_choice,
            self.endpoint.provider.keepalive_output_cap(),
            false,
        );
        let body = serde_json::to_string(&request).map_err(KeepaliveError::other)?;
        // Non-streaming, so the ping has no first byte: it is sent, then it ends or fails.
        let trace = Trace::begin(self.stages.as_ref(), origin, &self.active_trace);
        if let Some(trace) = &trace {
            trace.sent(Some(OutputLimit::Tokens(request.max_tokens)));
        }
        let result = self
            .keepalive_exchange(body, self.drops_mismatched_thinking(&tool_choice))
            .await;
        if let Some(trace) = trace {
            match &result {
                Ok(_) => trace.ended(None),
                Err(e) => trace.failed(&e.to_string()),
            }
        }
        result
    }

    /// The Messages keepalive's POST and read, split from [`Self::keepalive`] so the
    /// trace closes on every exit.
    async fn keepalive_exchange(
        &self,
        body: String,
        drops_thinking: bool,
    ) -> Result<RequestUsage, KeepaliveError> {
        let auth = self
            .endpoint
            .auth_value
            .current()
            .await
            .map_err(KeepaliveError::NeedsLogin)?;
        let conn = self.post(auth, drops_thinking);
        let mut conn = conn.with_body(body).await.map_err(KeepaliveError::other)?;
        let status = conn.status().map(|s| s as u16);
        if !status.is_some_and(|s| (200..300).contains(&s)) {
            let body = read_error_body(&mut conn)
                .await
                .map_err(KeepaliveError::other)?;
            return Err(KeepaliveError::Status { status, body });
        }
        let text = conn
            .response_body()
            .read_string()
            .await
            .map_err(KeepaliveError::other)?;
        serde_json::from_str::<KeepaliveResponse>(&text)
            .map(|response| {
                response
                    .into_request_usage()
                    .with_issuing_endpoint(self.endpoint.clone())
            })
            .map_err(KeepaliveError::other)
    }

    /// The streamed keepalive (docs/transport.md): the turn's own envelope, streamed,
    /// with the output capped at [`Provider::keepalive_output_cap`]. Neither Responses
    /// nor Completions has a `max_tokens: 0`, and the Codex backend resumes a cached prefix only where an
    /// earlier request ended, so the ping re-sends the last request's input whole —
    /// what the keepalive loop's lopped projection is — and pays a cached read plus
    /// the capped output.
    async fn streamed_keepalive(
        &self,
        turns: &[WireTurn],
        tools: &[ToolDefinition],
        tool_choice: ToolChoice,
    ) -> Result<RequestUsage, KeepaliveError> {
        let completion = self
            .send(
                turns,
                tools,
                tool_choice,
                Some(self.endpoint.provider.keepalive_output_cap()),
                |_| {},
            )
            .await
            .map_err(|e| {
                if let Some(open) = e.downcast_ref::<OpenError>() {
                    return KeepaliveError::Status {
                        status: open.status(),
                        body: open.to_string(),
                    };
                }
                match e.downcast::<NeedsLogin>() {
                    Ok(needs) => KeepaliveError::NeedsLogin(*needs),
                    Err(e) => KeepaliveError::Other(e),
                }
            })?;
        // The one marked completion a ping returns usage for is the output cap's cut of
        // a tool call, with the input accounted for (`cut_at_the_cap`,
        // docs/transport.md). Every other mark is the failure it says: a stream that
        // died, a failed response, arguments unparseable for a reason the cap had no
        // part in.
        if let Some(why) = completion.upstream_failure()
            && !cut_at_the_cap(&completion)
        {
            return Err(KeepaliveError::other(why.to_string()));
        }
        Ok(self.request_usage(&completion))
    }

    /// Whether this client can plant a triage-lineage primer (docs/transport.md): a
    /// Responses lineage with an implicit cache. [`Self::prime`] keys on it, and so does
    /// what the triage keepalive re-sends: the primer where it plants, the last result
    /// triage's request elsewhere.
    pub(crate) fn plants_primer(&self) -> bool {
        self.dialect() == WireDialect::Responses && self.prompt_cache == PromptCachePolicy::Implicit
    }

    /// The triage-lineage primer (docs/transport.md): the turn's
    /// own input replayed so a later triage extends a request that ended where the main
    /// one did. Shaped exactly like the keepalive's Responses ping — the turn envelope
    /// with the backend-minimum output cap — because it is the same write: a cached
    /// read plus the capped output. `None` where no implicit lineage exists to plant
    /// in (anything but Responses-with-implicit-policy), so the caller sends nothing
    /// speculative there; the triage then goes out unprimed, the failure mode being fixed.
    ///
    /// The primer is for the write, not the read, so a marked output does not fail it:
    /// a 16-token budget at a call-eliciting position truncates the model's function
    /// call mid-arguments, which marks the completion without unmaking its input
    /// prefix — the provider still processed (and wrote) the whole replayed prefix.
    /// Only a response with no accounted input is evidence nothing was planted.
    pub(crate) async fn prime(
        &self,
        turns: &[WireTurn],
        tools: &[ToolDefinition],
        tool_choice: ToolChoice,
    ) -> Option<Result<RequestUsage, Error>> {
        if !self.plants_primer() {
            return None;
        }
        let completion = match self
            .with_origin(RequestOrigin::TriagePrimer)
            .send(
                turns,
                tools,
                tool_choice,
                Some(self.endpoint.provider.keepalive_output_cap()),
                |_| {},
            )
            .await
        {
            Ok(completion) => completion,
            Err(e) => return Some(Err(e)),
        };
        let usage = self.request_usage(&completion);
        if usage.usage.input == 0 {
            let why = completion
                .upstream_failure()
                .unwrap_or("primer response carried no usage")
                .to_string();
            return Some(Err(Box::new(std::io::Error::other(why))));
        }
        Some(Ok(usage))
    }
}

/// Whether `completion` is the output cap cutting a tool call off mid-arguments,
/// with the input accounted for — the one mark a ping returns usage for.
///
/// The cap is the discriminator, and it is structural: the assembler marks the cut
/// only on a terminal event, so a stream that ended without one and a
/// `response.failed` answer are both unmarked. A call has to be present for the cut
/// to be a cut, which the derived view's `Err` shows as surely as a non-empty list
/// does — it refuses exactly the arguments the cap cut. The input has to be
/// accounted for, counted with the cache reads and writes a fully cached ping's
/// answer carries, so a response with no usage behind it still fails. An operator's
/// interrupt and a terminal condition the provider named are failures whatever
/// finish they arrived with.
///
/// (docs/transport.md)
fn cut_at_the_cap(completion: &Completion) -> bool {
    let has_call = match completion.assistant_output().tool_calls() {
        Ok(calls) => !calls.is_empty(),
        Err(_) => true,
    };
    completion.hit_output_cap()
        && has_call
        && completion.usage.prompt_tokens() > 0
        && !completion.operator_abort()
        && completion.terminal_failure().is_none()
}

/// The non-streamed Messages body a keepalive ping returns: the id, model and serving
/// upstream, the `usage` with its inline cost, and — since a ping sends the cache
/// diagnostics opt-in like any other request on the main prefix — the provider's own
/// attribution of a cache miss (docs/transport.md).
#[derive(Deserialize)]
pub(crate) struct KeepaliveResponse {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    provider: Option<String>,
    usage: UsageWithCost,
    #[serde(default)]
    diagnostics: Option<CacheDiagnosticsResult>,
}

impl KeepaliveResponse {
    pub(crate) fn into_request_usage(self) -> RequestUsage {
        RequestUsage {
            id: self.id,
            model: self.model,
            usage: self.usage.usage.normalized(),
            cache_miss: self.diagnostics.and_then(|d| d.cache_miss_reason),
            receipt: Receipt {
                served_by: self.provider,
                cost: self.usage.cost.into_inline(),
            },
            issuing_endpoint: None,
        }
    }
}
