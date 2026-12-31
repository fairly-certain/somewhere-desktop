#!/usr/bin/env python3
"""Enforce that `sw-desktop-updater` stays free of Rune, Plugged-In and the desktop app.

The updater crate is extracted so it can be built and tested without the Rune UI stack.
This check walks both workspace member manifests and Cargo.lock so a direct or transitive
dependency on `rune*`, `plugged-in*` or `somewhere-desktop` fails loudly.
"""

from __future__ import annotations

import sys
import tomllib
from collections import defaultdict
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
TARGET = "sw-desktop-updater"
DEP_SECTIONS = ("dependencies", "dev-dependencies", "build-dependencies")


def forbidden(name: str) -> bool:
    return (
        name == "somewhere-desktop"
        or name.startswith("rune")
        or name.startswith("plugged-in")
    )


def dep_name(key: str, spec: object) -> str:
    if isinstance(spec, dict) and isinstance(spec.get("package"), str):
        return spec["package"]
    return key


def manifest_deps(manifest: Path) -> tuple[str, set[str]]:
    with manifest.open("rb") as file:
        data = tomllib.load(file)
    name = data.get("package", {}).get("name", manifest.parent.name)
    deps: set[str] = set()

    def collect(table: object) -> None:
        if not isinstance(table, dict):
            return
        for section in DEP_SECTIONS:
            entries = table.get(section)
            if isinstance(entries, dict):
                deps.update(dep_name(key, spec) for key, spec in entries.items())

    collect(data)
    targets = data.get("target")
    if isinstance(targets, dict):
        for table in targets.values():
            collect(table)
    workspace = data.get("workspace")
    if isinstance(workspace, dict):
        collect(workspace)
    return name, deps


def workspace_manifests() -> list[Path]:
    with (ROOT / "Cargo.toml").open("rb") as file:
        root = tomllib.load(file)
    members = root.get("workspace", {}).get("members", ["."])
    manifests = []
    for member in members:
        pattern = ROOT / member / "Cargo.toml" if member != "." else ROOT / "Cargo.toml"
        if pattern.is_file():
            manifests.append(pattern)
        else:
            manifests.extend(sorted(ROOT.glob(f"{member}/Cargo.toml")))
    return manifests


def lock_deps() -> dict[str, set[str]]:
    lock = ROOT / "Cargo.lock"
    if not lock.is_file():
        return {}
    with lock.open("rb") as file:
        data = tomllib.load(file)
    graph: dict[str, set[str]] = defaultdict(set)
    for package in data.get("package", []):
        name = package.get("name")
        if not isinstance(name, str):
            continue
        for dep in package.get("dependencies", []):
            if isinstance(dep, str) and dep:
                graph[name].add(dep.split()[0])
    return graph


def main() -> int:
    manifests: dict[str, set[str]] = {}
    for manifest in workspace_manifests():
        name, deps = manifest_deps(manifest)
        manifests[name] = deps
    if TARGET not in manifests:
        print(f"{TARGET}: manifest not found in workspace members", file=sys.stderr)
        return 1

    lock = lock_deps()
    queue: list[tuple[str, tuple[str, ...]]] = [(TARGET, (TARGET,))]
    visited: set[str] = set()
    failures: list[tuple[str, ...]] = []
    while queue:
        name, chain = queue.pop(0)
        if name in visited:
            continue
        visited.add(name)
        if forbidden(name):
            failures.append(chain)
            continue
        for dep in sorted(manifests.get(name, set()) | lock.get(name, set())):
            if dep not in visited:
                queue.append((dep, chain + (dep,)))

    if failures:
        for chain in failures:
            print("forbidden dependency path: " + " -> ".join(chain), file=sys.stderr)
        return 1
    print(
        f"{TARGET}: OK ({len(visited)} packages reachable; "
        "no rune*, plugged-in* or somewhere-desktop dependency)"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
