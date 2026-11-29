import { expect, test } from "vitest";
import { notices } from "./licenses.ts";

const rule = (char: string) => char.repeat(105);

test("a NOTICE entry names every file it covers, its source, and its text", () => {
  const source = [
    "THIRD-PARTY SOFTWARE NOTICES AND INFORMATION",
    "",
    "The following files/folders contain third party software:",
    "",
    rule("="),
    "Files:   css.json, html.json, rust.json",
    "License: https://example.com/LICENSE.txt",
    "SPDX:    MIT",
    rule("-"),
    "Copyright (c) Example",
    "",
    "Permission is hereby granted.",
    "",
    rule("="),
    "Files:   zig.json",
    "License: https://example.com/zig/LICENSE",
    "SPDX:    Apache-2.0",
    rule("-"),
    "Apache License",
    "",
  ].join("\n");
  expect(notices(source)).toEqual([
    {
      files: ["css.json", "html.json", "rust.json"],
      url: "https://example.com/LICENSE.txt",
      spdx: "MIT",
      text: "Copyright (c) Example\n\nPermission is hereby granted.",
    },
    {
      files: ["zig.json"],
      url: "https://example.com/zig/LICENSE",
      spdx: "Apache-2.0",
      text: "Apache License",
    },
  ]);
});
