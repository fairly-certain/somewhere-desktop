#!/usr/bin/env python3
"""Verify every `plugged-in*` and `plugged-in-desktop*` dependency in Cargo.toml and Cargo.lock
points to its canonical GitHub repository with one exact 40-char lowercase revision, and that
Cargo.lock resolves a SINGLE unified `plugged-in` revision across both direct dependencies and
transitive dependencies (such as `plugged-in-desktop-surface`)."""

from __future__ import annotations

import pathlib
import re
import sys
import tomllib
from urllib.parse import parse_qs, urlparse

ROOT = pathlib.Path(__file__).resolve().parent.parent
MANIFEST = ROOT / "Cargo.toml"
LOCKFILE = ROOT / "Cargo.lock"
MOBILE_MANIFEST = ROOT / "mobile" / "ffi" / "Cargo.toml"
REPOS = {
    "plugged-in": "https://github.com/fairly-certain/plugged-in.git",
    "plugged-in-desktop": "https://github.com/fairly-certain/plugged-in-desktop.git",
}
MOBILE_REPOS = {
    "plugged-in": "https://github.com/fairly-certain/plugged-in.git",
    "somewhere": "https://github.com/fairly-certain/somewhere.git",
}
SHA_RE = re.compile(r"^[0-9a-f]{40}$")
DEP_KEYS = ("dependencies", "dev-dependencies", "build-dependencies")


def expected_repo_for_crate(package_name: object) -> str | None:
    if not isinstance(package_name, str):
        return None
    if package_name == "plugged-in-desktop" or package_name.startswith("plugged-in-desktop-"):
        return "plugged-in-desktop"
    if package_name == "plugged-in" or package_name.startswith("plugged-in-"):
        return "plugged-in"
    if package_name in ("sw-client-core", "sw-client-remote", "sw-names"):
        return "somewhere"
    return None


def match_repo_url(url: object) -> str | None:
    if not isinstance(url, str):
        return None
    parsed = urlparse(url.removeprefix("git+"))
    if not parsed.netloc.lower().endswith("github.com"):
        return None
    path = parsed.path.rstrip("/").removesuffix(".git").lower()
    if path == "/fairly-certain/plugged-in":
        return "plugged-in"
    if path == "/fairly-certain/plugged-in-desktop":
        return "plugged-in-desktop"
    if path == "/fairly-certain/somewhere":
        return "somewhere"
    return None


def iter_dep_specs(data: dict) -> list[tuple[str, str, object]]:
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


def collect_manifest_pins(
    manifest_text: str,
    manifest_label: str,
    repos: dict[str, str],
) -> tuple[list[str], dict[str, str]]:
    errors: list[str] = []
    manifest_data = tomllib.loads(manifest_text)
    pins: dict[str, set[str]] = {name: set() for name in repos}

    for section, crate, spec in iter_dep_specs(manifest_data):
        package_name = spec.get("package", crate) if isinstance(spec, dict) else crate
        repo_by_name = expected_repo_for_crate(package_name)
        repo_by_url = match_repo_url(spec.get("git")) if isinstance(spec, dict) else None
        if repo_by_name not in repos and repo_by_url not in repos:
            continue
        where = f"{manifest_label} [{section}].{crate}"
        repo = repo_by_name if repo_by_name in repos else repo_by_url
        assert repo is not None
        if not isinstance(spec, dict):
            errors.append(
                f"{where} (package {package_name!r}): must be a git table pinned to {repos[repo]!r}"
            )
            continue
        if repo_by_name is not None and repo_by_url is not None and repo_by_name != repo_by_url:
            errors.append(
                f"{where} (package {package_name!r}): git URL {spec.get('git')!r} belongs to {repo_by_url}, expected {repos[repo_by_name]!r}"
            )
        if spec.get("git") != repos[repo]:
            errors.append(f"{where}: git URL {spec.get('git')!r} != canonical {repos[repo]!r}")
        for forbidden in ("branch", "tag", "path", "version"):
            if forbidden in spec:
                errors.append(f"{where}: must pin `git` + `rev`, not `{forbidden}`")
        rev = spec.get("rev")
        if not isinstance(rev, str) or not SHA_RE.fullmatch(rev):
            errors.append(f"{where}: rev {rev!r} is missing or not a 40-char lowercase SHA")
        else:
            pins[repo].add(rev)

    want: dict[str, str] = {}
    for repo, revs in pins.items():
        if not revs:
            errors.append(f"{manifest_label} has no {repo} git dependencies")
        elif len(revs) > 1:
            errors.append(f"{manifest_label} has mismatched {repo} revisions: {sorted(revs)}")
        else:
            want[repo] = next(iter(revs))
    return errors, want


