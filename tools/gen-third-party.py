#!/usr/bin/env python3
"""Writes THIRD-PARTY-LICENSES.md: every Rust crate linked into the Linux build, with its
declared license and the license files shipped in its source, and checks that each crate
can be used in a program under GPL-3.0-or-later.

Usage:
  tools/gen-third-party.py > THIRD-PARTY-LICENSES.md
  tools/gen-third-party.py --check     fail if the committed file is out of date

Exits 1 and lists the crates on stderr when a license is not on the compatible list.
Needs a populated cargo registry (run `cargo fetch` first) and sources that are not vendored:
with `cargo vendor` sources the crates in git repositories lose their license files.
"""
import hashlib
import json
import os
import re
import subprocess
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OUTPUT = os.path.join(ROOT, "THIRD-PARTY-LICENSES.md")
LICENSE_FILE = re.compile(r"^(LICEN[CS]E|COPYING|UNLICENSE|NOTICE)", re.I)
OWN_CRATES = {"meridian", "meridian-core", "meridian-hw"}

# Licenses whose terms allow linking into a GPL-3.0-or-later program. Permissive ones
# need only their notice kept; MPL-2.0 files stay under MPL-2.0 (no changes are made to
# them here); LGPL and GPL-3 are fine with GPL-3.
COMPATIBLE = {
    "0BSD", "Apache-2.0", "Apache-2.0 WITH LLVM-exception", "BSD-2-Clause", "BSD-3-Clause",
    "BSL-1.0", "CC0-1.0", "ISC", "MIT", "MIT-0", "MPL-2.0", "Unicode-3.0", "Unicode-DFS-2016",
    "Unlicense", "Zlib", "OFL-1.1", "LGPL-2.1-or-later", "LGPL-3.0-or-later",
    "GPL-3.0-or-later", "GPL-3.0-only", "CDLA-Permissive-2.0",
}


def run(*args):
    return subprocess.run(args, cwd=ROOT, check=True, capture_output=True, text=True).stdout


def linked_crates():
    out = run("cargo", "tree", "-e", "normal", "--target", "x86_64-unknown-linux-gnu",
              "--prefix", "none", "--format", "{p}")
    return {m.groups() for m in map(lambda l: re.match(r"(\S+) v(\S+)", l), out.splitlines()) if m}


# For crates with no license field: what their license file says, by a phrase from it.
TEXT_SIGNATURES = [
    ("Mozilla Public License Version 2.0", "MPL-2.0"),
    ("free and unencumbered software released into the public domain", "Unlicense"),
    ("Permission is hereby granted, free of charge", "MIT"),
    ("Apache License", "Apache-2.0"),
    ("GNU GENERAL PUBLIC LICENSE\n                       Version 3", "GPL-3.0-only"),
]


def license_from_text(bodies):
    for signature, spdx in TEXT_SIGNATURES:
        if any(signature in b for b in bodies):
            return spdx + " (from license text)"
    return "see license text"


def license_ok(expr):
    expr = expr.removesuffix(" (from license text)")
    """True when the SPDX expression offers at least one compatible choice."""
    tokens = re.findall(r"\(|\)|[^\s()]+", expr.replace("/", " OR "))
    pos = 0

    def parse_or():
        nonlocal pos
        ok = parse_and()
        while pos < len(tokens) and tokens[pos].upper() == "OR":
            pos += 1
            ok = parse_and() or ok
        return ok

    def parse_and():
        nonlocal pos
        ok = parse_term()
        while pos < len(tokens) and tokens[pos].upper() == "AND":
            pos += 1
            ok = parse_term() and ok
        return ok

    def parse_term():
        nonlocal pos
        if tokens[pos] == "(":
            pos += 1
            ok = parse_or()
            pos += 1
            return ok
        name = tokens[pos]
        pos += 1
        if pos + 1 < len(tokens) and tokens[pos].upper() == "WITH":
            name += " WITH " + tokens[pos + 1]
            pos += 2
        return name in COMPATIBLE

    return parse_or()


def license_files(manifest):
    """License files next to the manifest, else in the nearest parent that has some
    (workspace crates keep them at the repository root), plus any shipped with bundled C
    sources (rusqlite's SQLite is public domain and says so in its own notice)."""
    d = os.path.dirname(manifest)
    nested = []
    for sub in ("vendor", "third_party", "thirdparty", "deps", "res"):
        for dirpath, dirs, names in os.walk(os.path.join(d, sub)):
            dirs.sort()
            if dirpath[len(d):].count(os.sep) > 4:
                dirs[:] = []
            nested += [os.path.join(dirpath, n) for n in sorted(names) if LICENSE_FILE.match(n)]
    return nested + _own_license_files(d)


