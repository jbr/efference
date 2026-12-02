// The web client's part of the third-party licenses document (docs/README.md,
// "Third-party licenses"): the npm packages with code in the bundle, the Shiki
// grammars and themes among those modules, and the fonts under `public/fonts`,
// written into the build as `licenses-web.txt`.
//
// rollup-plugin-license finds the packages: a module the bundle renders (its
// `renderedLength` above zero) is attributed to the nearest `package.json` above
// it, and the package's LICENSE and NOTICE files are read from there. Shiki's
// grammars and themes are each a module inside one package
// (`@shikijs/langs-precompiled`, `@shikijs/langs`, `@shikijs/themes`), whose own
// licence is Shiki's; each grammar and theme has an upstream licence of its own,
// which `tm-grammars` and `tm-themes`, the collections Shiki publishes them
// from, record in their NOTICE files. Those entries are selected by the module
// names in the bundle.
//
// `scripts/licenses.py` copies this file into the checked-in document, and its
// `--check` mode fails when the copy and a fresh build differ.

import license, { type Dependency } from "rollup-plugin-license";
import { readFileSync, readdirSync } from "node:fs";
import path from "node:path";
import { grammars } from "tm-grammars";
import { themes } from "tm-themes";
import type { Plugin } from "vite";

/** The file the build writes, beside `index.html`. */
const FILE = "licenses-web.txt";

/** The licences a package in the bundle may have, as its `package.json`
 * spells them. A package under any other is refused, failing the build until
 * it is reviewed and added here. */
const ACCEPTED = new Set(["MIT", "ISC"]);

const RULE = "-".repeat(80);
const BANNER = "=".repeat(80);

/** The packages Shiki publishes grammars and themes in, by the directory
 * their modules sit in, and the collection each is generated from. */
const COLLECTIONS = [
  { marker: "/@shikijs/langs-precompiled/dist/", kind: "grammar" },
  { marker: "/@shikijs/langs/dist/", kind: "grammar" },
  { marker: "/@shikijs/themes/dist/", kind: "theme" },
] as const;

type Kind = (typeof COLLECTIONS)[number]["kind"];

export function thirdPartyLicenses(): Plugin[] {
  let packages: Dependency[] = [];
  let root = "";
  return [
    license({
      thirdParty: {
        allow: {
          test: (dependency) => ACCEPTED.has(dependency.license ?? ""),
          failOnUnlicensed: true,
          failOnViolation: true,
        },
        output: (dependencies) => {
          packages = dependencies;
        },
      },
    }) as Plugin,
    {
      name: "efference-licenses",
      apply: "build",
      configResolved(config) {
        root = config.root;
      },
      // After the licence plugin's own `generateBundle`, which is where it
      // hands over the packages.
      generateBundle(_options, bundle) {
        const rendered = new Set<string>();
        for (const output of Object.values(bundle)) {
          if (output.type !== "chunk") continue;
          for (const [id, module] of Object.entries(output.modules)) {
            if (module.renderedLength > 0) rendered.add(id);
          }
        }
        this.emitFile({
          type: "asset",
          fileName: FILE,
          source: render(
            packages,
            collected(root, rendered, "grammar"),
            collected(root, rendered, "theme"),
            fonts(path.join(root, "public", "fonts")),
          ),
        });
      },
    },
  ];
}

/** One NOTICE entry of tm-grammars or tm-themes: the files it covers, where
 * the licence was read from, its SPDX id, and its text. */
interface Notice {
  files: string[];
  url: string;
  spdx: string;
  text: string;
}

/** The entries of a tm-grammars or tm-themes NOTICE file, which separates
 * them with a line of `=`, each a `Files:`, `License:` and `SPDX:` header, a
 * line of `-`, and the licence text. */
export function notices(source: string): Notice[] {
  const entries: Notice[] = [];
  for (const block of source.split(/^={20,}$/m).slice(1)) {
    const match =
      /^\s*Files:\s*(.+)\nLicense:\s*(.*)\nSPDX:\s*(.*)\n-{20,}\n([\s\S]*)$/.exec(
        block,
      );
    if (!match) continue;
    entries.push({
      files: match[1].split(",").map((file) => file.trim()),
      url: match[2].trim(),
      spdx: match[3].trim(),
      text: match[4].trim(),
    });
  }
  return entries;
}

/** The terms of the TextMate bundles, which apply to a file in one unless it
 * carries licence information of its own. */
