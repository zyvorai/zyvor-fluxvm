#!/usr/bin/env python3
# Copyright 2026 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
"""Writes the third-party notices for what the Linux package's binaries contain.

    scripts/third-party-notices.py --target x86_64-unknown-linux-gnu > THIRD-PARTY-NOTICES.txt

Three sources, all pinned by files in this repository, so the same tree gives the same bytes (no dates, sorted):
  - Rust crates: the normal dependencies (not dev or build) of every package packaging/files.txt builds, from
    Cargo.lock, with the licence files each crate ships;
  - web UI: the non-dev packages of ui/package-lock.json (built into ui/*/dist, which the binaries embed), fetched
    from the locked URL and checked against the locked sha512;
  - the vendored xterm.js of the web terminal.
Needs cargo (metadata only, nothing is compiled), network access for the npm tarballs, and guestkit next to this
repository like any other workspace command. Fails rather than leaving a component out.
"""
import argparse, base64, hashlib, io, json, os, re, subprocess, sys, tarfile, urllib.request

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
NAMES = re.compile(r"^(licen[sc]e|copying|notice|unlicense|copyright)([-._].*)?$", re.I)

MIT = """Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated
documentation files (the "Software"), to deal in the Software without restriction, including without limitation the
rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit
persons to whom the Software is furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or substantial portions of the
Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE
WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR
COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR
OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.
"""

BSD3 = """Redistribution and use in source and binary forms, with or without modification, are permitted provided that the
following conditions are met:

1. Redistributions of source code must retain the above copyright notice, this list of conditions and the following
disclaimer.

2. Redistributions in binary form must reproduce the above copyright notice, this list of conditions and the following
disclaimer in the documentation and/or other materials provided with the distribution.

3. Neither the name of the copyright holder nor the names of its contributors may be used to endorse or promote
products derived from this software without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES,
INCLUDING, BUT NOT LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR
SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY,
WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
"""


def read(path):
    with open(path, encoding="utf-8", errors="replace") as f:
        return f.read()


def rust_components(target):
    meta = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", target], cwd=ROOT))
    packages = {p["id"]: p for p in meta["packages"]}
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    wanted = {"fluxvm-guest-agent" if f[1] == "guest" else f[2].split("/")[0]
              for f in (line.split() for line in read(os.path.join(ROOT, "packaging/files.txt")).splitlines())
              if len(f) >= 5 and f[0] == "core" and f[1] in ("bin", "guest")}
    # The guest agent's binary is named fluxvm-guest-agent; its cargo package is the one that declares it.
    roots = [i for i in meta["workspace_members"]
             if packages[i]["name"] in wanted or any(t["name"] in wanted and "bin" in t["kind"] for t in packages[i]["targets"])]
    seen, todo = set(), list(roots)
    while todo:
        i = todo.pop()
        if i in seen:
            continue
        seen.add(i)
        todo += [d["pkg"] for d in nodes[i]["deps"] if any(k["kind"] is None for k in d["dep_kinds"])]
    out = []
    for i in seen:
        p = packages[i]
        where = os.path.dirname(p["manifest_path"])
        vendored = os.path.relpath(where, ROOT).startswith("vendor" + os.sep)
        if p["source"] is None and not vendored:
            continue  # first party: this workspace and Zyvor's guestkit
        files = {f: os.path.join(where, f) for f in os.listdir(where) if NAMES.match(f) and os.path.isfile(os.path.join(where, f))}
        if p.get("license_file"):
            files[os.path.basename(p["license_file"])] = os.path.join(where, p["license_file"])
        src = (f"https://crates.io/crates/{p['name']}/{p['version']}" if (p["source"] or "").startswith("registry+")
               else p.get("repository") or "vendor/ in the FluxVM repository")
        out.append({"name": p["name"], "version": p["version"], "license": p.get("license") or "see licence file",
                    "source": src, "authors": ", ".join(p.get("authors") or []),
                    "texts": [(f, read(files[f])) for f in sorted(files)]})
    return out


