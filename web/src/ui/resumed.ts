// The reopen notice a `Resumed` entry carries (docs/resumption.md), in the words of the
// Rust transcript renderer (`render_resumed`, src/record/project/render.rs), minus its
// leading glyph. The model's wire carries no notice: the entry projects nothing.

import type { Resumed, StoppedAt } from "../api/types.ts";
import type { Seq } from "../api/entry.ts";

/** A gap as the wire notice writes it: `45s`, `12m`, `3h 5m`, `2d 4h`. */
export function gapText(gapMs: number): string {
  const secs = Math.floor(gapMs / 1000);
  if (secs < 60) return `${secs}s`;
  if (secs < 3600) return `${Math.floor(secs / 60)}m`;
  if (secs < 86400) {
    return `${Math.floor(secs / 3600)}h ${Math.floor((secs % 3600) / 60)}m`;
  }
  return `${Math.floor(secs / 86400)}d ${Math.floor((secs % 86400) / 3600)}h`;
}

/** The sentence for where the session stopped. */
function stopSentence(stopped: StoppedAt): string {
  switch (stopped.kind) {
    case "question":
      return " Its question is open again.";
    case "gate":
      return " The held call is waiting for a decision again.";
    case "call":
      return ` It stopped before running ${stopped.call}; nothing runs until it is continued or sent a message.`;
    case "results": {
      const noun = stopped.count === 1 ? "result" : "results";
      return ` It stopped with ${stopped.count} ${noun} awaiting triage; nothing runs until it is continued or sent a message.`;
    }
  }
}

/** The notice for a `Resumed` entry at `at`. */
export function resumedLine(resumed: Resumed, at: Seq): string {
  let out = `session resumed after ${gapText(resumed.gap_ms)}.`;
  const lost = resumed.lost_processes ?? [];
  if (lost.length > 0) {
    out +=
      " Background processes no longer monitored, output no longer captured, " +
      `still running or not unknown: ${lost.join(", ")}.`;
  }
  const pending = resumed.pending_calls?.length ?? 0;
  if (resumed.stopped_at != null) {
    out += stopSentence(resumed.stopped_at);
  } else if (pending > 0) {
    // An entry written before the stop point was recorded.
    const noun = pending === 1 ? "call" : "calls";
    out +=
      ` The session stopped with ${pending} tool ${noun} pending; nothing ` +
      `runs until the operator acts.`;
  }
  const after = resumed.resumes_after;
  if (after != null && after + 1 < at) {
    const count = at - (after + 1);
    const [noun, were, they] =
      count === 1
        ? ["entry", "was", "it may include a tool call that ran"]
        : ["entries", "were", "they may include tool calls that ran"];
    out +=
      ` The session did not end cleanly: ${count} ${noun} after seq ${after} ` +
      `${were} not restored, and ${they}.`;
  }
  return out;
}
