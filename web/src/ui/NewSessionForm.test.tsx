// @vitest-environment jsdom
import { act, type ComponentProps } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import {
  createSession,
  fetchProjects,
  forgetProject,
  previewSession,
} from "../api/sessionForm.ts";
import type {
  ModelSelection,
  ProjectEntry,
  ResolvedOptions,
} from "../api/types.ts";
import { NewSessionForm } from "./NewSessionForm.tsx";
import { emptyDraft } from "./sessionForm.ts";

vi.mock("../api/sessionForm.ts", () => ({
  fetchProjects: vi.fn(),
  forgetProject: vi.fn(),
  previewSession: vi.fn(() => new Promise(() => {})),
  createSession: vi.fn(),
}));

const entry = (cwd: string): ProjectEntry => ({
  cwd,
  config: null,
  config_key: "builtin-default",
  label: "",
  last_used_at: 1,
});
const alpha = entry("/work/alpha");
const beta = entry("/work/beta");
let host: HTMLDivElement;
let root: Root;

beforeEach(() => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  vi.clearAllMocks();
  vi.mocked(fetchProjects).mockResolvedValue({ projects: [alpha, beta] });
  vi.mocked(forgetProject).mockResolvedValue({
    forgotten: { cwd: alpha.cwd, config_key: alpha.config_key },
  });
  host = document.createElement("div");
  document.body.append(host);
  root = createRoot(host);
});

afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
});

async function render(
  over: Partial<ComponentProps<typeof NewSessionForm>> = {},
) {
  const props = {
    draft: null,
    requested: null,
    page: "location" as const,
    onDraft: vi.fn(),
    onNavigate: vi.fn(),
    onBack: vi.fn(),
    onClose: vi.fn(),
    ...over,
  };
  await act(async () => root.render(<NewSessionForm {...props} />));
  return props;
}
const button = (label: string) =>
  host.querySelector<HTMLButtonElement>(`button[aria-label="${label}"]`)!;
async function click(element: HTMLElement) {
  await act(async () => element.click());
}

test("Edit adds leading removal controls while row selection stays active and exits editing", async () => {
  const props = await render();
  expect(host.querySelectorAll(".location-forget:not(:disabled)")).toHaveLength(
    0,
  );
  const hiddenRemove =
    host.querySelector<HTMLButtonElement>(".location-forget")!;
  expect(hiddenRemove.disabled).toBe(true);
  expect(hiddenRemove.tabIndex).toBe(-1);
  expect(hiddenRemove.parentElement?.getAttribute("aria-hidden")).toBe("true");
  expect(hiddenRemove.parentElement?.hasAttribute("inert")).toBe(true);
  await click(hiddenRemove);
  expect(forgetProject).not.toHaveBeenCalled();
  await click(button("Edit recent locations"));
  const row = host.querySelector(".location")!;
  expect(row.firstElementChild?.className).toBe("location-forget-slot");
  expect(host.querySelectorAll(".location-forget:not(:disabled)")).toHaveLength(
    2,
  );
  await click(row.querySelector<HTMLElement>(".location-pick")!);
  expect(props.onNavigate).toHaveBeenCalledWith("settings");
  expect(props.onDraft).toHaveBeenCalledWith(emptyDraft(alpha.cwd));
  expect(host.querySelectorAll(".location-forget:not(:disabled)")).toHaveLength(
    0,
  );
});

test("Done hides controls and Escape exits editing before cancelling the flow", async () => {
  const props = await render();
  await click(button("Edit recent locations"));
  await click(button("Done editing recent locations"));
  expect(host.querySelectorAll(".location-forget:not(:disabled)")).toHaveLength(
    0,
  );
  await click(button("Edit recent locations"));
  await act(async () => {
    document.dispatchEvent(
      new KeyboardEvent("keydown", {
        key: "Escape",
        bubbles: true,
        cancelable: true,
      }),
    );
  });
  expect(props.onClose).not.toHaveBeenCalled();
  expect(host.querySelectorAll(".location-forget:not(:disabled)")).toHaveLength(
    0,
  );
  await act(async () => {
    document.dispatchEvent(
      new KeyboardEvent("keydown", { key: "Escape", bubbles: true }),
    );
  });
  expect(props.onClose).toHaveBeenCalledOnce();
});

