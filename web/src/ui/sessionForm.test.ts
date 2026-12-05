// Launch draft rules (docs/web-session-creation.md): request conversion,
// preview freshness, issue placement, and creation guards.

import { expect, test } from "vitest";
import type {
  ModelSelection,
  PreviewIssue,
  ProjectEntry,
  ResolvedOptions,
} from "../api/types.ts";
import {
  EFFORTS,
  type Draft,
  canStart,
  creationRequest,
  draftFor,
  emptyDraft,
  locationFor,
  modelText,
  nextRequest,
  orphanIssues,
  previewPins,
  rowKey,
  sessionRequest,
  showsConfig,
  startRefusal,
  triageText,
  withDraftLocation,
} from "./sessionForm.ts";

const entry = (over: Partial<ProjectEntry> = {}): ProjectEntry => ({
  label: "efference",
  cwd: "/Users/jbr/code/efference",
  config: null,
  config_key: "/Users/jbr/code/efference/efference.toml",
  last_used_at: 100,
  ...over,
});

/** A draft through the constructor production uses, the way the tests are meant
 * to build inputs. */
const draft = (over: Partial<Draft> = {}): Draft => ({
  ...emptyDraft("/tmp/one"),
  ...over,
});

/** A preview answer with nothing flagged, or with the issues named. */
const answer = (issues: ResolvedOptions["issues"] = []): ResolvedOptions =>
  ({
    effective: {
      main: { value: null, source: null },
      spotter: { value: null, source: null },
      triage: { value: null, source: null },
      effort: { value: null, source: "provider_default" },
    },
    issues,
  }) as ResolvedOptions;

/** An answer whose named effective fields override the empty ones. */
const resolved = (
  effective: Partial<ResolvedOptions["effective"]>,
): ResolvedOptions => ({
  ...answer(),
  effective: { ...answer().effective, ...effective },
});

const selection = (connection: string, model: string): ModelSelection => ({
  connection,
  model,
  provider: "openai",
});

test("a draft asks for its directory, and names a configuration only when it has one", () => {
  expect(sessionRequest(draft())).toEqual({
    cwd: "/tmp/one",
  });
  expect(sessionRequest(draft({ config: "/tmp/one/alt.toml" }))).toEqual({
    cwd: "/tmp/one",
    config: "/tmp/one/alt.toml",
  });
});

test("the request carries no environment: the host establishes it", () => {
  // The whole of what creating from a browser changes. A client cannot supply
  // an environment worth supplying, and an omitted one is a different request
  // from an empty one (docs/control-api.md, docs/env.md).
  expect(Object.keys(sessionRequest(draft()))).toEqual(["cwd"]);
});

test("an override is sent; an untouched field is not sent at all", () => {
  // Inheriting sends nothing, which is what makes an inherited default
  // distinguishable from an explicit one on the wire — and why the form posts
  // its overrides rather than the effective values it was shown.
  expect(sessionRequest(draft())).toEqual({ cwd: "/tmp/one" });
  expect(
    sessionRequest(
      draft({
        effort: "high",
        main: { connection: "openrouter", model: "z-ai/gl" },
        spotter: { connection: "typesafe", model: "jev-latest" },
        triage: { mode: "separate", connection: "openai", model: "gpt-5" },
      }),
    ),
  ).toEqual({
    cwd: "/tmp/one",
    effort: "high",
    connection: "openrouter",
    model: "z-ai/gl",
    spotter_connection: "typesafe",
    spotter_model: "jev-latest",
    triage: { mode: "separate", connection: "openai", model: "gpt-5" },
  });
});

test("triage sharing main sends nothing of its own", () => {
  expect(sessionRequest(draft({ triage: { mode: "inherit" } }))).toEqual({
    cwd: "/tmp/one",
  });
});
test("an explicit Same as main is an override, distinct from inheritance", () => {
  // Inheriting sends nothing (above); an explicit shared is a request, because
  // it also overrides a configured separate default.
  expect(sessionRequest(draft({ triage: { mode: "shared" } }))).toEqual({
    cwd: "/tmp/one",
    triage: { mode: "shared" },
  });
});

test("creation pins each untouched role with the effective identity shown", () => {
  const shown = resolved({
    main: { source: "history", value: selection("brain", "gpt-5.6") },
    spotter: {
      source: "main_provider",
      value: selection("brain", "gpt-5.6-mini"),
    },
    triage: {
      source: "decision_connection",
      value: {
        mode: "separate",
        connection: "brain",
        model: "gpt-5.6-terra",
        auto_choice: false,
        provider: "openai",
      },
    },
  });
  expect(creationRequest(draft(), shown)).toEqual({
    cwd: "/tmp/one",
    pins: {
      main: { connection: "brain", model: "gpt-5.6" },
      spotter: { connection: "brain", model: "gpt-5.6-mini" },
      triage: {
        mode: "separate",
        connection: "brain",
        model: "gpt-5.6-terra",
        auto_choice: false,
      },
    },
  });
  // The preview body never carries pins: it asks the host to resolve the draft.
  expect(sessionRequest(draft())).toEqual({ cwd: "/tmp/one" });
});