def _own_license_files(d):
    for _ in range(4):
        # A crate vendored inside this repository must not pick up the program's own LICENSE.
        if d == ROOT:
            break
        found = sorted(f for f in os.listdir(d) if LICENSE_FILE.match(f) and os.path.isfile(os.path.join(d, f)))
        if found:
            return [os.path.join(d, f) for f in found]
        if os.path.exists(os.path.join(d, ".git")):
            break
        d = os.path.dirname(d)
    return []


# sctk-adwaita compiles in this font and ships no license file for it. The copyright lines are the
# font's own; it is under the same Open Font License that libcosmic ships for Open Sans.
CANTARELL_NOTICE = """Cantarell-Regular.ttf, built into sctk-adwaita for window titles.

Copyright (c) 2009-2011, Understanding Limited (dave@understandinglimited.com),
Copyright (c) 2010-2011, Jakub Steiner (jimmac@gmail.com).
"""


def cantarell_license(pkgs):
    libcosmic = next(p for p in pkgs if p["name"] == "libcosmic")
    path = os.path.join(os.path.dirname(libcosmic["manifest_path"]), "res", "open-sans", "LICENSE")
    body = open(path, encoding="utf-8").read()
    return CANTARELL_NOTICE + "\n" + body[body.index("SIL OPEN FONT LICENSE Version 1.1"):].strip()


def gpl_only_note(rows):
    """Crates licensed GPL-3.0-only make the linked program GPL-3.0 as a whole."""
    names = [f"{n} {v}" for n, v, lic, _ in rows if lic.startswith("GPL-3.0-only")]
    if not names:
        return []
    return ["These crates are GPL-3.0-only: " + ", ".join(names) + ". Linked into Meridian, they make "
            "the built program GPL-3.0 as a whole; Meridian's own source stays GPL-3.0-or-later.\n"]


def render():
    wanted = linked_crates()
    meta = json.loads(run("cargo", "metadata", "--format-version", "1",
                          "--filter-platform", "x86_64-unknown-linux-gnu"))
    pkgs = sorted((p for p in meta["packages"] if (p["name"], p["version"]) in wanted),
                  key=lambda p: (p["name"], p["version"]))
    texts, rows, flagged = {}, [], []
    for p in pkgs:
        if p["name"] in OWN_CRATES:
            continue
        files = license_files(p["manifest_path"])
        digests = []
        bodies = [open(f, encoding="utf-8", errors="replace").read().strip() for f in files]
        if p["name"] == "sctk-adwaita":
            bodies.append(cantarell_license(pkgs))
        for body in bodies:
            h = hashlib.sha256(body.encode()).hexdigest()[:12]
            texts.setdefault(h, [body, []])[1].append(f"{p['name']} {p['version']}")
            digests.append(h)
        lic = p.get("license") or license_from_text(
            [open(f, encoding="utf-8", errors="replace").read() for f in files])
        if not license_ok(lic):
            flagged.append(f"{p['name']} {p['version']}: {lic}")
        rows.append((p["name"], p["version"], lic, digests))
    out = ["# Third-party licenses\n",
           "Generated by `tools/gen-third-party.py` from `cargo metadata`. Lists the Rust crates "
           "linked into the Linux build, with the license each declares and the license files in its "
           "source.\n",
           "Meridian itself is GPL-3.0-or-later. `meridian/assets/README.md` names the sources of the photos.\n",
           *gpl_only_note(rows),
           "Fonts built into the program: Open Sans and Noto Sans Mono (license texts under `libcosmic`), Cantarell "
           "(under `sctk-adwaita`) and Iced-Icons (under `iced_graphics`).\n",
           "## Crates\n",
           "| Crate | Version | License | Text |\n|---|---|---|---|"]
    for name, ver, lic, digests in rows:
        links = ", ".join(f"[{d}](#text-{d})" for d in digests) or "-"
        out.append(f"| {name} | {ver} | {lic} | {links} |")
    out.append("\n## License texts\n")
    for h, (body, users) in sorted(texts.items()):
        out.append(f'<a id="text-{h}"></a>\n### Text {h}\n')
        out.append("Used by: " + ", ".join(users) + "\n")
        out.append("```text\n" + body + "\n```\n")
    return "\n".join(out), flagged


def main():
    text, flagged = render()
    for line in flagged:
        print(f"NOT ON THE COMPATIBLE LIST: {line}", file=sys.stderr)
    if "--check" in sys.argv:
        if open(OUTPUT, encoding="utf-8").read() != text + "\n":
            print("THIRD-PARTY-LICENSES.md is out of date; run tools/gen-third-party.py", file=sys.stderr)
            return 1
    else:
        print(text)
    return 1 if flagged else 0


if __name__ == "__main__":
    sys.exit(main())