test("forgetting the selected recent keeps the draft separate as Current location", async () => {
  const draft = { ...emptyDraft(alpha.cwd), effort: "high" };
  const props = await render({ draft });
  await click(button("Edit recent locations"));
  await click(
    host.querySelector<HTMLElement>(".location-forget:not(:disabled)")!,
  );
  expect(forgetProject).toHaveBeenCalledWith(alpha);
  expect(props.onDraft).not.toHaveBeenCalled();
  expect(props.onNavigate).not.toHaveBeenCalled();
  expect(
    host.querySelector('section[aria-label="Recent locations"]')?.textContent,
  ).not.toContain("alpha");
  expect(
    host.querySelector('section[aria-label="Current location"]')?.textContent,
  ).toContain("alpha");
  expect(
    host.querySelector(".new-session-current .location-forget"),
  ).toBeNull();
  await click(
    host.querySelector<HTMLElement>(".new-session-current .location-pick")!,
  );
  expect(props.onDraft).toHaveBeenCalledWith(draft);
});

test("overlapping removals do not resurrect entries when responses arrive out of order", async () => {
  let resolveAlpha!: () => void;
  let resolveBeta!: () => void;
  const first = new Promise<Awaited<ReturnType<typeof forgetProject>>>(
    (resolve) => {
      resolveAlpha = () =>
        resolve({
          forgotten: { cwd: alpha.cwd, config_key: alpha.config_key },
        });
    },
  );
  const second = new Promise<Awaited<ReturnType<typeof forgetProject>>>(
    (resolve) => {
      resolveBeta = () =>
        resolve({ forgotten: { cwd: beta.cwd, config_key: beta.config_key } });
    },
  );
  vi.mocked(forgetProject)
    .mockReturnValueOnce(first)
    .mockReturnValueOnce(second);
  await render();
  await click(button("Edit recent locations"));
  const removes = host.querySelectorAll<HTMLButtonElement>(
    ".location-forget:not(:disabled)",
  );
  await act(async () => {
    removes[0].click();
    removes[1].click();
  });
  await act(async () => resolveBeta());
  expect(host.querySelectorAll(".location")).toHaveLength(1);
  await act(async () => resolveAlpha());
  expect(host.querySelectorAll(".location")).toHaveLength(0);
  expect(host.textContent).toContain("No recent locations yet.");
});

test("a direct model route without a draft cancels from its visible location surface", async () => {
  const props = await render({ page: "main" });
  await act(async () => {
    document.dispatchEvent(
      new KeyboardEvent("keydown", { key: "Escape", bubbles: true }),
    );
  });
  expect(props.onClose).toHaveBeenCalledOnce();
  expect(props.onBack).not.toHaveBeenCalled();
});

test("Somewhere else remains a full-row disclosure and Escape closes it with focus restored", async () => {
  const props = await render();
  const trigger = host.querySelector<HTMLButtonElement>(
    ".directory-disclosure",
  )!;
  expect(trigger.getAttribute("aria-expanded")).toBe("false");
  await click(trigger);
  expect(host.querySelector(".directory-disclosure")).toBe(trigger);
  expect(trigger.getAttribute("aria-expanded")).toBe("true");
  expect(document.activeElement).toBe(host.querySelector("#launch-directory"));
  expect(props.onNavigate).not.toHaveBeenCalled();
  await act(async () => {
    document.dispatchEvent(
      new KeyboardEvent("keydown", { key: "Escape", bubbles: true }),
    );
  });
  expect(host.querySelector("#launch-directory-form")).toBeNull();
  expect(trigger.getAttribute("aria-expanded")).toBe("false");
  expect(document.activeElement).toBe(trigger);
  expect(props.onClose).not.toHaveBeenCalled();
});

