import { describe, expect, it } from "vitest";
import type { StoppedAt } from "../api/types.ts";
import { gapText, resumedLine } from "./resumed.ts";

describe("the resumed notice", () => {
  it("writes the gap as the wire notice does", () => {
    expect(gapText(45_000)).toBe("45s");
    expect(gapText(12 * 60_000)).toBe("12m");
    expect(gapText(3 * 3_600_000 + 5 * 60_000)).toBe("3h 5m");
    expect(gapText(2 * 86_400_000 + 4 * 3_600_000)).toBe("2d 4h");
  });

  it("states a clean restart plainly", () => {
    expect(resumedLine({ gap_ms: 300_000 }, 50)).toBe(
      "session resumed after 5m.",
    );
  });

  it("says where the session stopped, in the words of the Rust renderer", () => {
    const line = (stopped_at: StoppedAt) =>
      resumedLine({ gap_ms: 480_000, pending_calls: ["a"], stopped_at }, 50);
    expect(line({ kind: "question", call_id: "a" })).toBe(
      "session resumed after 8m. Its question is open again.",
    );
    expect(
      line({ kind: "gate", call_id: "a", call: "bash `rm -r build`" }),
    ).toBe(
      "session resumed after 8m. The held call is waiting for a decision again.",
    );
    expect(
      line({ kind: "call", call_id: "a", call: "bash `echo hello`" }),
    ).toBe(
      "session resumed after 8m. It stopped before running bash `echo hello`; nothing runs until it is continued or sent a message.",
    );
    expect(line({ kind: "results", count: 1 })).toBe(
      "session resumed after 8m. It stopped with 1 result awaiting triage; nothing runs until it is continued or sent a message.",
    );
    expect(line({ kind: "results", count: 2 })).toBe(
      "session resumed after 8m. It stopped with 2 results awaiting triage; nothing runs until it is continued or sent a message.",
    );
  });

  it("keeps the generic sentence for an entry with no stop point", () => {
    expect(resumedLine({ gap_ms: 480_000, pending_calls: ["a"] }, 50)).toBe(
      "session resumed after 8m. The session stopped with 1 tool call pending; nothing runs until the operator acts.",
    );
  });

  it("names lost processes, pending calls and skipped entries", () => {
    const line = resumedLine(
      {
        gap_ms: 1_000,
        lost_processes: ["p#1", "p#2"],
        pending_calls: ["a", "b"],
        resumes_after: 40,
      },
      44,
    );
    expect(line).toContain("p#1, p#2");
    expect(line).toContain(
      "2 tool calls pending; nothing runs until the operator acts.",
    );
    expect(line).toContain("3 entries after seq 40 were not restored");
  });

  it("does not claim skipped entries when none were", () => {
    expect(resumedLine({ gap_ms: 0, resumes_after: 49 }, 50)).not.toContain(
      "did not end cleanly",
    );
  });
});