def verify_mobile_ffi_pins(
    root_manifest_text: str,
    mobile_manifest_text: str,
) -> tuple[list[str], dict[str, str]]:
    root_errors, root_pins = collect_manifest_pins(root_manifest_text, "Cargo.toml", MOBILE_REPOS)
    mobile_errors, mobile_pins = collect_manifest_pins(
        mobile_manifest_text, "mobile/ffi/Cargo.toml", MOBILE_REPOS
    )
    errors = root_errors + mobile_errors
    for repo in MOBILE_REPOS:
        if repo in root_pins and repo in mobile_pins and root_pins[repo] != mobile_pins[repo]:
            errors.append(
                f"mobile/ffi/Cargo.toml {repo} rev {mobile_pins[repo]} != root Cargo.toml rev {root_pins[repo]}"
            )
    return sorted(set(errors)), mobile_pins


def verify_toml_texts(
    manifest_text: str, lock_text: str
) -> tuple[list[str], dict[str, str], dict[str, int]]:
    errors, want = collect_manifest_pins(manifest_text, "Cargo.toml", REPOS)

    lock_data = tomllib.loads(lock_text)
    locked_counts: dict[str, int] = {name: 0 for name in REPOS}
    lock_revs: dict[str, set[str]] = {name: set() for name in REPOS}
    for pkg in lock_data.get("package", []):
        if not isinstance(pkg, dict):
            continue
        name = pkg.get("name", "<unknown>")
        source = pkg.get("source")
        repo_by_name = expected_repo_for_crate(name)
        repo_by_url = (
            match_repo_url(source)
            if isinstance(source, str) and source.startswith("git+")
            else None
        )
        if repo_by_name not in REPOS and repo_by_url not in REPOS:
            continue
        repo = repo_by_name if repo_by_name in REPOS else repo_by_url
        assert repo is not None
        if not isinstance(source, str) or not source.startswith("git+"):
            errors.append(
                f"Cargo.lock {name}: source {source!r} is missing or not a git dependency for {REPOS[repo]!r}"
            )
            continue
        locked_counts[repo] += 1
        parsed = urlparse(source.removeprefix("git+"))
        base = f"{parsed.scheme}://{parsed.netloc}{parsed.path}"
        if base != REPOS[repo]:
            errors.append(f"Cargo.lock {name}: source URL {base!r} != canonical {REPOS[repo]!r}")
        rev_param = parse_qs(parsed.query).get("rev", [None])[0]
        resolved = parsed.fragment
        if not isinstance(resolved, str) or not SHA_RE.fullmatch(resolved):
            errors.append(
                f"Cargo.lock {name} ({repo}): resolved fragment {resolved!r} is not a 40-char lowercase SHA"
            )
        else:
            lock_revs[repo].add(resolved)
        if repo in want:
            expected = want[repo]
            if rev_param != expected or resolved != expected:
                errors.append(
                    f"Cargo.lock {name} ({repo}): source rev={rev_param!r}#{resolved!r} != manifest pin {expected}"
                )

    for repo in REPOS:
        if locked_counts[repo] == 0:
            errors.append(f"Cargo.lock resolves no {repo} git packages")
        if len(lock_revs[repo]) > 1:
            errors.append(
                f"Cargo.lock resolves multiple {repo} revisions (split-graph drift): {sorted(lock_revs[repo])}"
            )

    return sorted(set(errors)), want, locked_counts


