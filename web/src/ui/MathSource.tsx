import { useContext, useEffect, type ReactNode } from "react";
import { MathRequest } from "./math.ts";
import "./Math.css";

/** A formula the renderer has not typeset: the `code` element the parser
 * produced, shown as its TeX. It is what remains while KaTeX loads, and
 * permanently if the import fails. On mount it calls the load function of its
 * enclosing `Markdown` (ui/math.ts); after that the same node arrives as
 * KaTeX's output instead, and this component is no longer rendered. Inline
 * formulas carry `math-inline`; a fence and a `$$…$$` carry none or
 * `math-display`. */
export function MathSource({
  className,
  children,
}: {
  className: string | undefined;
  children: ReactNode;
}) {
  const request = useContext(MathRequest);
  useEffect(() => request?.(), [request]);
  const inline = (className ?? "").split(/\s+/).includes("math-inline");
  return (
    <span className={inline ? "math-source" : "math-source math-display"}>
      {String(children).replace(/\n$/, "")}
    </span>
  );
}
