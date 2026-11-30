#!/usr/bin/env python3
"""Regenerate the notices for the packages bundled inside the vendored artifact builds.

The UMD builds under `assets/artifact-libs/` hold copies of the npm packages they were
bundled from, with the licence comments stripped, so those packages reach the binary's
notices only if `assets/licenses/bundled.toml` records them. This writes that record from
each release's own source map rather than from a dependency tree: the map names the file
every part of the build came from, and pnpm's `.pnpm/<name>@<version>/` paths state the
version the build used. A lockfile resolved today would say what a fresh install chooses
now, which is not what a shipped bundle contains.

For each build in `BUILDS`:

1. fetch `npm pack <package>@<version>` and compare the published file byte-for-byte with
   the committed one. The map belongs to that file, so this check is what makes the map's
   evidence about the committed bundle rather than about npm's current state;
2. read the map's `sources` (where each part came from) and its `mappings` (which span of
   the build each source owns). A source under `node_modules` names a package. A path that
   names `node_modules` twice came from a file another bundler prebuilt, and the inner
   package is the one whose code is there;
3. keep packages with a mapped region conservatively, even if the region is small.
   Minification can remove names and string literals without removing the code;
4. pin the versions the map leaves unnamed from the publishing repository's own lockfile at
   its release tag, then confirm every package, pinned by the map or not, by comparing the
   map's recorded text with that release's published bytes. A package no candidate confirms
   stops the run rather than being written on a guess;
5. write each package's licence text as that release ships it to
   `assets/licenses/bundles/`, and rewrite the generated region of
   `assets/licenses/bundled.toml`.

A release that ships a licence but states no identifier in its `package.json` is read by
hand and recorded in `OVERRIDES` with its reason, never guessed.

Needs npm and Python 3.11 or later. Run it after replacing a build in
`assets/artifact-libs/` (its README records the steps), then `python3 scripts/licenses.py`:

    python3 scripts/bundled-licenses.py --report   # findings only, writes nothing
    python3 scripts/bundled-licenses.py            # writes the record
    python3 scripts/bundled-licenses.py --check    # fail when the record is stale

`scripts/licenses.py` needs no npm: it renders the record and the texts left here, so the
document stays reproducible offline.
"""

import argparse
import hashlib
import json
import os
import re
import subprocess
import sys
import tarfile
import tempfile
import urllib.request
from collections import defaultdict
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
ASSETS = ROOT / "assets"
HERE = ASSETS / "licenses"
MANIFEST = HERE / "bundled.toml"
WORK = Path(tempfile.gettempdir()) / "efference-bundled-licenses"

BEGIN = "# --- bundled inside the vendored builds: written by scripts/bundled-licenses.py ---"
END = "# --- end of the generated bundled entries ---"

# The vendored builds whose published file bundles other packages. `published` is the file
# inside the release tarball that `build` must equal; `resolve` names the repository,
# lockfile and tag whose resolution pins the versions that release's map leaves unnamed.
BUILDS = [
    {
        "library": "D3",
        "package": "d3",
        "version": "7.9.0",
        "build": "artifact-libs/d3/d3.min.js",
        "published": "dist/d3.min.js",
        "resolve": ("d3/d3", "yarn.lock", "v{version}"),
        "reviewed_sha256": "f2094bbf6141b359722c4fe454eb6c4b0f0e42cc10cc7af921fc158fceb86539",
    },
    {
        "library": "Vega-Embed",
        "package": "vega-embed",
        "version": "6.29.0",
        "build": "artifact-libs/vega-embed/vega-embed.min.js",
        "published": "build/vega-embed.min.js",
        "resolve": ("vega/vega-embed", "package-lock.json", "v{version}"),
    },
    {
        "library": "Chart.js",
        "package": "chart.js",
        "version": "4.4.9",
        "build": "artifact-libs/chart.js/chart.umd.js",
        "published": "dist/chart.umd.js",
        "resolve": None,
    },
    {
        "library": "Vega-Lite",
        "package": "vega-lite",
        "version": "5.23.0",
        "build": "artifact-libs/vega-lite/vega-lite.min.js",
        "published": "build/vega-lite.min.js",
        "resolve": None,
    },
    {
        "library": "Mermaid",
        "package": "mermaid",
        "version": "11.4.1",
        "build": "artifact-libs/mermaid/mermaid.min.js",
        "published": "dist/mermaid.min.js",
        # Its map pins every version in the path, so no lockfile is read. A package that
        # ever arrives without a pin is reported for review rather than guessed at.
        "resolve": None,
    },
    {
        "library": "Vega",
        "package": "vega",
        "version": "5.33.1",
        "build": "artifact-libs/vega/vega.min.js",
        "published": "build/vega.min.js",
        # Its map cites flat node_modules paths, so the versions come from the lockfile the
        # repository commits at the release tag, then from the published bytes themselves.
        "resolve": ("vega/vega", "yarn.lock", "v{version}"),
    },
]