test("a typed directory commits when absolute or starting with ~ and not otherwise", async () => {
  const props = await render();
  await click(host.querySelector<HTMLElement>(".directory-disclosure")!);
  const submit = async (typed: string) => {
    const input = host.querySelector<HTMLInputElement>("#launch-directory")!;
    await act(async () => {
      Object.getOwnPropertyDescriptor(
        HTMLInputElement.prototype,
        "value",
      )!.set!.call(input, typed);
      input.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await click(
      host.querySelector<HTMLElement>(".new-session-other .primary")!,
    );
  };
  for (const typed of ["project", "~other/project"]) {
    await submit(typed);
    expect(props.onDraft, typed).not.toHaveBeenCalled();
    expect(host.textContent).toContain("starting with ~");
  }
  await submit("~/project");
  expect(props.onDraft).toHaveBeenCalledWith(emptyDraft("~/project"));
  expect(props.onNavigate).toHaveBeenCalledWith("settings");
});

test("the worktree toggle says what it does and keeps it in the draft", async () => {
  vi.mocked(previewSession).mockResolvedValue(previewAnswer());
  const draft = emptyDraft(alpha.cwd);
  const props = await render({ draft, page: "settings" });
  await act(async () => {});
  const box = host.querySelector<HTMLInputElement>(".worktree-toggle input")!;
  expect(box.checked).toBe(false);
  expect(host.textContent).toContain(".efference/worktrees/");
  await click(box);
  expect(props.onDraft).toHaveBeenCalledWith({ ...draft, worktree: true });
});

test("untoggling the worktree returns the draft to shared checkout", async () => {
  vi.mocked(previewSession).mockResolvedValue(previewAnswer());
  const draft = { ...emptyDraft(alpha.cwd), worktree: true };
  const props = await render({ draft, page: "settings" });
  await act(async () => {});
  const box = host.querySelector<HTMLInputElement>(".worktree-toggle input")!;
  expect(box.checked).toBe(true);
  await click(box);
  expect(props.onDraft).toHaveBeenCalledWith({ ...draft, worktree: false });
});

test("starting with the worktree on sends it in the creation body", async () => {
  Object.defineProperty(window, "scrollTo", {
    value: () => {},
    configurable: true,
  });
  vi.mocked(previewSession).mockResolvedValue(previewAnswer());
  vi.mocked(createSession).mockResolvedValue({ id: "quiet-fox" });
  const draft = { ...emptyDraft(alpha.cwd), worktree: true };
  await render({ draft, page: "settings" });
  await act(async () => {});
  await click(host.querySelector<HTMLElement>(".new-session-foot .primary")!);
  expect(createSession).toHaveBeenCalledWith({
    cwd: alpha.cwd,
    worktree: true,
  });
});

test("the worktree row is absent where the preview says a worktree cannot start", async () => {
  vi.mocked(previewSession).mockResolvedValue(previewAnswer(false));
  await render({ draft: emptyDraft(alpha.cwd), page: "settings" });
  await act(async () => {});
  expect(host.querySelector(".worktree-toggle")).toBeNull();
  expect(host.textContent).not.toContain("Worktree");
  expect(host.textContent).toContain("Spotter model");
});

test("a draft's worktree is cleared once the preview says it cannot start", async () => {
  vi.mocked(previewSession).mockResolvedValue(previewAnswer(false));
  const draft = { ...emptyDraft(alpha.cwd), worktree: true };
  const props = await render({ draft, page: "settings" });
  await act(async () => {});
  expect(props.onDraft).toHaveBeenCalledWith({ ...draft, worktree: false });
});

const previewAnswer = (worktree = true): ResolvedOptions => ({
  effective: {
    main: { value: null, source: null },
    spotter: { value: null, source: null },
    triage: { value: null, source: null },
    effort: { value: null, source: "provider_default" },
  },
  issues: [],
  worktree,
});

const pick = (connection: string, model: string): ModelSelection => ({
  connection,
  model,
  provider: "openai",
});

/** A preview answer with the named effective fields filled in. */
const shown = (
  over: Partial<ResolvedOptions["effective"]> = {},
): ResolvedOptions => ({
  ...previewAnswer(),
  effective: { ...previewAnswer().effective, ...over },
});

const startButton = () =>
  host.querySelector<HTMLButtonElement>(".new-session-foot .primary")!;

/** A launched page navigates by base, which reads the scroll position. */
const launchable = () =>
  Object.defineProperty(window, "scrollTo", {
    value: () => {},
    configurable: true,
  });

test("an untouched launch pins the effective roles the preview showed", async () => {
  launchable();
  vi.mocked(previewSession).mockResolvedValue(
    shown({
      main: { source: "history", value: pick("brain", "gpt-5.6") },
      spotter: { source: "history", value: pick("brain", "gpt-5.6-mini") },
      triage: { source: "shared_main", value: { mode: "shared" } },
    }),
  );
  vi.mocked(createSession).mockResolvedValue({ id: "quiet-fox" });

  await render({ draft: emptyDraft(alpha.cwd), page: "settings" });
  await act(async () => {});
  expect(host.textContent).toContain("brain/gpt-5.6");
  expect(host.textContent).toContain("brain/gpt-5.6-mini");
  expect(host.textContent).toContain("Same as main model");

  await click(startButton());
  // The preview body carries the overrides alone; only creation pins.
  expect(previewSession).toHaveBeenLastCalledWith({ cwd: alpha.cwd });
  expect(createSession).toHaveBeenCalledWith({
    cwd: alpha.cwd,
    pins: {
      main: { connection: "brain", model: "gpt-5.6" },
      spotter: { connection: "brain", model: "gpt-5.6-mini" },
      triage: { mode: "shared" },
    },
  });
});

test("a main edit refreshes untouched roles and launches with the edit plus their shown pins", async () => {
  launchable();
  vi.mocked(previewSession)
    .mockResolvedValueOnce(
      shown({
        main: { source: "history", value: pick("brain", "gpt-5.6") },
        spotter: { source: "history", value: pick("brain", "gpt-5.6-mini") },
        triage: { source: "shared_main", value: { mode: "shared" } },
      }),
    )
    .mockResolvedValueOnce(
      shown({
        main: { source: "request", value: pick("brain", "gpt-5.6") },
        spotter: {
          source: "main_provider",
          value: pick("brain", "gpt-5.7-mini"),
        },
        triage: { source: "shared_main", value: { mode: "shared" } },
      }),
    );
  vi.mocked(createSession).mockResolvedValue({ id: "quiet-fox" });
  const untouched = emptyDraft(alpha.cwd);
  await render({ draft: untouched, page: "settings" });
  await act(async () => {});
  expect(host.textContent).toContain("gpt-5.6-mini");

  const edited = {
    ...untouched,
    main: { connection: "brain", model: "gpt-5.6" },
  };
  const refreshed = await render({ draft: edited, page: "settings" });
  await act(async () => {});
  // The edit is what went to the preview, and the untouched spotter moved on.
  expect(previewSession).toHaveBeenLastCalledWith({
    cwd: alpha.cwd,
    connection: "brain",
    model: "gpt-5.6",
  });
  expect(host.textContent).toContain("gpt-5.7-mini");
  // The reply never rewrites the draft, so the edit still stands.
  expect(refreshed.onDraft).not.toHaveBeenCalled();
  expect(
    host.querySelector('button[aria-label="Reset Main model"]'),
  ).not.toBeNull();

  await click(startButton());
  expect(createSession).toHaveBeenCalledWith({
    cwd: alpha.cwd,
    connection: "brain",
    model: "gpt-5.6",
    pins: {
      spotter: { connection: "brain", model: "gpt-5.7-mini" },
      triage: { mode: "shared" },
    },
  });
});

test("changing location and config refreshes the shown suggestions while an edit stands, and launches with it", async () => {
  launchable();
  const configured: ProjectEntry = {
    ...entry("/work/gamma"),
    config: "team.toml",
    config_key: "team",
  };
  vi.mocked(fetchProjects).mockResolvedValue({
    projects: [alpha, beta, configured],
  });
  vi.mocked(previewSession)
    .mockResolvedValueOnce(
      shown({
        main: { source: "request", value: pick("brain", "gpt-5.6") },
        spotter: { source: "history", value: pick("brain", "gpt-5.6-mini") },
        triage: { source: "request", value: { mode: "shared" } },
      }),
    )
    .mockResolvedValueOnce(
      shown({
        main: { source: "request", value: pick("brain", "gpt-5.6") },
        spotter: {
          source: "main_provider",
          value: pick("brain", "gpt-5.8-mini"),
        },
        triage: { source: "request", value: { mode: "shared" } },
      }),
    );
  vi.mocked(createSession).mockResolvedValue({ id: "quiet-fox" });

  // An existing model edit and an explicit "Same as main" triage edit.
  const edited = {
    ...emptyDraft(alpha.cwd),
    main: { connection: "brain", model: "gpt-5.6" },
    triage: { mode: "shared" as const },
  };
  const props = await render({ draft: edited, page: "location" });
  await act(async () => {});
  expect(previewSession).toHaveBeenLastCalledWith({
    cwd: alpha.cwd,
    connection: "brain",
    model: "gpt-5.6",
    triage: { mode: "shared" },
  });

  // Choosing another remembered location carries that row's configuration;
  // the location edit keeps the settings chosen beside it.
  const recent = [...host.querySelectorAll<HTMLElement>(".location")].find(
    (row) => row.textContent?.includes("gamma"),
  )!;
  await click(recent.querySelector<HTMLElement>(".location-pick")!);
  expect(props.onDraft).toHaveBeenCalledWith({
    cwd: "/work/gamma",
    config: "team.toml",
    main: { connection: "brain", model: "gpt-5.6" },
    spotter: null,
    triage: { mode: "shared" },
    effort: null,
    worktree: false,
  });
  expect(props.onNavigate).toHaveBeenCalledWith("settings");

  // The parent applies that location change; the next preview refreshes the
  // untouched spotter, while the edits are still what the draft sends.
  const applied = { ...edited, cwd: "/work/gamma", config: "team.toml" };
  await render({ draft: applied, page: "settings" });
  await act(async () => {});
  expect(previewSession).toHaveBeenLastCalledWith({
    cwd: "/work/gamma",
    config: "team.toml",
    connection: "brain",
    model: "gpt-5.6",
    triage: { mode: "shared" },
  });
  expect(host.textContent).toContain("brain/gpt-5.6");
  expect(host.textContent).toContain("gpt-5.8-mini");
  expect(
    host.querySelector('button[aria-label="Reset Main model"]'),
  ).not.toBeNull();
  expect(
    host.querySelector('button[aria-label="Reset Triage model"]'),
  ).not.toBeNull();

  await click(startButton());
  // The preview body never carries the shown values; only creation pins the
  // untouched spotter, and the two edits travel as their own request fields.
  expect(previewSession).toHaveBeenLastCalledWith({
    cwd: "/work/gamma",
    config: "team.toml",
    connection: "brain",
    model: "gpt-5.6",
    triage: { mode: "shared" },
  });
  expect(createSession).toHaveBeenCalledWith({
    cwd: "/work/gamma",
    config: "team.toml",
    connection: "brain",
    model: "gpt-5.6",
    triage: { mode: "shared" },
    pins: { spotter: { connection: "brain", model: "gpt-5.8-mini" } },
  });
});

test("Same as main is an explicit override and launches without a triage pin", async () => {
  launchable();
  vi.mocked(previewSession)
    .mockResolvedValueOnce(
      shown({
        main: { source: "history", value: pick("brain", "gpt-5.6") },
        spotter: { source: "history", value: pick("brain", "gpt-5.6-mini") },
        triage: {
          source: "provider_default",
          value: {
            mode: "separate",
            connection: "brain",
            model: "gpt-5.6-terra",
            auto_choice: true,
            provider: "openai",
          },
        },
      }),
    )
    .mockResolvedValueOnce(
      shown({
        main: { source: "history", value: pick("brain", "gpt-5.6") },
        spotter: { source: "history", value: pick("brain", "gpt-5.6-mini") },
        triage: { source: "request", value: { mode: "shared" } },
      }),
    );
  vi.mocked(createSession).mockResolvedValue({ id: "quiet-fox" });
  const untouched = emptyDraft(alpha.cwd);
  const props = await render({ draft: untouched, page: "settings" });
  await act(async () => {});
  expect(host.textContent).toContain("brain/gpt-5.6-terra");

  const share = [...host.querySelectorAll("button")].find(
    (button) => button.textContent === "Same as main",
  )!;
  await click(share);
  expect(props.onDraft).toHaveBeenCalledWith({
    ...untouched,
    triage: { mode: "shared" },
  });

  // The parent applies the edit, and the next preview resolves it as a request.
  const explicit = { ...untouched, triage: { mode: "shared" as const } };
  await render({ draft: explicit, page: "settings" });
  await act(async () => {});
  expect(
    host.querySelector('button[aria-label="Reset Triage model"]'),
  ).not.toBeNull();
  expect(host.textContent).toContain("Same as main model");

  await click(startButton());
  expect(createSession).toHaveBeenCalledWith({
    cwd: alpha.cwd,
    triage: { mode: "shared" },
    pins: {
      main: { connection: "brain", model: "gpt-5.6" },
      spotter: { connection: "brain", model: "gpt-5.6-mini" },
    },
  });
});

test("a launch refuses a pending preview, and a late reply cannot replace the shown pins", async () => {
  launchable();
  let first!: (answer: ResolvedOptions) => void;
  let second!: (answer: ResolvedOptions) => void;
  vi.mocked(previewSession)
    .mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          first = resolve;
        }),
    )
    .mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          second = resolve;
        }),
    );
  vi.mocked(createSession).mockResolvedValue({ id: "quiet-fox" });

  const untouched = emptyDraft(alpha.cwd);
  await render({ draft: untouched, page: "settings" });
  expect(startButton().disabled).toBe(true);
  await click(startButton());
  expect(createSession).not.toHaveBeenCalled();

  // A committed edit moves the draft on while its reply is still pending.
  const edited = { ...untouched, effort: "high" };
  await render({ draft: edited, page: "settings" });
  await act(async () => {});
  expect(previewSession).toHaveBeenCalledTimes(2);
  expect(startButton().disabled).toBe(true);
  await click(startButton());
  expect(createSession).not.toHaveBeenCalled();

  const current = shown({
    main: { source: "history", value: pick("brain", "gpt-5.6") },
  });
  await act(async () => second(current));
  expect(host.textContent).toContain("brain/gpt-5.6");
  expect(startButton().disabled).toBe(false);

  // The first reply lands after the draft moved on: it is dropped, so the
  // launch still pins what is on screen.
  await act(async () =>
    first(
      shown({ main: { source: "history", value: pick("brain", "gpt-5.9") } }),
    ),
  );
  expect(host.textContent).toContain("brain/gpt-5.6");
  expect(host.textContent).not.toContain("gpt-5.9");

  await click(startButton());
  expect(createSession).toHaveBeenCalledWith({
    cwd: alpha.cwd,
    effort: "high",
    pins: { main: { connection: "brain", model: "gpt-5.6" } },
  });
});

