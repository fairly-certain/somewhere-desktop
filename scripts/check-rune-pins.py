#!/usr/bin/env python3
"""Verify every `anomalyco/rune` git dependency and `[patch.crates-io]` entry in Cargo.toml uses
the canonical Rune URL and one exact 40-char revision, that Cargo.lock resolved exactly that
revision, and that `[patch.crates-io]` carries exactly the Rune patches Rune needs.

Parses Cargo.toml and Cargo.lock as real TOML (stdlib `tomllib`), so inline tables, multi-line
tables and `[patch.crates-io.<crate>]` subtables are all covered."""

from __future__ import annotations

import pathlib
import re
import sys
import tomllib
from urllib.parse import parse_qs, urlparse

ROOT = pathlib.Path(__file__).resolve().parent.parent
MANIFEST = ROOT / "Cargo.toml"
LOCKFILE = ROOT / "Cargo.lock"
RUNE_URL = "https://github.com/anomalyco/rune.git"
# Crates Rune's workspace patches upstream; the app must patch them from the same Rune rev so they
# unify with `plugged-in-desktop-surface`. Rune vendors AccessKit as internal `rune-accesskit-*`
# path crates since 1f013266, so the old `accesskit_*` patches are obsolete and must not return.
REQUIRED_PATCHES = ("wgpu-hal", "naga", "winit", "sctk-adwaita", "parley_engine")
OBSOLETE_PATCHES = ("accesskit_windows", "accesskit_atspi_common", "accesskit_macos")
SHA_RE = re.compile(r"^[0-9a-f]{40}$")
DEP_KEYS = ("dependencies", "dev-dependencies", "build-dependencies")


def is_rune(url: object) -> bool:
    """True if `url` points at the Rune repository in any spelling (canonical or not)."""
    if not isinstance(url, str):
        return False
    parsed = urlparse(url.removeprefix("git+"))
    path = parsed.path.rstrip("/").removesuffix(".git").lower()
    return parsed.netloc.lower().endswith("github.com") and path == "/anomalyco/rune"


def iter_dep_specs(data: dict) -> list[tuple[str, str, object]]:
    """Return `(section, crate, spec)` for every dependency table entry (not patches)."""
    out: list[tuple[str, str, object]] = []

    def collect(section: str, table: object) -> None:
        if isinstance(table, dict):
            out.extend((section, crate, spec) for crate, spec in table.items())

    for key in DEP_KEYS:
        collect(key, data.get(key))
    workspace = data.get("workspace")
    if isinstance(workspace, dict):
        collect("workspace.dependencies", workspace.get("dependencies"))
    targets = data.get("target")
    if isinstance(targets, dict):
        for cfg, table in targets.items():
            if isinstance(table, dict):
                for key in DEP_KEYS:
                    collect(f"target.{cfg}.{key}", table.get(key))
    return out


def check_spec(where: str, spec: dict, errors: list[str], revs: set[str]) -> None:
    url = spec.get("git")
    if url != RUNE_URL:
        errors.append(f"{where}: git URL {url!r} != canonical {RUNE_URL!r}")
    for forbidden in ("branch", "tag", "path"):
        if forbidden in spec:
            errors.append(f"{where}: must pin `rev`, not `{forbidden}`")
    rev = spec.get("rev")
    if not isinstance(rev, str) or not SHA_RE.fullmatch(rev):
        errors.append(f"{where}: rev {rev!r} is missing or not a 40-char lowercase SHA")
    else:
        revs.add(rev)


def check_patches(data: dict, errors: list[str], revs: set[str]) -> None:
    patch = data.get("patch")
    if patch is None:
        errors.append("Cargo.toml has no [patch] table")
        return
    if not isinstance(patch, dict):
        errors.append("Cargo.toml [patch] must be a TOML table")
        return
    for registry in sorted(set(patch) - {"crates-io"}):
        errors.append(f"Cargo.toml has unexpected patch subtable [patch.{registry}]")
    table = patch.get("crates-io")
    if not isinstance(table, dict):
        errors.append("Cargo.toml [patch.crates-io] must be a TOML table")
        return
    for crate, spec in table.items():
        where = f"Cargo.toml [patch.crates-io].{crate}"
        if crate in OBSOLETE_PATCHES:
            errors.append(f"{where}: obsolete Rune patch (Rune vendors rune-accesskit-*)")
            continue
        if crate not in REQUIRED_PATCHES:
            errors.append(f"{where}: unexpected patch (only {', '.join(REQUIRED_PATCHES)})")
            continue
        if not isinstance(spec, dict):
            errors.append(f"{where}: must be a table with git + rev")
            continue
        unknown = sorted(set(spec) - {"git", "rev"})
        if unknown:
            errors.append(f"{where}: unexpected keys {unknown}")
        check_spec(where, spec, errors, revs)
    for crate in REQUIRED_PATCHES:
        if crate not in table:
            errors.append(f"Cargo.toml [patch.crates-io] is missing required Rune patch {crate!r}")


def check_lock(want: str, errors: list[str]) -> int:
    lock = tomllib.loads(LOCKFILE.read_text(encoding="utf-8"))
    count = 0
    seen_names: set[str] = set()
    for pkg in lock.get("package", []):
        if not isinstance(pkg, dict):
            continue
        source = pkg.get("source")
        if not isinstance(source, str) or not source.startswith("git+") or not is_rune(source):
            continue
        count += 1
        name = pkg.get("name")
        if isinstance(name, str):
            seen_names.add(name)
        if name in OBSOLETE_PATCHES:
            errors.append(f"Cargo.lock still resolves obsolete Rune patch {name!r}")
        parsed = urlparse(source.removeprefix("git+"))
        base = f"{parsed.scheme}://{parsed.netloc}{parsed.path}"
        if base != RUNE_URL:
            errors.append(f"Cargo.lock {name}: source URL {base!r} != canonical {RUNE_URL!r}")
        rev_param = parse_qs(parsed.query).get("rev", [None])[0]
        resolved = parsed.fragment
        if rev_param != want or resolved != want:
            errors.append(f"Cargo.lock {name}: source rev={rev_param!r}#{resolved!r} != pin {want}")
    if count == 0:
        errors.append("Cargo.lock resolves no Rune git packages")
    for crate in REQUIRED_PATCHES:
        if crate not in seen_names:
            errors.append(f"Cargo.lock does not resolve required Rune patch {crate!r} from Rune")
    return count


def main() -> int:
    errors: list[str] = []
    revs: set[str] = set()
    data = tomllib.loads(MANIFEST.read_text(encoding="utf-8"))

    deps = 0
    for section, crate, spec in iter_dep_specs(data):
        if isinstance(spec, dict) and is_rune(spec.get("git")):
            deps += 1
            check_spec(f"Cargo.toml [{section}].{crate}", spec, errors, revs)
    if deps == 0:
        errors.append("Cargo.toml has no anomalyco/rune git dependencies")
    check_patches(data, errors, revs)

    locked = 0
    if len(revs) > 1:
        errors.append(f"mismatched Rune revisions: {sorted(revs)}")
    elif len(revs) == 1:
        locked = check_lock(next(iter(revs)), errors)

    if errors:
        for err in sorted(set(errors)):
            print(f"check-rune-pins: {err}", file=sys.stderr)
        return 1
    rev = next(iter(revs))
    print(
        f"check-rune-pins: ok (rune @ {rev}; {deps} deps, patches {', '.join(REQUIRED_PATCHES)}; "
        f"{locked} locked packages)"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