# Packages that arrive inside another release's prebuilt file, where the outer map names
# the package but not the version the enclosing release resolved: repository, lockfile, tag.
NESTED = {
    "path-browserify": ("microsoft/vscode-uri", "yarn.lock", "v3.0.8"),
}

# Releases that ship a licence text but state no identifier in package.json, with the
# reviewed answer and why it is right.
OVERRIDES = {
    ("khroma", "2.1.0"): ("MIT", "its shipped `license` file is the MIT text"),
}

B64 = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"
B64V = {c: i for i, c in enumerate(B64)}
CONT = 32  # the continuation bit of a base64-VLQ value
PNPM = re.compile(r"^((?:@[^/]+[+])?[^@/_]+)@([^/_]+)")


def fail(message):
    print(f"bundled-licenses: {message}", file=sys.stderr)
    sys.exit(1)


def run(args, cwd=None):
    result = subprocess.run(args, cwd=cwd, capture_output=True, text=True)
    if result.returncode != 0:
        fail(f"`{' '.join(args)}` exited {result.returncode}: {result.stderr.strip()[:300]}")
    return result.stdout


# --- reading a source map -------------------------------------------------------


def vlq(field):
    """The signed deltas held by one `mappings` segment."""
    values, value, shift = [], 0, 0
    for char in field:
        digit = B64V[char]
        value += (digit & 31) << shift
        if digit & CONT:
            shift += 5
            continue
        negative = value & 1
        value >>= 1
        values.append(-value if negative else value)
        value = shift = 0
    return values


def owned_regions(bundle, document):
    """The generated text each map source owns, keyed by source index.

    Each `mappings` line covers one generated line as comma-separated segments. A segment
    starts at its generated column and runs to the next segment or the line's end. The
    generated column resets per line; the source index, line and column are deltas carried
    across the whole field.
    """
    lines = bundle.split("\n")
    state, regions = [0, 0, 0], defaultdict(list)
    for number, line in enumerate(document["mappings"].split(";")):
        if not line:
            continue
        column, segments = 0, []
        for field in line.split(","):
            if not field:
                continue
            values = vlq(field)
            column += values[0]
            index = None
            if len(values) >= 4:
                state[0] += values[1]
                state[1] += values[2]
                state[2] += values[3]
                index = state[0]
            segments.append((column, index))
        for position, (start, index) in enumerate(segments):
            end = segments[position + 1][0] if position + 1 < len(segments) else len(lines[number])
            if index is not None:
                regions[index].append(lines[number][start:end])
    return regions


def head_and_rest(part):
    """Split a `node_modules` remainder into the package directory it starts with."""
    pieces = part.split("/")
    depth = 2 if pieces[0].startswith("@") else 1
    return "/".join(pieces[:depth]), "/".join(pieces[depth:])