test("only the current preview can match a typed home path to a remembered location", async () => {
  let answerOld!: (answer: ResolvedOptions) => void;
  vi.mocked(previewSession)
    .mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          answerOld = resolve;
        }),
    )
    .mockResolvedValueOnce({ ...previewAnswer(), cwd: alpha.cwd })
    .mockResolvedValueOnce({ ...previewAnswer(), cwd: "/work/elsewhere" });

  await render({ draft: emptyDraft("~/old") });
  const draft = emptyDraft("~/alpha");
  const props = await render({ draft });
  expect(host.querySelector('[aria-label="Current location"]')).toBeNull();
  expect(host.querySelector(".location.selected")?.textContent).toContain(
    "alpha",
  );
  expect(previewSession).toHaveBeenLastCalledWith(
    expect.objectContaining({ cwd: "~/alpha" }),
  );
  expect(props.onDraft).not.toHaveBeenCalled();

  await act(async () => answerOld({ ...previewAnswer(), cwd: beta.cwd }));
  expect(host.querySelector(".location.selected")?.textContent).toContain(
    "alpha",
  );

  await render({ draft: emptyDraft("~/elsewhere") });
  expect(
    host.querySelector('[aria-label="Current location"]')?.textContent,
  ).toContain("~/elsewhere");
});

