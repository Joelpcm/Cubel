#!/usr/bin/env python3
"""Write the licences of everything that goes inside the program.

Usage: licenses.py OUTPUT, after `npm ci` in web/panel.
"""

import json
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
NAMES = ("licen", "copying", "notice", "ofl")


def texts(folder: Path) -> list[str]:
    files = sorted(file for file in folder.iterdir() if file.is_file() and file.name.lower().startswith(NAMES))
    return [file.read_text(errors="replace").strip() for file in files]


def crates():
    order = ["cargo", "metadata", "--format-version=1", "--locked", "--filter-platform=x86_64-unknown-linux-gnu"]
    for package in json.loads(subprocess.check_output(order, cwd=ROOT))["packages"]:
        if package["source"]:
            yield package["name"], package["version"], package["license"], Path(package["manifest_path"]).parent


def modules():
    lock = json.loads((ROOT / "web/panel/package-lock.json").read_text())
    for place in lock["packages"]:
        folder = ROOT / "web/panel" / place
        # Those of other systems are not installed.
        if place and (folder / "package.json").exists():
            package = json.loads((folder / "package.json").read_text())
            if "name" in package:
                yield package["name"], package.get("version"), package.get("license"), folder


def main():
    # Many share the same text: it is written once, with all of their names.
    found: dict[str, set[str]] = {}
    for name, version, licence, folder in [*crates(), *modules()]:
        text = "\n\n".join(texts(folder)) or f"It says that its licence is {licence}, without its text."
        found.setdefault(text, set()).add(f"{name} {version} ({licence})")
    parts = ["\n".join(sorted(names)) + "\n\n" + text for text, names in found.items()]
    line = "\n\n" + "=" * 78 + "\n\n"
    head = "Cubel is made with the work of others. These are their licences."
    Path(sys.argv[1]).write_text(line.join([head, *sorted(parts)]) + "\n")


main()