def attribution(source):
    """`((package, version or None), path in package, enclosing package or None)` for a
    source under node_modules, or None for the publishing package's own files.

    A pnpm path repeats the package directory after the pin (`.pnpm/dayjs@1.11.13/
    node_modules/dayjs/dayjs.min.js`); a flat path does not (`node_modules/d3-array/
    src/ascending.js`). A remainder that names node_modules again came from a file another
    bundler prebuilt, so the inner package owns the code and its version is the enclosing
    release's resolution, which the outer map cannot state.
    """
    if "node_modules/" not in source:
        return None
    outer = source.split("node_modules/", 1)[1]
    parent = None
    if outer.startswith(".pnpm/"):
        head, _, rest = outer[len(".pnpm/"):].partition("/node_modules/")
        match = PNPM.match(head)
        if not match or not rest:
            return None
        name, version = match.group(1).replace("+", "/"), match.group(2)
        _, rest = head_and_rest(rest)
    else:
        name, rest = head_and_rest(outer)
        version = None
    if "node_modules/" in rest:
        parent = name
        name, rest = head_and_rest(rest.rsplit("node_modules/", 1)[1])
        version = None
    return (name, version), rest, parent


# --- npm and the registry -------------------------------------------------------


def release(name, version):
    """The extracted `package/` tree of one published release, cached under WORK."""
    directory = WORK / "release" / f"{name.replace('/', '+')}-{version}"
    if not directory.exists():
        directory.parent.mkdir(parents=True, exist_ok=True)
        scratch = WORK / "pack"
        scratch.mkdir(parents=True, exist_ok=True)
        reported = json.loads(
            run(["npm", "pack", "--ignore-scripts", "--json", f"{name}@{version}"], cwd=scratch)
        )[0]["filename"]
        with tarfile.open(scratch / reported) as tar:
            tar.extractall(directory, filter="data")
        (scratch / reported).unlink()
    return directory / "package"


def get_text(url):
    """One file from a repository tag, cached: these state the versions a release built with."""
    cache = WORK / "http"
    cache.mkdir(parents=True, exist_ok=True)
    path = cache / re.sub(r"[^a-z0-9.]+", "-", url.lower())
    if not path.exists():
        with urllib.request.urlopen(url, timeout=90) as response:
            path.write_bytes(response.read())
    return path.read_text(encoding="utf-8", errors="replace")


def lockfile(repository, name, tag):
    """Collect every resolved version of each package at the repository tag."""
    text = get_text(f"https://raw.githubusercontent.com/{repository}/{tag}/{name}")
    resolved = defaultdict(set)
    if name == "package-lock.json":
        # For flat map paths, resolve the root node_modules entry. Nested lock
        # paths must not supply a fallback for a missing flat resolution.
        for path, info in json.loads(text)["packages"].items():
            prefix = "node_modules/"
            if path.startswith(prefix) and "/node_modules/" not in path:
                if version := info.get("version"):
                    resolved[path[len(prefix):]].add(version)
        return resolved
    if not name.endswith("yarn.lock") or "# yarn lockfile v1" not in text:
        fail(f"unsupported lockfile format: {repository}/{tag}/{name}")
    specs = []
    for line in text.splitlines():
        if not line.strip() or line.startswith("#"):
            continue
        if not line.startswith((" ", "\t")):
            specs = [
                quoted or bare
                for quoted, bare in re.findall(r'"([^"]+)"|([^ ,]+)', line.rstrip(":"))
            ]
        elif line.strip().startswith("version "):
            version = line.strip().split(" ", 1)[1].strip('"')
            for spec in specs:
                package, _, _ = spec[1:].partition("@") if spec.startswith("@") else spec.partition("@")
                resolved[("@" if spec.startswith("@") else "") + package].add(version)
    return resolved


def unique_version(versions):
    return next(iter(versions)) if len(versions) == 1 else None


# --- building the record --------------------------------------------------------