test("directory disclosure commits a path without discarding settings and collapses afterward", async () => {
  const draft = { ...emptyDraft(alpha.cwd), effort: "high" };
  const props = await render({ draft });
  await click(host.querySelector<HTMLElement>(".directory-disclosure")!);
  const input = host.querySelector<HTMLInputElement>("#launch-directory")!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(
      HTMLInputElement.prototype,
      "value",
    )!.set!.call(input, "/tmp/new-project");
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await click(host.querySelector<HTMLElement>(".new-session-other .primary")!);
  expect(props.onDraft).toHaveBeenCalledWith({
    ...draft,
    cwd: "/tmp/new-project",
    config: null,
  });
  expect(props.onNavigate).toHaveBeenCalledWith("settings");
  expect(host.querySelector("#launch-directory-form")).toBeNull();
});

test("the wordmark links explicitly home while Cancel closes to the launch origin", async () => {
  const props = await render();
  const home = host.querySelector<HTMLAnchorElement>(".wordmark")!;
  expect(home.getAttribute("href")).toBe("/");
  const event = new MouseEvent("click", { bubbles: true, cancelable: true });
  document.addEventListener("click", (event) => event.preventDefault(), {
    once: true,
  });
  await act(async () => home.dispatchEvent(event));
  expect(props.onClose).not.toHaveBeenCalled();
  await click(
    [...host.querySelectorAll("button")].find(
      (button) => button.textContent === "Cancel",
    )!,
  );
  expect(props.onClose).toHaveBeenCalledOnce();
});
