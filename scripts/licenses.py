#!/usr/bin/env python3
"""Regenerate the third-party licenses document: the licence notices the binary
carries (docs/README.md, "Third-party licenses").

Writes assets/licenses/THIRD-PARTY-LICENSES.txt from three parts:

- the Rust crates: `cargo about generate` with assets/licenses/about.toml,
  whose `accepted` list refuses a crate under any licence outside it;
- the web client: web/dist/licenses-web.txt, which the web build writes
  (web/licenses.ts); this script runs `pnpm install` and `vite build` in web/
  first;
- the libraries, themes and data built into the binary: the entries of
  assets/licenses/bundled.toml and the licence files they name.

Run from the repository root, with every theme submodule initialized:

    python3 scripts/licenses.py

With `--check`, the document is generated in memory and compared with the checked-in
file: the script exits 1, with a summary of the difference, when they differ, and
writes nothing. CI runs this on the way to a release and in the release workflow. The
pre-commit hook runs the script without `--check` when a commit stages one of the
document's inputs.

    python3 scripts/licenses.py --check

Requires cargo-about (`cargo install --locked cargo-about --features cli`; the
`cli` feature is what builds the binary), pnpm, and Python 3.11 or later.
"""

import argparse
import difflib
import hashlib
import json
import subprocess
import sys
import tomllib
from collections import defaultdict
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
ASSETS = ROOT / "assets"
HERE = ASSETS / "licenses"
OUTPUT = HERE / "THIRD-PARTY-LICENSES.txt"
WEB_PART = ROOT / "web" / "dist" / "licenses-web.txt"

RULE = "-" * 80
BANNER = "=" * 80

HEADER = """\
Third-party licenses
====================

efference is distributed under the MIT License or the Apache License, Version
2.0, at your option. The binary also contains the third-party software listed
here, each part under the licence reproduced with it: the Rust crates it is
compiled from, the packages, syntax grammars and fonts of the web client it
serves, and the libraries, themes and syntax definitions built into it.
"""


def fail(message):
    print(f"licenses: {message}", file=sys.stderr)
    sys.exit(1)


def run(args, cwd=ROOT):
    result = subprocess.run(args, cwd=cwd, capture_output=True, text=True)
    sys.stderr.write(result.stderr)
    if result.returncode != 0:
        fail(f"`{' '.join(args)}` exited with {result.returncode}")
    return result


def normalized(text):
    """A licence text with LF line endings and no trailing blank lines, so two
    copies that differ only there are one block."""
    return text.replace("\r\n", "\n").replace("\r", "\n").rstrip()


def filled(words):
    """`words` filled into lines of at most 80 columns."""
    lines, line = [], ""
    for word in words:
        candidate = word if not line else f"{line} {word}"
        if len(candidate) > 80 and line:
            lines.append(line)
            line = word
        else:
            line = candidate
    if line:
        lines.append(line)
    return "\n".join(lines)


def prose(text):
    return filled(text.split())


def listed(prefix, items):
    """`prefix` and then `items`, comma-separated, filled at 80 columns."""
    return filled([prefix] + [f"{item}," for item in items[:-1]] + items[-1:])


def banner(title):
    return f"{BANNER}\n{title}\n{BANNER}\n"


def block(heading, text):
    return f"{RULE}\n{heading}\n{RULE}\n\n{text}\n"


def index(rows):
    """Rows of columns, each column but the last padded to its widest cell."""
    widths = [max(len(row[column]) for row in rows) for column in range(len(rows[0]) - 1)]
    return "\n".join(
        "  "
        + "  ".join(cell.ljust(width) for cell, width in zip(row, widths))
        + f"  {row[-1]}"
        for row in rows
    )


def require_submodules():
    """Every theme submodule initialized at the commit the tree records: build.rs
    compiles in whatever is checked out, and the notices list what release CI's
    recursive checkout builds."""
    status = run(["git", "submodule", "status"]).stdout.splitlines()
    missing = [line.split()[1] for line in status if line.startswith("-")]
    moved = [line.split()[1] for line in status if line.startswith(("+", "U"))]
    if missing:
        fail(f"uninitialized submodules: {', '.join(missing)} (git submodule update --init)")
    if moved:
        fail(f"submodules away from their recorded commit: {', '.join(moved)}")


def crates_json():
    """What `cargo about generate` prints for the locked dependencies.

    It takes most of a minute, and its output is determined by Cargo.lock, about.toml
    and cargo-about's version, so a successful run's output is kept under target/, named
    by a hash of those three, and read back while they are unchanged. A change to the web
    client or to a bundled library then regenerates the document in a few seconds."""
    args = [
        "cargo",
        "about",
        "generate",
        "--locked",
        "--fail",
        "--no-default-features",
        "--config",
        str(HERE / "about.toml"),
        "--format",
        "json",
    ]
    key = hashlib.sha256()
    key.update((ROOT / "Cargo.lock").read_bytes())
    key.update((HERE / "about.toml").read_bytes())
    key.update(run(["cargo", "about", "--version"]).stdout.encode())
    kept = ROOT / "target" / "licenses" / f"crates-{key.hexdigest()[:16]}.json"
    if kept.is_file():
        return kept.read_text(encoding="utf-8")
    result = run(args)
    # A clarification whose checksum no longer matches is dropped with a warning,
    # and the crate's text falls back to the canonical one.
    if "failed to validate" in result.stderr:
        fail("a clarification in about.toml no longer matches its crate's file")
    kept.parent.mkdir(parents=True, exist_ok=True)
    kept.write_text(result.stdout, encoding="utf-8")
    return result.stdout