def confirms(name, version, files):
    """How many of a package's recorded files a published release reproduces, and how many
    it contradicts. A release whose published tree keeps the text at another path (a
    prebuilt file whose map records build-time paths) still confirms it through that file's
    own map."""
    root = release(name, version)
    published, inner = {}, {}
    for path in root.rglob("*"):
        if path.is_file():
            published[str(path.relative_to(root)).replace(os.sep, "/")] = path
    for path in root.rglob("*.map"):
        try:
            other = json.loads(path.read_text(encoding="utf-8", errors="replace"))
        except Exception:
            continue
        for source, text in zip(other.get("sources", []), other.get("sourcesContent") or []):
            if text:
                inner.setdefault(source, set()).add(text)
                inner.setdefault(source.split("/")[-1], set()).add(text)
    agreed = disputed = 0
    for path, text in files.items():
        holder = published.get(path)
        if holder is not None and holder.read_bytes() == text.encode("utf-8"):
            agreed += 1
            continue
        if text in inner.get(path, ()) or text in inner.get(path.split("/")[-1], ()):
            agreed += 1
        else:
            disputed += 1
    return agreed, disputed


def survey_d3(build, root, published, notes):
    # This release has no source map. dist/d3.js is the unminified companion
    # to this UMD build: the aggregator re-exports all 30 direct dependencies.
    # Its browser bundle also includes InternMap, Delaunator and orient2d,
    # but not d3-dsv's command-line dependencies (commander, iconv-lite, rw).
    if hashlib.sha256(published.read_bytes()).hexdigest() != build["reviewed_sha256"]:
        fail("D3: review the mapless build's browser closure before updating its notices")
    manifest = json.loads((root / "package.json").read_text(encoding="utf-8"))
    dependencies = manifest["dependencies"]
    if len(dependencies) != 30 or any(not name.startswith("d3-") for name in dependencies):
        fail("D3: the aggregator's direct packages changed; review its browser closure")
    repository, name, tag = build["resolve"]
    resolved = lockfile(repository, name, tag.format(version=build["version"]))
    rows = []
    for package in sorted(set(dependencies) | {"internmap", "delaunator", "robust-predicates"}):
        versions = resolved.get(package, ())
        if not (version := unique_version(versions)):
            notes["unpinned"].append(("D3", package, tuple(sorted(versions))))
            continue
        rows.append(record("D3", package, version, {"parents": set()}, notes))
    return rows


def vega_workspace(build, document, regions, notes):
    # The release builds its own monorepo packages directly. Their npm tarballs
    # are not the inputs to this build (some module bytes differ).
    version = build["version"]
    base = f"https://raw.githubusercontent.com/vega/vega/v{version}"
    root_licence = get_text(f"{base}/LICENSE")
    if root_licence.encode("utf-8") != (ASSETS / "artifact-libs/vega/LICENSE").read_bytes():
        fail("Vega: refresh the vendored LICENSE from the tag before auditing its workspace")
    names = {
        match[1]
        for index, source in enumerate(document["sources"])
        if regions.get(index) and (match := re.fullmatch(r"\.\./\.\./(vega-[^/]+)/build/.+", source))
    }
    rows = []
    for name in sorted(names):
        manifest = json.loads(get_text(f"{base}/packages/{name}/package.json"))
        if manifest.get("name") != name or manifest.get("license") != "BSD-3-Clause":
            fail(f"Vega workspace: review {name}'s name and licence at v{version}")
        row = record("Vega", name, manifest["version"], {"parents": set()}, notes,
                     fallback=root_licence)
        row["source"] = f"https://github.com/vega/vega/tree/v{version}/packages/{name}"
        row["workspace"] = version
        rows.append(row)
    return rows


