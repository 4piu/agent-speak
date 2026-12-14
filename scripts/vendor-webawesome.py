#!/usr/bin/env python3
"""Vendor the Web Awesome components the web UI uses.

Downloads one pinned version from npm, checks it against the registry's
integrity hash, and copies into static/vendor/webawesome/ only the modules
those components import (following their import statements), byte for
byte, plus the licence and the theme's CSS. Runs no code from the package.

    scripts/vendor-webawesome.py

To change the version or the components, edit VERSION / COMPONENTS. The
target folder must not exist: move the old one aside first.
"""

import base64
import hashlib
import io
import json
import re
import sys
import tarfile
import urllib.request
from pathlib import Path

VERSION = "3.15.0"
COMPONENTS = [
    "checkbox",
    "dialog",
    "dropdown",
    "dropdown-item",
    "number-input",
    "option",
    "select",
    "slider",
    "switch",
    "tooltip",
]
# The theme's design tokens; native.css (which restyles every native
# element) and the utilities are left out.
STYLES = ["styles/layers.css", "styles/themes/default.css"]

ROOT = Path(__file__).resolve().parent.parent
TARGET = ROOT / "static" / "vendor" / "webawesome"
IMPORT = re.compile(r'''(?:from\s*|import\s*\(?\s*)"(\.{1,2}/[^"]+\.js)"''')


def fetch(url: str) -> bytes:
    with urllib.request.urlopen(url, timeout=60) as response:
        return response.read()


def main() -> int:
    if TARGET.exists():
        print(f"{TARGET} exists; move it aside first", file=sys.stderr)
        return 1
    meta = json.loads(fetch(f"https://registry.npmjs.org/@awesome.me/webawesome/{VERSION}"))
    tarball = fetch(meta["dist"]["tarball"])
    algorithm, expected = meta["dist"]["integrity"].split("-", 1)
    if algorithm != "sha512" or base64.b64encode(hashlib.sha512(tarball).digest()).decode() != expected:
        print("the download doesn't match the registry's integrity hash", file=sys.stderr)
        return 1

    files: dict[str, bytes] = {}
    with tarfile.open(fileobj=io.BytesIO(tarball)) as archive:
        for member in archive.getmembers():
            if member.isfile():
                files[member.name] = archive.extractfile(member).read()

    base = "package/dist-cdn/"
    wanted: set[str] = set()
    queue = [f"components/{name}/{name}.js" for name in COMPONENTS]
    while queue:
        path = queue.pop()
        if path in wanted:
            continue
        if base + path not in files:
            print(f"missing module {path}", file=sys.stderr)
            return 1
        wanted.add(path)
        text = files[base + path].decode("utf-8")
        folder = Path(path).parent
        for relative in IMPORT.findall(text):
            resolved = (folder / relative).as_posix()
            parts: list[str] = []
            for part in resolved.split("/"):
                if part == "..":
                    parts.pop()
                elif part != ".":
                    parts.append(part)
            queue.append("/".join(parts))

    # Stylesheets and the stylesheets they @import.
    css_import = re.compile(r"@import\s+url\('([^']+)'\)")
    styles: list[str] = []
    queue = list(STYLES)
    while queue:
        path = queue.pop()
        if path in styles:
            continue
        styles.append(path)
        for relative in css_import.findall(files[base + path].decode("utf-8")):
            parts: list[str] = []
            for part in (Path(path).parent / relative).as_posix().split("/"):
                if part == "..":
                    parts.pop()
                elif part != ".":
                    parts.append(part)
            queue.append("/".join(parts))

    for path in sorted(wanted) + styles:
        out = TARGET / path
        out.parent.mkdir(parents=True, exist_ok=True)
        out.write_bytes(files[base + path])
    (TARGET / "LICENSE.md").write_bytes(files["package/LICENSE.md"])
    entry = "".join(
        f'import "./components/{name}/{name}.js";\n' for name in COMPONENTS
    )
    (TARGET / "webawesome.js").write_text(
        f"// Web Awesome {VERSION}: the components the web UI uses.\n{entry}"
    )
    size = sum((TARGET / path).stat().st_size for path in wanted)
    print(f"Web Awesome {VERSION}: {len(wanted)} modules, {size // 1024} KB, in {TARGET}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
