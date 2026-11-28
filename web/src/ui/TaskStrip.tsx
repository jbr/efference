import { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import type { ProcessState } from "../api/types.ts";
import "./TaskStrip.css";

function TaskShortcut({
  process,
  output,
  selected,
  onInspect,
  now,
  active,
  setActive,
}: {
  process: ProcessState;
  output: string;
  selected: boolean;
  onInspect: (id: string) => void;
  now: number;
  active: number | null;
  setActive: (id: number | null) => void;
}) {
  const button = useRef<HTMLButtonElement>(null);
  const opening = useRef<ReturnType<typeof setTimeout> | null>(null);
  const closing = useRef<ReturnType<typeof setTimeout> | null>(null);
  const hovered = useRef(false);
  const previewHovered = useRef(false);
  const focused = useRef(false);
  const touch = useRef(false);
  const latest = useRef({ process, output });
  useEffect(() => {
    latest.current = { process, output };
  }, [process, output]);
  const [preview, setPreview] = useState<{
    command: string;
    output: string;
    left: number;
    bottom: number;
  } | null>(null);

  useEffect(
    () => () => {
      if (opening.current) clearTimeout(opening.current);
      if (closing.current) clearTimeout(closing.current);
    },
    [],
  );

  function open() {
    if (closing.current) clearTimeout(closing.current);
    closing.current = null;
    if (opening.current || (preview && active === process.id)) return;
    opening.current = setTimeout(() => {
      opening.current = null;
      const rect = button.current?.getBoundingClientRect();
      if (!rect || (!hovered.current && !focused.current)) return;
      const { process: current, output: text } = latest.current;
      previewHovered.current = false;
      setActive(current.id);
      setPreview({
        command: current.command.slice(0, 2000),
        output: text.slice(-4000).split("\n").slice(-8).join("\n"),
        left: Math.max(8, Math.min(rect.left, window.innerWidth - 328)),
        bottom: window.innerHeight - rect.top,
      });
    }, 500);
  }
  function close() {
    if (hovered.current || previewHovered.current || focused.current) return;
    if (opening.current) clearTimeout(opening.current);
    opening.current = null;
    if (closing.current) clearTimeout(closing.current);
    closing.current = setTimeout(() => {
      closing.current = null;
      if (!hovered.current && !previewHovered.current && !focused.current) {
        setPreview(null);
      }
    }, 100);
  }

  return (
    <>
      <button
        ref={button}
        aria-pressed={selected}
        onClick={() => onInspect(process.call_id!)}
        title={process.command}
        onPointerEnter={(event) => {
          if (event.pointerType !== "touch") {
            hovered.current = true;
            open();
          }
        }}
        onPointerLeave={() => {
          hovered.current = false;
          close();
        }}
        onPointerDown={(event) => {
          touch.current = event.pointerType === "touch";
        }}
        onFocus={() => {
          if (!touch.current) {
            focused.current = true;
            open();
          }
        }}
        onBlur={() => {
          focused.current = false;
          touch.current = false;
          close();
        }}
      >
        <span>{process.command.trim().split(/\s+/)[0]}</span>
        <span className="dim">
          {Math.max(0, Math.floor((now - process.spawned_at) / 1000))}s
        </span>
      </button>
      {preview &&
        active === process.id &&
        createPortal(
          <div
            className="task-preview"
            style={{ left: preview.left, bottom: preview.bottom }}
            onPointerEnter={() => {
              previewHovered.current = true;
              if (closing.current) clearTimeout(closing.current);
              closing.current = null;
            }}
            onPointerLeave={() => {
              previewHovered.current = false;
              close();
            }}
          >
            <pre className="task-preview-command">{preview.command}</pre>
            {preview.output && <pre>{preview.output}</pre>}
          </div>,
          document.body,
        )}
    </>
  );
}

export function TaskStrip({
  processes,
  output,
  selected,
  onInspect,
}: {
  processes: ProcessState[];
  output: Record<number, string>;
  selected: string | null;
  onInspect: (id: string) => void;
}) {
  const [active, setActive] = useState<number | null>(null);
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const timer = setInterval(() => setNow(Date.now()), 250);
    return () => clearInterval(timer);
  }, []);
  const visible = processes.filter(
    (p) => p.call_id != null && (p.background || now - p.spawned_at >= 1000),
  );
  if (visible.length === 0) return null;
  return (
    <div className="task-strip" aria-label="Running tasks">
      <span className="dim">Running</span>
      <div className="task-strip-items">
        {visible.map((p) => (
          <TaskShortcut
            key={p.id}
            process={p}
            output={output[p.id] ?? ""}
            selected={selected === p.call_id}
            onInspect={onInspect}
            now={now}
            active={active}
            setActive={setActive}
          />
        ))}
      </div>
    </div>
  );
}