def self_test() -> int:
    sha_a = "a" * 40
    sha_b = "b" * 40
    sha_d = "d" * 40
    good_manifest = f"""
[dependencies]
plugged-in-media = {{ git = "https://github.com/fairly-certain/plugged-in.git", rev = "{sha_a}" }}
plugged-in-desktop-surface = {{ git = "https://github.com/fairly-certain/plugged-in-desktop.git", rev = "{sha_d}" }}
"""
    good_lock = f"""
[[package]]
name = "plugged-in-media"
source = "git+https://github.com/fairly-certain/plugged-in.git?rev={sha_a}#{sha_a}"
[[package]]
name = "plugged-in-desktop-surface"
source = "git+https://github.com/fairly-certain/plugged-in-desktop.git?rev={sha_d}#{sha_d}"
"""
    errs, _, _ = verify_toml_texts(good_manifest, good_lock)
    assert not errs, f"expected clean check, got {errs}"

    # Split-graph drift across direct + transitive plugged-in dependencies.
    split_lock = good_lock + f"""
[[package]]
name = "plugged-in-wgpu"
source = "git+https://github.com/fairly-certain/plugged-in.git?rev={sha_b}#{sha_b}"
"""
    errs_split, _, _ = verify_toml_texts(good_manifest, split_lock)
    assert any(
        "split-graph drift" in e for e in errs_split
    ), f"expected split-graph error, got {errs_split}"

    # Truncated fragment in Cargo.lock must be rejected (no prefix matching).
    trunc_lock = good_lock.replace(f"#{sha_a}", f"#{sha_a[:8]}")
    errs_trunc, _, _ = verify_toml_texts(good_manifest, trunc_lock)
    assert any(
        "40-char lowercase SHA" in e for e in errs_trunc
    ) and any(
        "!= manifest pin" in e for e in errs_trunc
    ), f"expected truncated-fragment error, got {errs_trunc}"

    # Forked URL or path override for a plugged-in-* crate (including aliased package) must fail.
    fork_manifest = good_manifest + f"""
plugged-in-core = {{ git = "https://github.com/evil/plugged-in.git", rev = "{sha_a}" }}
my-session = {{ package = "plugged-in-session", path = "../plugged-in/crates/plugged-in-session" }}
"""
    errs_fork, _, _ = verify_toml_texts(fork_manifest, good_lock)
    assert any("plugged-in-core" in e and "!= canonical" in e for e in errs_fork), (
        f"expected fork URL error, got {errs_fork}"
    )
    assert any("my-session" in e and "not `path`" in e for e in errs_fork), (
        f"expected aliased path error, got {errs_fork}"
    )

    # Path or forked source in Cargo.lock for a plugged-in-* crate must fail.
    path_lock = good_lock + """
[[package]]
name = "plugged-in-session"
"""
    errs_path_lock, _, _ = verify_toml_texts(good_manifest, path_lock)
    assert any(
        "Cargo.lock plugged-in-session" in e and "not a git dependency" in e
        for e in errs_path_lock
    ), f"expected path lockfile error, got {errs_path_lock}"

    # Mobile FFI pin parity with root Cargo.toml (plugged-in + somewhere).
    sha_s = "e" * 40
    sha_s2 = "f" * 40
    root_with_sw = good_manifest + f"""
sw-client-core = {{ git = "https://github.com/fairly-certain/somewhere.git", rev = "{sha_s}" }}
"""
    good_mobile = f"""
[dependencies]
sw-client-core = {{ git = "https://github.com/fairly-certain/somewhere.git", rev = "{sha_s}" }}
sw-client-remote = {{ git = "https://github.com/fairly-certain/somewhere.git", rev = "{sha_s}" }}
plugged-in-ffi = {{ git = "https://github.com/fairly-certain/plugged-in.git", rev = "{sha_a}" }}
"""
    errs_mob, _ = verify_mobile_ffi_pins(root_with_sw, good_mobile)
    assert not errs_mob, f"expected clean mobile pin parity, got {errs_mob}"

    errs_mob_pi, _ = verify_mobile_ffi_pins(root_with_sw, good_mobile.replace(sha_a, sha_b))
    assert any(
        "plugged-in rev" in e and "!= root Cargo.toml rev" in e for e in errs_mob_pi
    ), f"expected mobile plugged-in mismatch error, got {errs_mob_pi}"

    errs_mob_sw, _ = verify_mobile_ffi_pins(root_with_sw, good_mobile.replace(sha_s, sha_s2, 1))
    assert any(
        "mismatched somewhere revisions" in e or "!= root Cargo.toml rev" in e for e in errs_mob_sw
    ), f"expected mobile somewhere mismatch error, got {errs_mob_sw}"

    errs_mob_sw_all, _ = verify_mobile_ffi_pins(root_with_sw, good_mobile.replace(sha_s, sha_s2))
    assert any(
        "somewhere rev" in e and "!= root Cargo.toml rev" in e for e in errs_mob_sw_all
    ), f"expected mobile somewhere drift error, got {errs_mob_sw_all}"

    errs_mob_path, _ = verify_mobile_ffi_pins(
        root_with_sw,
        good_mobile.replace(
            f'{{ git = "https://github.com/fairly-certain/plugged-in.git", rev = "{sha_a}" }}',
            '{ path = "../plugged-in/crates/plugged-in-ffi" }',
        ),
    )
    assert any("not `path`" in e for e in errs_mob_path), (
        f"expected mobile path override error, got {errs_mob_path}"
    )

    errs_mob_missing, _ = verify_mobile_ffi_pins(
        root_with_sw,
        f"""
[dependencies]
sw-client-core = {{ git = "https://github.com/fairly-certain/somewhere.git", rev = "{sha_s}" }}
""",
    )
    assert any("no plugged-in git dependencies" in e for e in errs_mob_missing), (
        f"expected missing mobile plugged-in error, got {errs_mob_missing}"
    )

    print("check-plugged-in-pins: self-test ok")
    return 0


def main() -> int:
    if "--self-test" in sys.argv[1:]:
        return self_test()
    manifest_text = MANIFEST.read_text(encoding="utf-8")
    errors, want, locked = verify_toml_texts(
        manifest_text,
        LOCKFILE.read_text(encoding="utf-8"),
    )
    mobile_errors, mobile_want = verify_mobile_ffi_pins(
        manifest_text,
        MOBILE_MANIFEST.read_text(encoding="utf-8"),
    )
    errors = sorted(set(errors + mobile_errors))
    if errors:
        for err in errors:
            print(f"check-plugged-in-pins: {err}", file=sys.stderr)
        return 1
    parts = [f"{repo} @ {want[repo]} ({locked[repo]} locked)" for repo in REPOS]
    parts.append(
        f"mobile/ffi matches (plugged-in @ {mobile_want['plugged-in'][:8]}, somewhere @ {mobile_want['somewhere'][:8]})"
    )
    print(f"check-plugged-in-pins: ok ({'; '.join(parts)})")
    return 0


if __name__ == "__main__":
    sys.exit(main())