def crates_part():
    data = json.loads(crates_json())

    # The workspace's own package has no registry source; its tree holds the
    # theme and library licences, which bundled.toml lists instead.
    def third_party(krate):
        return krate.get("source") is not None

    taken = defaultdict(set)
    blocks = {}
    for licence in data["licenses"]:
        users = [use["crate"] for use in licence["used_by"] if third_party(use["crate"])]
        if not users:
            continue
        entry = blocks.setdefault(normalized(licence["text"]), {"ids": set(), "crates": set()})
        entry["ids"].add(licence["id"])
        for krate in users:
            key = (krate["name"], krate["version"])
            entry["crates"].add(key)
            taken[key].add(licence["id"])

    crates = sorted(
        {
            (krate["package"]["name"], krate["package"]["version"])
            for krate in data["crates"]
            if third_party(krate["package"])
        }
    )
    untexted = [f"{name} {version}" for name, version in crates if (name, version) not in taken]
    if untexted:
        fail(f"no licence text for {', '.join(untexted)}")

    def label(key):
        return f"{key[0]} {key[1]}"

    out = [
        banner("Rust crates"),
        prose(
            f"The binary is compiled from these {len(crates)} crates, each under the "
            "licence named beside it; where a crate's licence expression allows a "
            "choice, the one named is the one taken. Each crate's source at the version listed is "
            "published at https://crates.io/crates/<name>/<version>. The licence texts "
            "follow, each with the crates it covers."
        ),
        "",
        index([(label(key), ", ".join(sorted(taken[key]))) for key in crates]),
        "",
    ]
    ordered = sorted(
        blocks.items(),
        key=lambda item: (sorted(item[1]["ids"]), min(item[1]["crates"])),
    )
    for text, entry in ordered:
        heading = listed(f"{', '.join(sorted(entry['ids']))}:", [label(key) for key in sorted(entry["crates"])])
        out.append(block(heading, text))
    return "\n".join(out)


def web_part():
    run(["pnpm", "install", "--frozen-lockfile"], cwd=ROOT / "web")
    # The bundle alone, without the typecheck `pnpm run build` runs first: the notices
    # depend on what is bundled, and the pre-commit hook runs this on every web commit.
    run(["pnpm", "exec", "vite", "build"], cwd=ROOT / "web")
    return WEB_PART.read_text(encoding="utf-8")


def bundled_part():
    manifest = tomllib.loads((HERE / "bundled.toml").read_text(encoding="utf-8"))
    sections = [
        ("library", "The libraries an artifact loads by name:"),
        ("bundle", "The packages bundled inside those libraries:"),
        ("theme", "The terminal client's themes:"),
        ("data", "Data a crate contains that was built from another project:"),
    ]
    out = [
        banner("Libraries, themes and data built into the binary"),
        prose(
            "The binary also embeds the files below, each under the licence named "
            "beside it. The licence texts follow, each with the entries it covers."
        ),
        "",
    ]
    blocks = {}
    for kind, title in sections:
        entries = [entry for entry in manifest.get(kind, []) if not entry.get("own")]
        rows = []
        for entry in entries:
            if kind == "bundle":
                label = f"{entry['package']} {entry['version']} (in {entry['library']})"
            else:
                label = " ".join(filter(None, [entry["name"], entry.get("version")]))
            rows.append((label, entry["license"], entry["source"]))
            path = ASSETS / entry["license-file"]
            if not path.is_file():
                fail(f"{label}: no licence file at {path}")
            text = normalized(path.read_text(encoding="utf-8"))
            blocks.setdefault(text, {"ids": [], "labels": []})
            if entry["license"] not in blocks[text]["ids"]:
                blocks[text]["ids"].append(entry["license"])
            blocks[text]["labels"].append(label)
        if rows:
            out += [title, "", index(rows), ""]
    for text, entry in blocks.items():
        out.append(block(listed(f"{', '.join(entry['ids'])}:", entry["labels"]), text))
    return "\n".join(out)


def generate():
    require_submodules()
    parts = [HEADER, crates_part(), web_part(), bundled_part()]
    return "\n".join(part.rstrip() + "\n" for part in parts)


def summarize(checked_in, generated):
    """What differs, as counts and the first lines of a unified diff."""
    diff = list(
        difflib.unified_diff(
            checked_in.splitlines(),
            generated.splitlines(),
            fromfile="checked in",
            tofile="regenerated",
            lineterm="",
            n=1,
        )
    )
    removed = sum(1 for line in diff if line.startswith("-") and not line.startswith("---"))
    added = sum(1 for line in diff if line.startswith("+") and not line.startswith("+++"))
    shown = 60
    lines = [f"{removed} lines only in the checked-in file, {added} only in the regenerated one:"]
    lines += diff[:shown]
    if len(diff) > shown:
        lines.append(f"... and {len(diff) - shown} more diff lines")
    return "\n".join(lines)


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument(
        "--check",
        action="store_true",
        help="compare with the checked-in file instead of writing it",
    )
    args = parser.parse_args()
    document = generate()
    if args.check:
        checked_in = OUTPUT.read_text(encoding="utf-8") if OUTPUT.is_file() else ""
        if checked_in != document:
            print(summarize(checked_in, document), file=sys.stderr)
            fail(
                f"{OUTPUT.relative_to(ROOT)} is out of date with the dependencies and the "
                "web build; run `python3 scripts/licenses.py` and commit the result"
            )
        print(f"{OUTPUT.relative_to(ROOT)} is up to date")
        return
    OUTPUT.write_text(document, encoding="utf-8")
    print(f"wrote {OUTPUT.relative_to(ROOT)} ({len(document.encode())} bytes)")


if __name__ == "__main__":
    main()