def survey(build, notes):
    """The `[[bundle]]` rows for one vendored build."""
    library = build["library"]
    root = release(build["package"], build["version"])
    published = root / build["published"]
    if not published.exists():
        fail(f"{build['package']}@{build['version']} ships no {build['published']}")
    if published.read_bytes() != (ASSETS / build["build"]).read_bytes():
        fail(
            f"{library}: the committed {build['build']} is not the published "
            f"{build['package']}@{build['version']} file, so that release's map is not "
            f"evidence about the bundle in the binary"
        )
    if "reviewed_sha256" in build:
        return survey_d3(build, root, published, notes)
    mapping = published.parent / f"{published.name}.map"
    if not mapping.exists():
        fail(f"{library}: {build['published']} ships no source map, so its bundled set is unreadable")
    document = json.loads(mapping.read_text(encoding="utf-8", errors="replace"))
    regions = owned_regions(published.read_text(encoding="utf-8", errors="replace"), document)
    contents = document.get("sourcesContent") or []

    seen, order = {}, []
    for index, source in enumerate(document["sources"]):
        found = attribution(source)
        if not found:
            continue
        key, path, parent = found
        text = contents[index] if index < len(contents) else None
        region = "".join(regions.get(index, []))
        if not region:
            continue
        if text is None:
            notes["missing-source"].append((library, source))
            continue
        entry = seen.setdefault(key, {"files": {}, "parents": set()})
        if parent:
            entry["parents"].add(parent)
        entry["files"][path] = text
    for key in seen:
        order.append(key)

    resolved = {}
    if build["resolve"]:
        repository, name, tag = build["resolve"]
        resolved = lockfile(repository, name, tag.format(version=build["version"]))
    rows = vega_workspace(build, document, regions, notes) if library == "Vega" else []
    for key in sorted(order):
        package, pinned = key
        entry = seen[key]
        versions = (resolved_nested(package) if not pinned and package in NESTED
                    else resolved.get(package, ()))
        version = pinned or unique_version(versions)
        if not version:
            notes["unpinned"].append((library, package, tuple(sorted(versions))))
            continue
        agreed, disputed = confirms(package, version, entry["files"])
        if disputed or not agreed:
            notes["unconfirmed"].append((library, package, version, agreed, disputed))
            continue
        rows.append(record(library, package, version, entry, notes))
    return rows


def resolved_nested(package):
    """The version the enclosing release resolved for a nested package."""
    repository, name, tag = NESTED[package]
    return lockfile(repository, name, tag).get(package, ())


# Applies only to code embedded in the vendored artifact JavaScript. For a dual
# licence, list the reviewed expression and the branch used for distribution.
ACCEPTED = {"Apache-2.0", "BSD-2-Clause", "BSD-3-Clause", "ISC", "MIT", "Unlicense"}
LICENCE_CHOICES = {"(MPL-2.0 OR Apache-2.0)": "Apache-2.0"}


def record(library, package, version, entry, notes, fallback=None):
    root = release(package, version)
    manifest = json.loads((root / "package.json").read_text(encoding="utf-8", errors="replace"))
    licence = manifest.get("license")
    if not licence:
        if (package, version) not in OVERRIDES:
            fail(
                f"{package}@{version} ships a licence but states no identifier in "
                f"package.json: read its text and add the answer to OVERRIDES"
            )
        licence, why = OVERRIDES[(package, version)]
        notes["overridden"].append(f"{package}@{version} ({why})")
    chosen = LICENCE_CHOICES.get(licence, licence)
    if chosen not in ACCEPTED:
        notes["unapproved"].append((library, package, version, licence))
    if chosen != licence:
        licence = f"{chosen} (selected from {licence})"
    repository = manifest.get("repository")
    if isinstance(repository, dict):
        repository = repository.get("url")
    repository = re.sub(r"^git\+", "", str(repository or manifest.get("homepage") or ""))
    repository = repository.removesuffix(".git") or f"https://www.npmjs.com/package/{package}"

    texts = sorted(
        one for one in os.listdir(root)
        if (root / one).is_file()
        and one.upper().startswith(("LICENSE", "LICENCE", "COPYING", "UNLICENSE", "NOTICE"))
        and not one.endswith((".js", ".cjs", ".mjs", ".d.ts", ".json"))
    )
    if not texts and fallback is None:
        fail(f"{package}@{version} ships no licence file")
    safe = package.replace("/", "+")
    license_file = f"licenses/bundles/{safe}@{version}.txt"
    body = "\n\n".join(
        (root / one).read_text(encoding="utf-8", errors="replace").strip() for one in texts
    ) or fallback
    return {
        "library": library,
        "package": package,
        "version": version,
        "license": licence,
        "license-file": license_file,
        "license-text": body.rstrip() + "\n",
        "source": repository,
        "inside": sorted(entry["parents"])[0] if entry["parents"] else None,
    }


