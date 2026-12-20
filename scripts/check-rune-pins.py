#!/usr/bin/env python3
"""Verify every `fairly-certain/rune` git dependency in Cargo.toml uses the canonical Rune URL
and one exact 40-char revision, that Cargo.lock resolved exactly that revision, that no obsolete
Rune `[patch.crates-io]` overrides remain, and that baseline performance guards hold
(`opt-level >= 2` for dev dependencies, `lto = "thin"` for release, and no unannotated
`.set_observer(` calls in non-test Rust code).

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
RUNE_URL = "https://github.com/fairly-certain/rune.git"
RUNE_PATHS = ("/fairly-certain/rune", "/anomalyco/rune")
# `fairly-certain/rune` uses native `rune-gpu`/`rune-wayland`/`rune-mac`/`rune-text` and vendors
# AccessKit, so all legacy `[patch.crates-io]` overrides are obsolete and must not return.
OBSOLETE_PATCHES = (
    "wgpu-hal",
    "naga",
    "winit",
    "sctk-adwaita",
    "parley_engine",
    "accesskit_windows",
    "accesskit_atspi_common",
    "accesskit_macos",
)
SHA_RE = re.compile(r"^[0-9a-f]{40}$")
DEP_KEYS = ("dependencies", "dev-dependencies", "build-dependencies")
SET_OBSERVER_RE = re.compile(r"\.set_observer\s*\(")
ALLOW_GPU_TIMESTAMPS_MARKER = "allow-gpu-timestamps"
CFG_TEST_RE = re.compile(r"#\s*\[\s*cfg\s*\(\s*test\s*\)\s*\]")


def is_rune(url: object) -> bool:
    """True if `url` points at the current or legacy Rune repository in any spelling."""
    if not isinstance(url, str):
        return False
    parsed = urlparse(url.removeprefix("git+"))
    path = parsed.path.rstrip("/").removesuffix(".git").lower()
    return parsed.netloc.lower().endswith("github.com") and path in RUNE_PATHS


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


def check_patches(data: dict, errors: list[str]) -> None:
    patch = data.get("patch")
    if patch is None:
        return
    if not isinstance(patch, dict):
        errors.append("Cargo.toml [patch] must be a TOML table")
        return
    for registry in sorted(set(patch) - {"crates-io"}):
        errors.append(f"Cargo.toml has unexpected patch subtable [patch.{registry}]")
    table = patch.get("crates-io")
    if table is None:
        return
    if not isinstance(table, dict):
        errors.append("Cargo.toml [patch.crates-io] must be a TOML table")
        return
    for crate, spec in table.items():
        where = f"Cargo.toml [patch.crates-io].{crate}"
        if crate in OBSOLETE_PATCHES:
            errors.append(f"{where}: obsolete Rune patch (Rune no longer patches {crate})")
            continue
        if isinstance(spec, dict) and is_rune(spec.get("git")):
            errors.append(f"{where}: unexpected Rune patch")


def check_profiles(data: dict, errors: list[str]) -> None:
    profile = data.get("profile")
    if not isinstance(profile, dict):
        errors.append('Cargo.toml must define [profile.dev.package."*"] and [profile.release]')
        return

    dev_pkg_star = ((profile.get("dev") or {}).get("package") or {}).get("*")
    opt_level = dev_pkg_star.get("opt-level") if isinstance(dev_pkg_star, dict) else None
    if isinstance(opt_level, bool) or not isinstance(opt_level, int) or opt_level < 2:
        errors.append(
            f'Cargo.toml [profile.dev.package."*"].opt-level must be >= 2 (got {opt_level!r})'
        )

    release = profile.get("release")
    lto = release.get("lto") if isinstance(release, dict) else None
    if lto != "thin":
        errors.append(f'Cargo.toml [profile.release].lto must be "thin" (got {lto!r})')


def _strip_rust_comments_and_strings(line: str, in_block_comment: bool) -> tuple[str, bool, str]:
    """Return `(code_only, next_in_block_comment, comment_text)` for a single Rust source line."""
    code: list[str] = []
    comments: list[str] = []
    i = 0
    n = len(line)
    while i < n:
        if in_block_comment:
            end = line.find("*/", i)
            if end == -1:
                comments.append(line[i:])
                i = n
            else:
                comments.append(line[i:end])
                in_block_comment = False
                i = end + 2
            continue
        ch = line[i]
        nxt = line[i + 1] if i + 1 < n else ""
        if ch == "/" and nxt == "/":
            comments.append(line[i + 2 :])
            break
        if ch == "/" and nxt == "*":
            in_block_comment = True
            i += 2
            continue
        if ch == '"':
            i += 1
            while i < n:
                if line[i] == "\\":
                    i += 2
                    continue
                if line[i] == '"':
                    i += 1
                    break
                i += 1
            code.append('""')
            continue
        if ch == "'" and i + 2 < n and (line[i + 2] == "'" or (line[i + 1] == "\\" and i + 3 < n)):
            i += 1
            if i < n and line[i] == "\\":
                i += 2
            else:
                i += 1
            if i < n and line[i] == "'":
                i += 1
            code.append("''")
            continue
        code.append(ch)
        i += 1
    return "".join(code), in_block_comment, " ".join(comments)


def find_unannotated_set_observers(text: str, rel_path: str) -> list[str]:
    """Find `.set_observer(` calls outside `#[cfg(test)]` blocks unless explicitly annotated."""
    hits: list[str] = []
    lines = text.splitlines()
    in_block_comment = False
    brace_depth = 0
    test_depth: int | None = None
    pending_cfg_test = False
    prev_comment = ""

    for lineno, raw in enumerate(lines, start=1):
        code, in_block_comment, comment = _strip_rust_comments_and_strings(raw, in_block_comment)
        stripped = code.strip()
        if test_depth is None:
            if CFG_TEST_RE.search(stripped):
                pending_cfg_test = True
            if pending_cfg_test and stripped.endswith(";") and "{" not in stripped:
                pending_cfg_test = False
            elif pending_cfg_test and "{" in stripped:
                test_depth = brace_depth
                pending_cfg_test = False
            elif SET_OBSERVER_RE.search(code):
                annotated = (
                    ALLOW_GPU_TIMESTAMPS_MARKER in comment
                    or ALLOW_GPU_TIMESTAMPS_MARKER in prev_comment
                )
                if not annotated:
                    hits.append(
                        f"{rel_path}:{lineno}: direct `.set_observer(` in non-test code "
                        f"(use `.set_completion_observer(` or annotate with `{ALLOW_GPU_TIMESTAMPS_MARKER}`)"
                    )

        brace_depth += code.count("{") - code.count("}")
        if test_depth is not None and brace_depth <= test_depth:
            test_depth = None

        if comment or not stripped:
            prev_comment = comment if comment else prev_comment
        else:
            prev_comment = ""

    return hits


def check_observer_calls(root: pathlib.Path, errors: list[str]) -> int:
    src_dir = root / "src"
    if not src_dir.is_dir():
        return 0
    scanned = 0
    for path in sorted(src_dir.rglob("*.rs")):
        scanned += 1
        rel = path.relative_to(root).as_posix()
        errors.extend(find_unannotated_set_observers(path.read_text(encoding="utf-8"), rel))
    return scanned


def check_lock(want: str, errors: list[str]) -> int:
    lock = tomllib.loads(LOCKFILE.read_text(encoding="utf-8"))
    count = 0
    for pkg in lock.get("package", []):
        if not isinstance(pkg, dict):
            continue
        source = pkg.get("source")
        if not isinstance(source, str) or not source.startswith("git+") or not is_rune(source):
            continue
        count += 1
        name = pkg.get("name")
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
    return count


def self_test() -> int:
    errs: list[str] = []
    check_profiles(
        {"profile": {"dev": {"package": {"*": {"opt-level": 2}}}, "release": {"lto": "thin"}}},
        errs,
    )
    assert not errs, f"expected clean profiles, got {errs}"

    errs = []
    check_profiles(
        {"profile": {"dev": {"package": {"*": {"opt-level": 0}}}, "release": {"lto": "fat"}}},
        errs,
    )
    assert any("opt-level must be >= 2" in e for e in errs), errs
    assert any('lto must be "thin"' in e for e in errs), errs

    errs = []
    check_patches(
        {"patch": {"crates-io": {"wgpu-hal": {"git": RUNE_URL, "rev": "a" * 40}}}},
        errs,
    )
    assert any("obsolete Rune patch" in e for e in errs), errs

    assert not find_unannotated_set_observers(
        "fn f(s: &S) { s.set_completion_observer(cb); }\n", "src/a.rs"
    )
    assert not find_unannotated_set_observers(
        "fn f(s: &S) {\n  // allow-gpu-timestamps: GPU profiler\n  s.set_observer(cb);\n}\n",
        "src/a.rs",
    )
    assert not find_unannotated_set_observers(
        "#[cfg(test)]\nmod tests {\n  fn t(s: &S) { s.set_observer(cb); }\n}\n",
        "src/a.rs",
    )
    bad = find_unannotated_set_observers(
        "fn f(s: &S) {\n  s.set_observer(cb);\n}\n", "src/a.rs"
    )
    assert len(bad) == 1 and "src/a.rs:2:" in bad[0], bad

    assert is_rune("https://github.com/anomalyco/rune.git")
    assert is_rune("https://github.com/fairly-certain/rune.git")
    print("check-rune-pins: self-test ok")
    return 0


def main() -> int:
    if "--self-test" in sys.argv[1:]:
        return self_test()
    errors: list[str] = []
    revs: set[str] = set()
    data = tomllib.loads(MANIFEST.read_text(encoding="utf-8"))

    check_profiles(data, errors)

    deps = 0
    for section, crate, spec in iter_dep_specs(data):
        if isinstance(spec, dict) and is_rune(spec.get("git")):
            deps += 1
            check_spec(f"Cargo.toml [{section}].{crate}", spec, errors, revs)
    if deps == 0:
        errors.append("Cargo.toml has no fairly-certain/rune git dependencies")
    check_patches(data, errors)

    locked = 0
    if len(revs) > 1:
        errors.append(f"mismatched Rune revisions: {sorted(revs)}")
    elif len(revs) == 1:
        locked = check_lock(next(iter(revs)), errors)

    scanned = check_observer_calls(ROOT, errors)

    if errors:
        for err in sorted(set(errors)):
            print(f"check-rune-pins: {err}", file=sys.stderr)
        return 1
    rev = next(iter(revs))
    print(
        f"check-rune-pins: ok (rune @ {rev}; {deps} deps, {locked} locked packages; "
        f"profiles ok; observer guard ok ({scanned} Rust files scanned))"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
