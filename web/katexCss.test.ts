import { readFileSync, readdirSync } from "node:fs";
import path from "node:path";
import { expect, test } from "vitest";
import { rewriteKatexCss } from "./katexCss.ts";

const dist = path.join("node_modules", "katex", "dist");
const checkedIn = path.join("public", "fonts", "katex");

test("every face names the one same-origin woff2, and nothing is left relative", () => {
  const css = rewriteKatexCss(
    readFileSync(path.join(dist, "katex.min.css"), "utf8"),
  );
  const urls = [...css.matchAll(/url\(([^)]*)\)/g)].map((match) => match[1]);
  expect(urls.length).toBeGreaterThan(0);
  for (const url of urls) {
    expect(url).toMatch(/^\/fonts\/katex\/KaTeX_[\w-]+\.woff2$/);
  }
});

test("the checked-in faces are the package's, byte for byte, and no others", () => {
  const faces = readdirSync(path.join(dist, "fonts")).filter((file) =>
    file.endsWith(".woff2"),
  );
  expect(readdirSync(checkedIn).sort()).toEqual(faces.sort());
  for (const face of faces) {
    expect(
      readFileSync(path.join(checkedIn, face)).equals(
        readFileSync(path.join(dist, "fonts", face)),
      ),
      face,
    ).toBe(true);
  }
});

test("a stylesheet in a form the rewrite does not know is refused", () => {
  expect(() => rewriteKatexCss("@font-face{src:url(a.woff2)}")).toThrow();
});