test("a touched role is sent as itself and is not pinned", () => {
  const shown = resolved({
    main: { source: "request", value: selection("brain", "gpt-5.6") },
    spotter: { source: "history", value: selection("brain", "gpt-5.6-mini") },
    triage: {
      source: "request",
      value: {
        mode: "separate",
        connection: "brain",
        model: "gpt-5.6-terra",
        auto_choice: true,
        provider: "openai",
      },
    },
  });
  const edited = draft({
    main: { connection: "brain", model: "gpt-5.6" },
    triage: { mode: "separate", connection: "brain", model: "gpt-5.6-terra" },
  });
  expect(previewPins(edited, shown)).toEqual({
    spotter: { connection: "brain", model: "gpt-5.6-mini" },
  });
});

test("an untouched shared triage pins the mode; an explicit one is not pinned", () => {
  const shown = resolved({
    triage: { source: "shared_main", value: { mode: "shared" } },
  });
  expect(previewPins(draft(), shown)).toEqual({ triage: { mode: "shared" } });
  const explicit = draft({ triage: { mode: "shared" } });
  expect(sessionRequest(explicit)).toEqual({
    cwd: "/tmp/one",
    triage: { mode: "shared" },
  });
  expect(previewPins(explicit, shown)).toBeUndefined();
});

test("a role with no effective value pins nothing", () => {
  expect(previewPins(draft(), answer())).toBeUndefined();
  expect(creationRequest(draft(), answer())).toEqual({ cwd: "/tmp/one" });
});

test("the worktree toggle is sent only when on", () => {
  // Untouched is omitted, like every other uninherited field — the host
  // defaults it false (docs/worktrees.md).
  expect(sessionRequest(draft())).toEqual({ cwd: "/tmp/one" });
  expect(sessionRequest(draft({ worktree: true }))).toEqual({
    cwd: "/tmp/one",
    worktree: true,
  });
});

test("an issue is said once — by its row, or beside Start", () => {
  const issues: PreviewIssue[] = [
    {
      field: "effort",
      code: "invalid_selection",
      message: "not a level this model offers",
    },
    { field: "config", code: "invalid_config", message: "will not load" },
  ];
  // The row states its own problem where the operator is editing it; repeating
  // it under the button would say it twice. A configuration belongs to the
  // location, which is displayed rather than edited, so it has no row.
  expect(orphanIssues(issues)).toEqual([
    { field: "config", code: "invalid_config", message: "will not load" },
  ]);
  expect(orphanIssues([])).toEqual([]);
});

test("a resolved value is shown as the slug a reader recognizes", () => {
  expect(
    modelText({
      connection: "openrouter",
      provider: "openrouter",
      model: "z-ai/gl",
    }),
  ).toBe("openrouter/z-ai/gl");
  expect(modelText(null)).toBe(null);
  // Sharing main is the source's to say; repeating the model in the value
  // column would state it twice.
  expect(triageText({ mode: "shared" })).toBe(null);
  expect(
    triageText({
      mode: "separate",
      connection: "openai",
      provider: "openai",
      model: "gpt-5",
      auto_choice: false,
    }),
  ).toBe("openai/gpt-5");
});

test("the effort levels are the terminal form's, and the first is no override", () => {
  expect(EFFORTS.map((level) => level.label)).toEqual([
    "Use default",
    "low",
    "medium",
    "high",
    "xhigh",
    "max",
  ]);
  expect(EFFORTS[0].value).toBe(null);
});

test("a committed edit moves the request on, so a reply in flight is stale", () => {
  const first = nextRequest(0);
  const second = nextRequest(first);
  expect(first).toBe(1);
  expect(second).toBe(2);
  // The point of the counter: a reply still in flight for `first` no longer
  // names the draft on screen once `second` has gone out.
  expect(second).not.toBe(first);
});

test("Start waits for an answer about the draft on screen", () => {
  const current = draft();
  const answered = { request: 2, answer: answer() };

  // No location yet: nothing to create.
  expect(startRefusal(null, answered, 2)).toBe("Pick a location");
  // Nothing has answered.
  expect(startRefusal(current, null, 2)).toBe("Resolving…");
  // Answered, but for a draft that has moved on.
  expect(startRefusal(current, answered, 3)).toBe("Resolving…");
  // Answered for this draft, with nothing wrong: pressable.
  expect(startRefusal(current, answered, 2)).toBe(null);
});

