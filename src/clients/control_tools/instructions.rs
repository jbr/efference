//! What a harness mounting `efference mcp` is told about the server (docs/operating.md),
//! in its `initialize` answer.

use super::resources::ModelResources;
use mcplease::ServerConfig;

/// The configuration `efference mcp` serves (docs/operating.md): its identity, these
/// instructions, and the model catalogue's resources (docs/model-catalog.md).
pub fn server_config() -> ServerConfig<ModelResources> {
    ServerConfig::new(mcplease::server_info!())
        .with_instructions(MCP_INSTRUCTIONS)
        .with_resources(ModelResources)
}

/// What a mounting harness is told about this server (docs/operating.md): what the
/// tools drive, what driving means, and which call answers each thing an agent can be
/// waiting on.
pub const MCP_INSTRUCTIONS: &str = "\
Drive the agents on one efference host. Each agent is a session on this host running \
its own agent loop; its id names both. `create` starts one in a working directory; \
every other tool takes the id as `agent`, which only `status` and `wait` leave out.

Before choosing a model, read the MCP resource `efference://models` for exact configured \
connection/model slugs, known capabilities and prices. Its resource template supports \
combined connection, q, role, limit and offset filters; main and triage have identical \
compatibility. Rankings use system-wide decayed past picks, not task recommendations.

`status` shows where an agent stands; with no agent, one line per agent. A status that \
waits on you ends with the exact call that answers it, its seq filled in.

You drive every agent on this host, so a `message` is its next user message — written \
in its `text` argument, which is not `decide`'s `message` (that is the note an agent \
goes on under when its call is denied): delivered at once when it is idle, otherwise \
queued behind its current step or a held call, and the answer says which. An empty \
`text` continues an agent that stopped or paused.

A gate is an agent holding a tool call its permission rungs did not clear: nothing runs \
until `decide` names the call's seq with allow (a message is sent with its result) or deny \
(with a message the agent goes on under it; without one its turn ends). Escalate leaves \
it held and asks the operator, the person at efference's own clients, with your message \
as a note to them. The agent \
never sees an approval, only a denial and its message, so feedback names the visible tool \
choice, not the gate.

A question (its status shows asking) is answered by `message` with the answer in `text` \
and `reply_to` set to the question's seq — `reply_to` is for that intentional answer \
only. A `message` without `reply_to` while a question is pending is left in the agent's \
inbox as a note: the question stays pending, the agent reads the note at its next \
triage point, and the answer says it was left.

`transcript` is what an agent said and did, new since your last read by default; `seq` \
reads one entry in full. `interrupt` stops what it is doing; `archive` ends it and the \
agents it created.

Waiting: in Claude Code, open a Monitor on the `follow:` URL that `create` or \
`status(follow: true)` gives you; each decision point (a gate, a question, a turn ending, \
a stop, an end) arrives as a notification. `wait` is the path for other clients: the next \
status you have not seen of the agents you created or named with `agent`; keep its \
`timeout_s` under your tool timeout.";
