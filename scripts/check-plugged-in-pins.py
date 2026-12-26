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
MOBILE_LOCKFILE = ROOT / "mobile" / "ffi" / "Cargo.lock"
REPOS = {
    "plugged-in": "https://github.com/fairly-certain/plugged-in.git",
    "plugged-in-desktop": "https://github.com/fairly-certain/plugged-in-desktop.git",
}
TRANSITIVE_LOCK_REPOS = {
    "io-fabric": "https://github.com/fairly-certain/io-fabric.git",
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
    if package_name == "io-fabric" or package_name.startswith("io-fabric-"):
        return "io-fabric"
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
    if path == "/fairly-certain/io-fabric":
        return "io-fabric"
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


def parse_strict_rev_query(query: str) -> str | None:
    params = parse_qs(query, keep_blank_values=True)
    if set(params) != {"rev"} or len(params["rev"]) != 1:
        return None
    return params["rev"][0]


def verify_lockfile_repos(
    lock_text: str,
    lock_label: str,
    want: dict[str, str],
    required_repos: dict[str, str],
    transitive_repos: dict[str, str],
) -> tuple[list[str], dict[str, str], dict[str, int]]:
    errors: list[str] = []
    lock_data = tomllib.loads(lock_text)
    all_lock_repos = {**required_repos, **transitive_repos}
    locked_counts: dict[str, int] = {name: 0 for name in all_lock_repos}
    lock_revs: dict[str, set[str]] = {name: set() for name in all_lock_repos}
    resolved_revs = dict(want)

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
        if repo_by_name not in all_lock_repos and repo_by_url not in all_lock_repos:
            continue
        repo = repo_by_name if repo_by_name in all_lock_repos else repo_by_url
        assert repo is not None
        if not isinstance(source, str) or not source.startswith("git+"):
            errors.append(
                f"{lock_label} {name}: source {source!r} is missing or not a git dependency for {all_lock_repos[repo]!r}"
            )
            continue
        locked_counts[repo] += 1
        parsed = urlparse(source.removeprefix("git+"))
        base = f"{parsed.scheme}://{parsed.netloc}{parsed.path}"
        if base != all_lock_repos[repo]:
            errors.append(
                f"{lock_label} {name}: source URL {base!r} != canonical {all_lock_repos[repo]!r}"
            )
        rev_param = parse_strict_rev_query(parsed.query)
        resolved = parsed.fragment
        if not isinstance(resolved, str) or not SHA_RE.fullmatch(resolved):
            errors.append(
                f"{lock_label} {name} ({repo}): resolved fragment {resolved!r} is not a 40-char lowercase SHA"
            )
        else:
            lock_revs[repo].add(resolved)
        if repo in resolved_revs:
            expected = resolved_revs[repo]
            if rev_param != expected or resolved != expected:
                errors.append(
                    f"{lock_label} {name} ({repo}): source rev={rev_param!r}#{resolved!r} != manifest pin {expected}"
                )
        elif (
            not isinstance(rev_param, str)
            or not SHA_RE.fullmatch(rev_param)
            or rev_param != resolved
        ):
            errors.append(
                f"{lock_label} {name} ({repo}): transitive source rev={rev_param!r}#{resolved!r} must pin an exact 40-char lowercase SHA"
            )

    for repo in required_repos:
        if locked_counts[repo] == 0:
            errors.append(f"{lock_label} resolves no {repo} git packages")
    for repo in all_lock_repos:
        if len(lock_revs[repo]) > 1:
            errors.append(
                f"{lock_label} resolves multiple {repo} revisions (split-graph drift): {sorted(lock_revs[repo])}"
            )
        elif repo in transitive_repos and len(lock_revs[repo]) == 1:
            resolved_revs[repo] = next(iter(lock_revs[repo]))

    return sorted(set(errors)), resolved_revs, locked_counts


def verify_toml_texts(
    manifest_text: str, lock_text: str
) -> tuple[list[str], dict[str, str], dict[str, int]]:
    errors, want = collect_manifest_pins(manifest_text, "Cargo.toml", REPOS)
    lock_errors, resolved, locked_counts = verify_lockfile_repos(
        lock_text, "Cargo.lock", want, REPOS, TRANSITIVE_LOCK_REPOS
    )
    return sorted(set(errors + lock_errors)), resolved, locked_counts


def verify_mobile_ffi_lockfile(
    mobile_lock_text: str,
    mobile_pins: dict[str, str],
    root_want: dict[str, str],
) -> list[str]:
    errors, mobile_resolved, _ = verify_lockfile_repos(
        mobile_lock_text,
        "mobile/ffi/Cargo.lock",
        mobile_pins,
        MOBILE_REPOS,
        TRANSITIVE_LOCK_REPOS,
    )
    for repo in TRANSITIVE_LOCK_REPOS:
        if (
            repo in root_want
            and repo in mobile_resolved
            and mobile_resolved[repo] != root_want[repo]
        ):
            errors.append(
                f"mobile/ffi/Cargo.lock {repo} rev {mobile_resolved[repo]} != root Cargo.lock rev {root_want[repo]}"
            )
    return sorted(set(errors))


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

    # Split-graph drift across transitive io-fabric crates (plugged-in vs plugged-in-desktop).
    sha_io1 = "1" * 40
    sha_io2 = "2" * 40
    io_lock_ok = good_lock + f"""
[[package]]
name = "io-fabric-audio"
source = "git+https://github.com/fairly-certain/io-fabric.git?rev={sha_io1}#{sha_io1}"
[[package]]
name = "io-fabric-client"
source = "git+https://github.com/fairly-certain/io-fabric.git?rev={sha_io1}#{sha_io1}"
"""
    errs_io_ok, want_io_ok, locked_io_ok = verify_toml_texts(good_manifest, io_lock_ok)
    assert not errs_io_ok, f"expected unified io-fabric lock to pass, got {errs_io_ok}"
    assert want_io_ok.get("io-fabric") == sha_io1 and locked_io_ok["io-fabric"] == 2

    io_lock_split = io_lock_ok + f"""
[[package]]
name = "io-fabric-protocol"
source = "git+https://github.com/fairly-certain/io-fabric.git?rev={sha_io2}#{sha_io2}"
"""
    errs_io_split, _, _ = verify_toml_texts(good_manifest, io_lock_split)
    assert any(
        "multiple io-fabric revisions (split-graph drift)" in e for e in errs_io_split
    ), f"expected io-fabric split-graph error, got {errs_io_split}"

    io_lock_branch = good_lock + f"""
[[package]]
name = "io-fabric-audio"
source = "git+https://github.com/fairly-certain/io-fabric.git?branch=main#{sha_io1}"
"""
    errs_io_branch, _, _ = verify_toml_texts(good_manifest, io_lock_branch)
    assert any(
        "must pin an exact 40-char lowercase SHA" in e for e in errs_io_branch
    ), f"expected io-fabric branch error, got {errs_io_branch}"

    io_lock_fork = good_lock + f"""
[[package]]
name = "io-fabric-audio"
source = "git+https://github.com/evil/io-fabric.git?rev={sha_io1}#{sha_io1}"
"""
    errs_io_fork, _, _ = verify_toml_texts(good_manifest, io_lock_fork)
    assert any("!= canonical" in e for e in errs_io_fork), (
        f"expected io-fabric fork error, got {errs_io_fork}"
    )

    mob_lock_mismatch = f"""
[[package]]
name = "sw-client-core"
source = "git+https://github.com/fairly-certain/somewhere.git?rev={sha_s}#{sha_s}"
[[package]]
name = "plugged-in-ffi"
source = "git+https://github.com/fairly-certain/plugged-in.git?rev={sha_a}#{sha_a}"
[[package]]
name = "io-fabric-audio"
source = "git+https://github.com/fairly-certain/io-fabric.git?rev={sha_io2}#{sha_io2}"
"""
    errs_mob_lock = verify_mobile_ffi_lockfile(
        mob_lock_mismatch,
        {"plugged-in": sha_a, "somewhere": sha_s},
        {"io-fabric": sha_io1},
    )
    assert any(
        "mobile/ffi/Cargo.lock io-fabric rev" in e and "!= root Cargo.lock rev" in e
        for e in errs_mob_lock
    ), f"expected mobile lockfile io-fabric drift error, got {errs_mob_lock}"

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
    mobile_lock_errors = (
        verify_mobile_ffi_lockfile(
            MOBILE_LOCKFILE.read_text(encoding="utf-8"),
            mobile_want,
            want,
        )
        if MOBILE_LOCKFILE.is_file()
        else ["mobile/ffi/Cargo.lock is missing"]
    )
    errors = sorted(set(errors + mobile_errors + mobile_lock_errors))
    if errors:
        for err in errors:
            print(f"check-plugged-in-pins: {err}", file=sys.stderr)
        return 1
    parts = [f"{repo} @ {want[repo]} ({locked[repo]} locked)" for repo in REPOS]
    for repo in TRANSITIVE_LOCK_REPOS:
        if repo in want:
            parts.append(f"{repo} @ {want[repo]} ({locked[repo]} locked)")
    parts.append(
        f"mobile/ffi matches (plugged-in @ {mobile_want['plugged-in'][:8]}, somewhere @ {mobile_want['somewhere'][:8]})"
    )
    print(f"check-plugged-in-pins: ok ({'; '.join(parts)})")
    return 0


if __name__ == "__main__":
    sys.exit(main())