def render(rows):
    out = [
        BEGIN,
        "# Do not edit between the markers: `scripts/bundled-licenses.py` rewrites this region",
        "# from each release's own source map, and `assets/artifact-libs/README.md` records how.",
        "# Each `license-file` names the text that release ships, copied verbatim.",
    ]
    for library in sorted({one["library"] for one in rows}):
        selected = [one for one in rows if one["library"] == library]
        out += ["", f"# The packages {library}'s published build bundles:", ""]
        for one in selected:
            out += [
                "[[bundle]]",
                f'library = "{one["library"]}"',
                f'package = "{one["package"]}"',
                f'version = "{one["version"]}"',
                f'license = "{one["license"]}"',
                f'license-file = "{one["license-file"]}"',
                f'source = "{one["source"]}"',
            ]
            if one.get("workspace"):
                out.append(f'# from the Vega v{one["workspace"]} workspace, not npm build bytes')
            if one["inside"]:
                out.append(f'# bundled inside {one["inside"]}, which ships it prebuilt')
            out.append("")
    out += ["", END]
    return "\n".join(out)


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--report", action="store_true", help="print the findings, write nothing")
    parser.add_argument("--check", action="store_true", help="fail when the record is out of date")
    args = parser.parse_args()

    WORK.mkdir(parents=True, exist_ok=True)
    notes = defaultdict(list)
    rows = []
    for build in BUILDS:
        rows += survey(build, notes)

    for library in sorted({one["library"] for one in rows}):
        print(f"{library}: {len([one for one in rows if one['library'] == library])} packages bundled")
    if notes["overridden"]:
        print(f"licence identifier read from the shipped text: {', '.join(sorted(notes['overridden']))}")
    blocked = bool(notes["unpinned"] or notes["unconfirmed"] or notes["unapproved"] or notes["missing-source"])
    for library, source in sorted(set(notes["missing-source"])):
        print(f"missing source text: {library} {source}", file=sys.stderr)
    for library, package, version, licence in sorted(set(notes["unapproved"])):
        print(f"unapproved licence: {library} {package}@{version}: {licence}", file=sys.stderr)
    if notes["unpinned"]:
        print(f"UNPINNED, needs review: {sorted(set(notes['unpinned']))}", file=sys.stderr)
    if notes["unconfirmed"]:
        print("not confirmed by the published bytes, needs review:", file=sys.stderr)
        for library, package, version, agreed, disputed in notes["unconfirmed"]:
            print(f"  {library} {package}@{version}: {agreed} files agree, {disputed} do not",
                  file=sys.stderr)

    manifest = MANIFEST.read_text(encoding="utf-8")
    document = render(rows)
    if BEGIN in manifest:
        head, _, tail = manifest.partition(BEGIN)
        _, _, kept = tail.partition(END)
        replacement = head + document + "\n" + kept.lstrip("\n")
    else:
        replacement = manifest.rstrip("\n") + "\n\n" + document + "\n"

    if args.report:
        return 1 if blocked else 0
    expected_texts = {}
    for row in rows:
        path = ASSETS / row["license-file"]
        expected = row["license-text"].encode("utf-8")
        if expected_texts.setdefault(path, expected) != expected:
            fail(f"conflicting licence texts for {path.relative_to(ROOT)}")
    if args.check:
        stale = [path for path, body in expected_texts.items()
                 if not path.is_file() or path.read_bytes() != body]
        for path in stale:
            print(f"missing or stale licence text: {path.relative_to(ROOT)}", file=sys.stderr)
        if stale or replacement != manifest:
            fail("the bundled record is out of date: run scripts/bundled-licenses.py")
        if blocked:
            return 1
        print(f"the bundled record is current ({len(rows)} packages)")
        return 0
    if blocked:
        fail("refusing to write a partial record: resolve the findings above first")
    for path, body in expected_texts.items():
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(body)
    MANIFEST.write_text(replacement, encoding="utf-8")
    print(f"wrote {len(rows)} bundled packages to {MANIFEST.relative_to(ROOT)}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