test("a preview that flagged something refuses Start", () => {
  const current = draft();
  const answered = {
    request: 1,
    answer: answer([
      { field: "model", code: "invalid_selection", message: "no such model" },
    ]),
  };
  expect(startRefusal(current, answered, 1)).toBe("Fix what is marked above");
  expect(canStart(current, answered, 1, false)).toBe(false);
});

test("a creation in flight refuses a second one", () => {
  const current = draft();
  const answered = { request: 1, answer: answer() };
  // Nothing is wrong with the draft; the button is refused because pressing it
  // again would mint a second session (creation is not idempotent).
  expect(canStart(current, answered, 1, false)).toBe(true);
  expect(canStart(current, answered, 1, true)).toBe(false);
});

test("a workspace + opens on that directory, carrying its remembered config", () => {
  const named = entry({
    cwd: "/Users/jbr/code/two",
    config: "/Users/jbr/code/two/alt.toml",
    config_key: "/Users/jbr/code/two/alt.toml",
    last_used_at: 300,
  });
  const projects = [named, entry()];

  expect(locationFor(projects, "/Users/jbr/code/two")).toEqual({
    cwd: "/Users/jbr/code/two",
    config: "/Users/jbr/code/two/alt.toml",
  });
  // A directory with no remembered entry is still launchable — the index
  // filters what creation would refuse, never what it accepts — so the
  // workspace's own directory opens with the configuration left to probe.
  expect(locationFor(projects, "/Users/jbr/code/unknown")).toEqual({
    cwd: "/Users/jbr/code/unknown",
    config: null,
  });
});

test("a clicked row selects that row's own configuration", () => {
  const plain = entry({ config_key: "builtin-default" });
  const named = entry({
    config: "/Users/jbr/code/efference/alt.toml",
    config_key: "/Users/jbr/code/efference/alt.toml",
  });

  // Two rows of one directory. Reading the directory instead of the row would
  // answer with the most recent entry's configuration, so clicking the second
  // selected the first and highlighted neither.
  expect(draftFor(named)).toEqual({
    cwd: "/Users/jbr/code/efference",
    config: "/Users/jbr/code/efference/alt.toml",
  });
  expect(draftFor(plain)).toEqual({
    cwd: "/Users/jbr/code/efference",
    config: null,
  });
});

test("two directories launched without a configuration do not collide", () => {
  // Both are stored under the same builtin-default key, so a key of
  // config_key alone would render them under one key.
  const one = entry({ cwd: "/Users/jbr/code/one" });
  const two = entry({ cwd: "/Users/jbr/code/two" });
  expect(one.config_key).toBe(two.config_key);
  expect(rowKey(one)).not.toBe(rowKey(two));
  // A named configuration still keys by both halves.
  const named = entry({
    cwd: "/Users/jbr/code/one",
    config: "/Users/jbr/code/one/alt.toml",
    config_key: "/Users/jbr/code/one/alt.toml",
  });
  expect(rowKey(named)).not.toBe(rowKey(one));
});

test("a typed directory stays on screen as the chosen row", () => {
  const projects = [entry()];
  // Typed into *Other directory…*: not in the index, so it is shown ahead of
  // it rather than leaving the form looking as though nothing is selected.
  const rows = withDraftLocation(projects, draft({ cwd: "/tmp/scratch" }));
  expect(rows).toHaveLength(2);
  expect(rows[0].cwd).toBe("/tmp/scratch");
  // The empty key is what marks it not remembered, and so not forgettable.
  expect(rows[0].config_key).toBe("");
  // A remembered directory is shown once, as itself.
  expect(withDraftLocation(projects, draft({ cwd: projects[0].cwd }))).toBe(
    projects,
  );
  // Nothing drafted yet: the index alone.
  expect(withDraftLocation(projects, null)).toBe(projects);
});

test("a row says its configuration only when it has one or shares a directory", () => {
  const one = entry();
  expect(showsConfig([one], one)).toBe(false);

  const named = entry({
    config: "/Users/jbr/code/efference/alt.toml",
    config_key: "/Users/jbr/code/efference/alt.toml",
  });
  expect(showsConfig([one], named)).toBe(true);
  // The index keys an entry by directory plus configuration, so one directory
  // is two rows that would otherwise read alike.
  expect(showsConfig([one, named], one)).toBe(true);
});

test("a draft configuration remains available when only another configuration is remembered", () => {
  const current = draft({ cwd: "/tmp/work", config: "/tmp/work/current.toml" });
  const projects = [entry({ cwd: current.cwd, config: null })];
  const rows = withDraftLocation(projects, current);
  expect(rows).toHaveLength(2);
  expect(rows[0]).toMatchObject({
    cwd: current.cwd,
    config: current.config,
    config_key: "",
  });
  expect(showsConfig(rows, projects[0])).toBe(true);
});