const TEXTMATE_BUNDLE = `If not otherwise specified (see below), files in this repository fall under the following license:

	Permission to copy, use, modify, sell and distribute this
	software is granted. This software is provided "as is" without
	express or implied warranty, and with no claim as to its
	suitability for any purpose.

An exception is made for files in readable text which contain their own license information, or files where an accompanying file exists (in the same directory) with a “-license” suffix added to the base-name name of the original file, and an extension of txt, html, or similar. For example “tidy” is accompanied by “tidy-license.txt”.`;

/** Grammars and themes the collection records no licence for, with the one
 * their upstream states, read at the commit the collection names. Keyed by
 * that commit as well, so an update to the upstream file fails the build until
 * the entry is read again. */
const UNRECORDED: { name: string; sha: string; notice: Notice }[] = [
  {
    name: "toml",
    sha: "e82b64c1e86396220786846201e9aa3f0a2d9ca2",
    notice: {
      files: ["toml.json"],
      url: "https://github.com/textmate/toml.tmbundle/blob/e82b64c1e86396220786846201e9aa3f0a2d9ca2/README.mdown",
      spdx: "TextMate bundle licence",
      text: TEXTMATE_BUNDLE,
    },
  },
  {
    name: "yaml",
    sha: "e54ceae3b719506dba7e481a77cea4a8b576ae46",
    notice: {
      files: ["yaml.json"],
      url: "https://github.com/textmate/yaml.tmbundle/blob/e54ceae3b719506dba7e481a77cea4a8b576ae46/README.mdown",
      spdx: "TextMate bundle licence",
      text: TEXTMATE_BUNDLE,
    },
  },
];

/** The MIT text of the `remarkjs/remark-math` repository, whose root holds the
 * one licence file for its packages. */
const REMARK_MATH_MIT = `(The MIT License)

Copyright (c) 2017 Junyoung Choi <fluke8259@gmail.com>

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.`;

/** Packages whose published files hold no licence file, with the text their
 * repository states at the commit npm records for the release. Keyed by
 * version as well, so an upgrade fails the build until the file is read
 * again. */
const SUPPLIED: { name: string; version: string; text: string }[] = [
  // https://github.com/remarkjs/remark-math/blob/88a9497e1ede93b958237c85edbf5651faeca7af/license
  { name: "rehype-katex", version: "7.0.1", text: REMARK_MATH_MIT },
  // https://github.com/remarkjs/remark-math/blob/d5d0660b150810a535bbb07eac6cc96a4510aa24/license
  { name: "remark-math", version: "6.0.0", text: REMARK_MATH_MIT },
];

/** A grammar or theme in the bundle: its canonical name, the upstream file it
 * was generated from, and its NOTICE entry. */
interface Collected {
  name: string;
  source: string;
  notice: Notice;
}

/** The grammars or themes whose modules the bundle renders. A module name is
 * the grammar's own or one of its aliases (`bash` re-exports `shellscript`); a
 * name the collection does not list, or one with neither a NOTICE entry nor an
 * [`UNRECORDED`] one, fails the build rather than leaving it unattributed. */
function collected(
  root: string,
  rendered: Set<string>,
  kind: Kind,
): Collected[] {
  const info: {
    name: string;
    source: string;
    sha: string;
    aliases?: string[];
  }[] = kind === "grammar" ? grammars : themes;
  const pkg = kind === "grammar" ? "tm-grammars" : "tm-themes";
  const entries = notices(
    readFileSync(path.join(root, "node_modules", pkg, "NOTICE"), "utf8"),
  );
  const names = new Set<string>();
  for (const id of rendered) {
    const normalized = id.split(path.sep).join("/");
    for (const collection of COLLECTIONS) {
      if (collection.kind !== kind) continue;
      const at = normalized.indexOf(collection.marker);
      if (at === -1) continue;
      const file = normalized.slice(at + collection.marker.length);
      const stem = file.replace(/\.mjs$/, "");
      if (stem === "index" || stem.includes("/")) continue;
      const entry = info.find(
        (item) => item.name === stem || item.aliases?.includes(stem),
      );
      if (!entry)
        throw new Error(`${kind} module ${file} names nothing ${pkg} lists`);
      names.add(entry.name);
    }
  }
  return [...names].sort().map((name) => {
    const { source, sha } = info.find((item) => item.name === name)!;
    const notice =
      entries.find((entry) => entry.files.includes(`${name}.json`)) ??
      UNRECORDED.find((entry) => entry.name === name && entry.sha === sha)
        ?.notice;
    if (!notice) {
      throw new Error(
        `${pkg} has no NOTICE entry for ${name}.json, and UNRECORDED none for ${name} at ${sha}`,
      );
    }
    return { name, source, notice };
  });
}

