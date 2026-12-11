#!/usr/bin/env python3
"""Print license and notice files for the locked Cargo graph for one target."""

import argparse
import json
from pathlib import Path
import subprocess
import sys

ROOT = Path(__file__).resolve().parent.parent
FALLBACKS = {
    ("rig-http", "0.47.2"): "third-party-notices-rig.txt",
    ("rig-reqwest", "0.47.2"): "third-party-notices-rig.txt",
    ("rig-tungstenite", "0.47.2"): "third-party-notices-rig.txt",
    ("yaml-edit", "0.3.6"): "third-party-notices-apache-2.0.txt",
}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target", required=True, help="Rust target triple")
    args = parser.parse_args()
    metadata = json.loads(subprocess.check_output([
        "cargo", "metadata", "--locked", "--format-version", "1",
        "--filter-platform", args.target,
    ], cwd=ROOT, text=True))
    nodes = {node["id"]: node for node in metadata["resolve"]["nodes"]}
    root = metadata["resolve"]["root"]
    pending, visited = [root], set()
    while pending:
        package_id = pending.pop()
        if package_id in visited:
            continue
        visited.add(package_id)
        pending.extend(dep["pkg"] for dep in nodes[package_id]["deps"])

    packages = sorted((p for p in metadata["packages"] if p["id"] in visited and p["id"] != root),
                      key=lambda p: (p["name"], p["version"]))
    sections = []
    for package in packages:
        directory = Path(package["manifest_path"]).parent
        files = sorted(path for path in directory.iterdir() if path.is_file() and
                       path.name.lower().startswith(("license", "licence", "copying", "notice")))
        if package["license_file"]:
            path = directory / package["license_file"]
            if path not in files:
                files.append(path)
        if not files:
            fallback = FALLBACKS.get((package["name"], package["version"]))
            if not fallback:
                raise ValueError(f"No license file for {package['name']} {package['version']}")
            files = [ROOT / "scripts" / fallback]
        header = f"{package['name']} {package['version']} ({package['license'] or 'license-file'})"
        chunks = [header, "=" * len(header)]
        for path in files:
            chunks.extend([f"\n--- {path.name} ---\n", path.read_text(encoding="utf-8")])
        sections.append("\n".join(chunks))
    print(f"Third-party notices for target {args.target}\n")
    print("\n\n".join(sections))


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        print(f"third-party notices: {error}", file=sys.stderr)
        sys.exit(1)