def npm_components():
    lock = json.loads(read(os.path.join(ROOT, "ui/package-lock.json")))
    out = []
    for key, p in lock["packages"].items():
        # @types/* and csstype are type declarations: nothing of them ends up in a bundle.
        name = key.rsplit("node_modules/", 1)[-1]
        if "node_modules/" not in key or p.get("dev") or p.get("link") or name.startswith("@types/") or name == "csstype":
            continue
        algo, want = p["integrity"].split("-", 1)
        data = urllib.request.urlopen(p["resolved"], timeout=60).read()
        if base64.b64encode(hashlib.new(algo, data).digest()).decode() != want:
            sys.exit(f"third-party-notices: {name}: the download does not match ui/package-lock.json")
        texts = []
        with tarfile.open(fileobj=io.BytesIO(data), mode="r:gz") as tar:
            for m in tar.getmembers():
                parts = m.name.split("/")
                if m.isfile() and len(parts) == 2 and NAMES.match(parts[1]):
                    texts.append((parts[1], tar.extractfile(m).read().decode("utf-8", "replace")))
        out.append({"name": name, "version": p["version"], "license": p.get("license", "see licence file"),
                    "source": p["resolved"], "authors": "", "texts": sorted(texts)})
    return out


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--target", required=True, help="rust target triple of the packaged binaries")
    a = ap.parse_args()

    vendored = os.path.join(ROOT, "crates/fluxvm-api/src/terminal/vendor/LICENSE-xterm")
    components = [("Rust crates", rust_components(a.target)), ("Web UI packages (embedded in the binaries)", npm_components()),
                  ("Vendored web terminal", [{"name": "xterm.js and addons", "version": "vendored", "license": "MIT",
                    "source": "https://github.com/xtermjs/xterm.js", "authors": "",
                    "texts": [("LICENSE-xterm", read(vendored))]}])]

    everything = [c for _, cs in components for c in cs]
    apache = sorted((t for c in everything for _, t in c["texts"] if "Apache License" in t and "TERMS AND CONDITIONS" in t),
                    key=lambda t: (len(t), t))
    texts, index = [], {}

    def ref(text):
        key = " ".join(text.split())
        if key not in index:
            texts.append(text.rstrip())
            index[key] = len(texts)
        return f"[{index[key]}]"

    out = ["THIRD-PARTY NOTICES",
           "",
           "FluxVM's binaries contain the components below. Each stays under its own licence, which the Zyvor Production",
           "Licence does not restrict. Numbers in brackets point at the licence texts at the end of this file.",
           "The Rust standard library (MIT OR Apache-2.0, https://github.com/rust-lang/rust) is linked in as well.",
           "Components under the MPL-2.0 are used unmodified; their source is at the address listed with them."]
    for title, cs in components:
        out += ["", "=" * 80, title, "=" * 80]
        for c in sorted(cs, key=lambda c: (c["name"], c["version"])):
            refs = [f"{f} {ref(t)}" for f, t in c["texts"]]
            if not refs:  # a crate that ships no licence file: give the standard text its expression allows
                who = c["authors"] or f"the {c['name']} authors"
                if "MIT" in c["license"]:
                    refs = [f"standard MIT text {ref(f'Copyright (c) {who}' + chr(10) * 2 + MIT)}"]
                elif "Apache-2.0" in c["license"] and apache:
                    refs = [f"standard Apache-2.0 text {ref(apache[0])}"]
                elif c["license"] == "BSD-3-Clause":
                    refs = [f"standard BSD-3-Clause text {ref(f'Copyright (c) {who}' + chr(10) * 2 + BSD3)}"]
                else:
                    sys.exit(f"third-party-notices: no licence text for {c['name']} {c['version']} ({c['license']})")
            out.append(f"{c['name']} {c['version']}  ({c['license']})  {c['source']}")
            out.append("    " + ", ".join(refs))
    for n, text in enumerate(texts, 1):
        out += ["", "-" * 80, f"[{n}]", "-" * 80, text]
    sys.stdout.buffer.write(("\n".join(out) + "\n").encode())


if __name__ == "__main__":
    main()
