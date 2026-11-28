// @vitest-environment jsdom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { ProcessState } from "../api/types.ts";
import { TaskStrip } from "./TaskStrip.tsx";

const processes: ProcessState[] = [1, 2].map((id) => ({
  id,
  call_id: `call-${id}`,
  command: `command-${id} --argument`,
  background: true,
  muted: false,
  pid: null,
  spawned_at: 0,
}));

describe("TaskStrip preview", () => {
  let container: HTMLDivElement;
  let root: Root;
  const inspect = vi.fn();
  function render(output: Record<number, string> = {}) {
    act(() =>
      root.render(
        <TaskStrip
          processes={processes}
          output={output}
          selected={null}
          onInspect={inspect}
        />,
      ),
    );
  }
  function pointer(element: Element, type: string) {
    const event = new MouseEvent(type, { bubbles: true });
    Object.defineProperty(event, "pointerType", { value: "mouse" });
    act(() => element.dispatchEvent(event));
  }
  function advance(ms: number) {
    act(() => vi.advanceTimersByTime(ms));
  }
  beforeEach(() => {
    vi.useFakeTimers();
    Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
    container = document.createElement("div");
    document.body.append(container);
    root = createRoot(container);
    inspect.mockReset();
  });
  afterEach(() => {
    act(() => root.unmount());
    container.remove();
    vi.useRealTimers();
  });
  it("keeps the opening delay when the pointer leaves a focused shortcut", () => {
    render({ 1: "first" });
    const button = container.querySelectorAll("button")[0];
    act(() => button.focus());
    pointer(button, "pointerover");
    pointer(button, "pointerout");
    advance(500);
    expect(document.querySelector(".task-preview")?.textContent).toContain(
      "command-1 --argumentfirst",
    );
    act(() => button.click());
    expect(inspect).toHaveBeenCalledWith("call-1");
  });
  it("shows one snapshot at a time and refreshes it on reopening", () => {
    render({ 1: "first", 2: "second" });
    const [one, two] = container.querySelectorAll("button");
    act(() => one.focus());
    advance(500);
    render({ 1: "new", 2: "second" });
    expect(document.querySelector(".task-preview")?.textContent).toContain(
      "first",
    );
    pointer(two, "pointerover");
    advance(500);
    expect(document.querySelectorAll(".task-preview")).toHaveLength(1);
    expect(document.querySelector(".task-preview")?.textContent).toContain(
      "second",
    );
    pointer(two, "pointerout");
    advance(100);
    act(() => one.blur());
    act(() => one.focus());
    advance(500);
    expect(document.querySelector(".task-preview")?.textContent).toContain(
      "new",
    );
  });
});
