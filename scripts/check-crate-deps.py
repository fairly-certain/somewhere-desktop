#!/usr/bin/env python3
"""Enforce that `sw-desktop-updater` stays free of Rune, Plugged-In and the desktop app.

The updater crate is extracted so it can be built and tested without the Rune UI stack.
This check walks both workspace member manifests and Cargo.lock so a direct or transitive
dependency on `rune*`, `plugged-in*` or `somewhere-desktop` fails loudly.

It also asserts that `mobile/ffi` never joins the root workspace graph: the mobile FFI crates
build with their own targets and async stacks, so a stray `members` entry would pull tokio,
quinn, noq and iroh into the default desktop build.

`--self-test` plants temporary workspaces (clean, forbidden dependency, `mobile/ffi` joined as a
member, `./mobile/ffi`, `mobile/*`, and an unrelated `mobile/ffi-tools`) and proves the check
accepts only the clean and unrelated ones.
"""

from __future__ import annotations

import fnmatch
import posixpath
import sys
import tempfile
import tomllib
from collections import defaultdict
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
TARGET = "sw-desktop-updater"
DEP_SECTIONS = ("dependencies", "dev-dependencies", "build-dependencies")
MOBILE_FFI = "mobile/ffi"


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


def workspace_sections(root: Path) -> tuple[list[str], list[str]]:
    """Return the root manifest's `workspace.members` and `workspace.exclude` entries."""
    with (root / "Cargo.toml").open("rb") as file:
        workspace = tomllib.load(file).get("workspace", {})
    members = [str(m) for m in workspace.get("members", ["."])]
    exclude = [str(e) for e in workspace.get("exclude", [])]
    return members, exclude


def matches_mobile_ffi(entry: str) -> bool:
    """True when a `members`/`exclude` entry names `mobile/ffi` itself.

    `./mobile/ffi`, `mobile//ffi` and `mobile/*`/`mobile/**` all cover the crate, while
    `mobile/ffi-tools` must not. Normalise first, then compare exact and glob forms.
    """
    norm = posixpath.normpath(entry.strip())
    if norm in ("", "."):
        return False
    return norm == MOBILE_FFI or fnmatch.fnmatch(MOBILE_FFI, norm)


def mobile_ffi_failures(root: Path) -> list[str]:
    members, exclude = workspace_sections(root)
    failures = []
    joined = [m for m in members if matches_mobile_ffi(m)]
    if joined:
        failures.append(
            f"{MOBILE_FFI} is listed in workspace.members ({', '.join(joined)}); it must stay "
            "excluded so the mobile async stack never joins the desktop graph"
        )
    if not any(matches_mobile_ffi(entry) for entry in exclude):
        failures.append(
            f"workspace.exclude in Cargo.toml must list {MOBILE_FFI!r} (found {exclude or '[]'})"
        )
    return failures


def workspace_manifests(root: Path) -> list[Path]:
    members, _ = workspace_sections(root)
    manifests = []
    for member in members:
        pattern = root / member / "Cargo.toml" if member != "." else root / "Cargo.toml"
        if pattern.is_file():
            manifests.append(pattern)
        else:
            manifests.extend(sorted(root.glob(f"{member}/Cargo.toml")))
    return manifests


def lock_deps(root: Path) -> dict[str, set[str]]:
    lock = root / "Cargo.lock"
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


def forbidden_paths(root: Path) -> list[tuple[str, ...]]:
    """Every forbidden package reachable from TARGET, as dependency chains."""
    manifests: dict[str, set[str]] = {}
    for manifest in workspace_manifests(root):
        name, deps = manifest_deps(manifest)
        manifests[name] = deps
    if TARGET not in manifests:
        return [("manifest not found in workspace members", TARGET)]

    lock = lock_deps(root)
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
    return failures


def check(root: Path) -> list[str]:
    failures = [
        "forbidden dependency path: " + " -> ".join(chain)
        for chain in forbidden_paths(root)
    ]
    failures.extend(mobile_ffi_failures(root))
    return failures