/** Each font licence beside the faces, `OFL-<family>.txt`. */
function fonts(dir: string): { file: string; text: string }[] {
  return readdirSync(dir)
    .filter((file) => /^OFL-.*\.txt$/.test(file))
    .sort()
    .map((file) => ({
      file,
      text: readFileSync(path.join(dir, file), "utf8"),
    }));
}

/** A package as the listing names it. */
const label = (dependency: Dependency) =>
  `${dependency.name} ${dependency.version}`;

/** A licence text with its line endings made LF and its trailing blank lines
 * dropped, so two copies that differ only there are one block. */
const normalized = (text: string) =>
  text.replace(/\r\n?/g, "\n").replace(/\s+$/, "");

/** `words` filled into lines of at most 80 columns. */
function filled(words: string[]): string {
  const lines: string[] = [];
  let line = "";
  for (const word of words) {
    const next = line === "" ? word : `${line} ${word}`;
    if (next.length > 80 && line !== "") {
      lines.push(line);
      line = word;
    } else {
      line = next;
    }
  }
  if (line !== "") lines.push(line);
  return lines.join("\n");
}

const prose = (text: string) => filled(text.split(/\s+/));

/** `prefix` and then `items`, comma-separated, filled at 80 columns. */
const listed = (prefix: string, items: string[]) =>
  filled([
    prefix,
    ...items.map((item, i) => (i < items.length - 1 ? `${item},` : item)),
  ]);

function block(heading: string, text: string): string {
  return `${RULE}\n${heading}\n${RULE}\n\n${text}\n`;
}

function render(
  packages: Dependency[],
  grammarsInBundle: Collected[],
  themesInBundle: Collected[],
  fontLicences: { file: string; text: string }[],
): string {
  const sorted = [...packages].sort((a, b) => label(a).localeCompare(label(b)));
  const width = Math.max(
    ...sorted.map((dependency) => label(dependency).length),
  );
  const out: string[] = [
    `${BANNER}\nWeb client\n${BANNER}\n`,
    prose(
      "The web client the binary serves is built from these npm packages, each " +
        "under the licence named beside it. The licence texts follow, each with " +
        "the packages it covers.",
    ),
    "",
    ...sorted.map(
      (dependency) =>
        `  ${label(dependency).padEnd(width)}  ${dependency.license}`,
    ),
    "",
  ];

  // One block per distinct text: most packages of one project share a file.
  const texts = new Map<string, { license: string; packages: string[] }>();
  for (const dependency of sorted) {
    const licenseText =
      dependency.licenseText ||
      SUPPLIED.find(
        (entry) =>
          entry.name === dependency.name &&
          entry.version === dependency.version,
      )?.text;
    if (!licenseText) {
      throw new Error(`${label(dependency)} has no licence file to reproduce`);
    }
    const text = [licenseText, dependency.noticeText]
      .filter((part): part is string => !!part)
      .map(normalized)
      .join("\n\n");
    const entry = texts.get(text) ?? {
      license: dependency.license ?? "",
      packages: [],
    };
    entry.packages.push(label(dependency));
    texts.set(text, entry);
  }
  for (const [text, { license: id, packages: users }] of texts) {
    out.push(block(listed(`${id}:`, users), text));
  }

  for (const [kind, collected] of [
    ["syntax grammars", grammarsInBundle],
    ["themes", themesInBundle],
  ] as const) {
    if (collected.length === 0) continue;
    out.push(
      prose(
        `The bundle includes these ${kind} from Shiki's collection, each generated ` +
          "from the upstream file named beside it and under the licence that follows.",
      ),
      "",
    );
    const byNotice = new Map<Notice, Collected[]>();
    for (const item of collected) {
      byNotice.set(item.notice, [...(byNotice.get(item.notice) ?? []), item]);
    }
    for (const [notice, items] of byNotice) {
      const heading = [
        notice.spdx,
        ...items.map((item) => `  ${item.name}: ${item.source}`),
        `Licence: ${notice.url}`,
      ].join("\n");
      out.push(block(heading, normalized(notice.text)));
    }
  }

  out.push(
    prose(
      "The fonts the client is set in are under the SIL Open Font License.",
    ),
    "",
  );
  for (const font of fontLicences) {
    out.push(
      block(
        `OFL-1.1: ${font.file.replace(/^OFL-|\.txt$/g, "")}`,
        normalized(font.text),
      ),
    );
  }
  return `${out.join("\n").replace(/\s+$/, "")}\n`;
}