def _write_workspace(root: Path, *, updater_deps: str, members: str, exclude: str) -> None:
    root.mkdir(parents=True, exist_ok=True)
    (root / "Cargo.toml").write_text(
        "[workspace]\n"
        'resolver = "3"\n'
        f"members = {members}\n"
        f"exclude = {exclude}\n"
        "\n"
        "[package]\n"
        'name = "somewhere-desktop"\n'
        'version = "0.0.0"\n'
        'edition = "2024"\n',
        encoding="utf-8",
    )
    updater = root / "crates" / TARGET
    updater.mkdir(parents=True, exist_ok=True)
    (updater / "Cargo.toml").write_text(
        "[package]\n"
        f'name = "{TARGET}"\n'
        'version = "0.0.0"\n'
        'edition = "2024"\n'
        "\n"
        "[dependencies]\n" + updater_deps,
        encoding="utf-8",
    )
    ffi = root / MOBILE_FFI
    ffi.mkdir(parents=True, exist_ok=True)
    (ffi / "Cargo.toml").write_text(
        '[package]\nname = "somewhere-app-ffi"\nversion = "0.0.0"\nedition = "2024"\n',
        encoding="utf-8",
    )


def self_test() -> int:
    cases: list[tuple[str, dict[str, str], bool]] = [
        (
            "clean workspace",
            {
                "updater_deps": 'sha2 = "0.10"\n',
                "members": '["." , "crates/sw-desktop-updater"]',
                "exclude": '["mobile/ffi"]',
            },
            True,
        ),
        (
            "forbidden dependency",
            {
                "updater_deps": 'plugged-in-core = "0.2"\n',
                "members": '["." , "crates/sw-desktop-updater"]',
                "exclude": '["mobile/ffi"]',
            },
            False,
        ),
        (
            "mobile/ffi joined as a member",
            {
                "updater_deps": 'sha2 = "0.10"\n',
                "members": '["." , "crates/sw-desktop-updater", "mobile/ffi"]',
                "exclude": "[]",
            },
            False,
        ),
        (
            "./mobile/ffi joined as a member",
            {
                "updater_deps": 'sha2 = "0.10"\n',
                "members": '["." , "crates/sw-desktop-updater", "./mobile/ffi"]',
                "exclude": '["mobile/ffi"]',
            },
            False,
        ),
        (
            "mobile/* joined as a member",
            {
                "updater_deps": 'sha2 = "0.10"\n',
                "members": '["." , "crates/sw-desktop-updater", "mobile/*"]',
                "exclude": '["mobile/ffi"]',
            },
            False,
        ),
        (
            "unrelated mobile/ffi-tools member is allowed",
            {
                "updater_deps": 'sha2 = "0.10"\n',
                "members": '["." , "crates/sw-desktop-updater", "mobile/ffi-tools"]',
                "exclude": '["mobile/ffi"]',
            },
            True,
        ),
        (
            "normalised ./mobile/ffi exclude is accepted",
            {
                "updater_deps": 'sha2 = "0.10"\n',
                "members": '["." , "crates/sw-desktop-updater"]',
                "exclude": '["./mobile/ffi"]',
            },
            True,
        ),
    ]
    failures = 0
    with tempfile.TemporaryDirectory(prefix="check-crate-deps-") as scratch:
        for index, (label, files, should_pass) in enumerate(cases):
            root = Path(scratch) / f"case{index}"
            _write_workspace(root, **files)  # type: ignore[arg-type]
            found = check(root)
            ok = not found if should_pass else bool(found)
            if not ok:
                failures += 1
                print(
                    f"check-crate-deps self-test: {label} -> expected "
                    f"{'pass' if should_pass else 'failure'}, got {found or 'pass'}",
                    file=sys.stderr,
                )
    if failures:
        return 1
    print(f"check-crate-deps self-test: OK ({len(cases)} planted workspaces)")
    return 0


def main(argv: list[str]) -> int:
    if argv == ["--self-test"]:
        return self_test()
    if argv:
        print("usage: check-crate-deps.py [--self-test]", file=sys.stderr)
        return 2

    failures = check(ROOT)
    if failures:
        for failure in failures:
            print(failure, file=sys.stderr)
        return 1
    manifests = workspace_manifests(ROOT)
    print(
        f"{TARGET}: OK ({len(manifests)} workspace manifests; "
        f"no rune*, plugged-in* or somewhere-desktop dependency; {MOBILE_FFI} excluded)"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
