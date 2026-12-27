#!/usr/bin/env python3
"""Emit the `somewhere-desktop` release catalogue entry for a GitHub Release.

Reads `somewhere-desktop-<version>-<target>[.<ext>]` artifacts (and `<artifact>.sig`
companions) from --dist, and writes `clients-somewhere-desktop.json` shaped like
`sw_client_core::updates::UpdateClientCatalogEntry`:

    {"version", "archive", "archive_sha256", "min_daemon_api", "notes_url",
     "rollout_percent", "required", "targets": {"<target>": {"url", "sha256", "size",
     "sig_url", "sig_sha256"}}}

plus a `SHA256SUMS` file. Every URL is strict https:// and every digest 64 lowercase hex, the
same rules the daemon and the desktop re-check.
"""

from __future__ import annotations

import argparse
import hashlib
import ipaddress
import json
import os
import pathlib
import re
import stat
import sys
import tempfile
import unicodedata

TARGETS = ("macos-arm64", "macos-x64", "linux-x64", "linux-arm64", "windows-x64")
CHANNELS = ("stable", "beta", "canary")
PRIMARY = "linux-x64"
SHA_RE = re.compile(r"^[0-9a-f]{64}$")
VERSION_RE = re.compile(
    r"^v?(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(-[0-9A-Za-z]+(\.[0-9A-Za-z]+)*)?$"
)
REPO_PART_RE = re.compile(r"^[A-Za-z0-9._-]+$")
TAG_RE = re.compile(r"^[A-Za-z0-9._-]+$")
# `min_daemon_api` and `seat_wire_protocol` must fit signed 32-bit int (Go SuiteComponentRelease).
I32_MAX = (1 << 31) - 1


def is_valid_https_url(url: str) -> bool:
    """Strictly match somewhere/clients/core/src/updates/catalog.rs::is_https_url."""
    if not url.startswith("https://"):
        return False
    if any(ch.isspace() or unicodedata.category(ch) == "Cc" or ch == "\\" for ch in url):
        return False
    rest = url[len("https://") :]
    authority = rest.split("/", 1)[0].split("?", 1)[0].split("#", 1)[0]
    if "@" in authority:
        return False
    if authority.startswith("["):
        literal = authority[1:]
        if "]" not in literal:
            return False
        inside, after = literal.split("]", 1)
        if "%" in inside:
            return False
        try:
            ipaddress.IPv6Address(inside)
        except ValueError:
            return False
        if after == "":
            port: str | None = None
        elif after.startswith(":"):
            port = after[1:]
        else:
            return False
        host = inside
    else:
        if ":" in authority:
            host, port = authority.rsplit(":", 1)
        else:
            host, port = authority, None
        if ":" in host:
            return False
    if port is not None and not (
        1 <= len(port) <= 5
        and all("0" <= ch <= "9" for ch in port)
        and 1 <= int(port) <= 65535
    ):
        return False
    if authority.startswith("["):
        return True
    if not host:
        return False
    for label in host.split("."):
        if (
            not 1 <= len(label) <= 63
            or label.startswith("-")
            or label.endswith("-")
            or not all(ch.isascii() and (ch.isalnum() or ch == "-") for ch in label)
        ):
            return False
    return True


def validate_https_url(url: str, label: str) -> str | None:
    if not is_valid_https_url(url):
        return (
            f"{label} must be a valid https:// URL without userinfo, backslashes, "
            "whitespace, or control characters"
        )
    return None


def paths_conflict(a: pathlib.Path, b: pathlib.Path) -> bool:
    a_parts = tuple(p.casefold() for p in a.parts)
    b_parts = tuple(p.casefold() for p in b.parts)
    if a_parts == b_parts:
        return True
    # Reject nested file/directory overlap (e.g. `catalog.json` and `catalog.json/suite.json`).
    shorter, longer = (a_parts, b_parts) if len(a_parts) < len(b_parts) else (b_parts, a_parts)
    return longer[: len(shorter)] == shorter


def validate_repo(repo: str) -> str | None:
    parts = repo.split("/")
    if len(parts) != 2:
        return f"--repo must be owner/name, got {repo!r}"
    for part in parts:
        if not part or part in (".", "..") or not REPO_PART_RE.fullmatch(part):
            return f"--repo must be owner/name without '.' or '..', got {repo!r}"
    return None


def validate_tag(tag: str) -> str | None:
    if not tag or tag in (".", "..") or ".." in tag or not TAG_RE.fullmatch(tag):
        return f"--tag must be a valid tag without '/', '..', or whitespace, got {tag!r}"
    return None


def read_regular_file_digest_and_size(path: pathlib.Path) -> tuple[str, int]:
    flags = os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0)
    fd = os.open(path, flags)
    try:
        st = os.fstat(fd)
        if not stat.S_ISREG(st.st_mode):
            raise ValueError(f"{path} is not a regular file")
        digest = hashlib.sha256()
        with os.fdopen(fd, "rb", closefd=False) as handle:
            for chunk in iter(lambda: handle.read(1024 * 1024), b""):
                digest.update(chunk)
        return digest.hexdigest(), st.st_size
    finally:
        os.close(fd)


def canonical_output_path(path: pathlib.Path, label: str) -> pathlib.Path:
    if path.name in ("", ".", ".."):
        raise ValueError(f"{label} must name a file, got {path!r}")
    parent = path.parent.resolve(strict=False)
    dest = parent / path.name
    try:
        st = os.lstat(dest)
    except FileNotFoundError:
        return dest
    if stat.S_ISLNK(st.st_mode):
        raise ValueError(f"{label} refuses symlink destination {path}")
    if not stat.S_ISREG(st.st_mode):
        raise ValueError(f"{label} must not target a non-regular file {path}")
    return dest


def write_atomic(dest: pathlib.Path, payload: bytes) -> None:
    dest.parent.mkdir(parents=True, exist_ok=True)
    fd, tmp_name = tempfile.mkstemp(prefix=f".{dest.name}.", suffix=".tmp", dir=dest.parent)
    tmp_path = pathlib.Path(tmp_name)
    try:
        os.fchmod(fd, 0o644)
        with os.fdopen(fd, "wb", closefd=True) as handle:
            fd = -1
            handle.write(payload)
            handle.flush()
            os.fsync(handle.fileno())
        os.replace(tmp_path, dest)
    except BaseException:
        if fd != -1:
            os.close(fd)
        try:
            tmp_path.unlink(missing_ok=True)
        except OSError:
            pass
        raise


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--dist", required=True, type=pathlib.Path)
    parser.add_argument("--version", required=True)
    parser.add_argument("--repo", required=True, help="owner/name for release download URLs")
    parser.add_argument("--tag", required=True)
    parser.add_argument("--notes-url", default="")
    parser.add_argument("--channel", default="stable", help="stable | beta | canary")
    parser.add_argument("--min-daemon-api", type=int, default=None)
    parser.add_argument("--seat-wire-protocol", type=int, default=None)
    parser.add_argument("--rollout-percent", type=int, default=100)
    parser.add_argument("--required", action="store_true")
    parser.add_argument("--out", required=True, type=pathlib.Path)
    parser.add_argument("--suite-entry-out", default=None, type=pathlib.Path)
    args = parser.parse_args()

    if not VERSION_RE.fullmatch(args.version):
        print(f"release-catalog: {args.version!r} is not a release version", file=sys.stderr)
        return 1
    version = args.version[1:] if args.version.startswith("v") else args.version
    if err := validate_repo(args.repo):
        print(f"release-catalog: {err}", file=sys.stderr)
        return 1
    if err := validate_tag(args.tag):
        print(f"release-catalog: {err}", file=sys.stderr)
        return 1
    if args.channel not in CHANNELS:
        print(
            f"release-catalog: --channel must be one of {', '.join(CHANNELS)}, got {args.channel!r}",
            file=sys.stderr,
        )
        return 1
    if not 0 <= args.rollout_percent <= 100:
        print(
            f"release-catalog: --rollout-percent must be 0-100, got {args.rollout_percent}",
            file=sys.stderr,
        )
        return 1
    if args.min_daemon_api is not None and not 0 <= args.min_daemon_api <= I32_MAX:
        print(
            f"release-catalog: --min-daemon-api must be 0-{I32_MAX}, got {args.min_daemon_api}",
            file=sys.stderr,
        )
        return 1
    if args.seat_wire_protocol is not None and not 0 <= args.seat_wire_protocol <= I32_MAX:
        print(
            f"release-catalog: --seat-wire-protocol must be 0-{I32_MAX}, got {args.seat_wire_protocol}",
            file=sys.stderr,
        )
        return 1
    if args.notes_url:
        if err := validate_https_url(args.notes_url, "--notes-url"):
            print(f"release-catalog: {err}", file=sys.stderr)
            return 1

    base = f"https://github.com/{args.repo}/releases/download/{args.tag}"
    if err := validate_https_url(base, "release base URL"):
        print(f"release-catalog: {err}", file=sys.stderr)
        return 1

    try:
        out_path = canonical_output_path(args.out, "--out")
        sums_path = canonical_output_path(out_path.parent / "SHA256SUMS", "SHA256SUMS")
        suite_path = (
            canonical_output_path(args.suite_entry_out, "--suite-entry-out")
            if args.suite_entry_out is not None
            else None
        )
    except ValueError as err:
        print(f"release-catalog: {err}", file=sys.stderr)
        return 1

    if paths_conflict(out_path, sums_path):
        print(f"release-catalog: --out collides with {sums_path}", file=sys.stderr)
        return 1
    if suite_path is not None and (
        paths_conflict(suite_path, out_path) or paths_conflict(suite_path, sums_path)
    ):
        print(f"release-catalog: --suite-entry-out collides with output path {suite_path}", file=sys.stderr)
        return 1

    manifest_url = f"{base}/{out_path.name}"
    if suite_path is not None:
        if err := validate_https_url(manifest_url, "manifest_url"):
            print(f"release-catalog: {err}", file=sys.stderr)
            return 1

    try:
        dist_st = os.lstat(args.dist)
    except OSError as err:
        print(f"release-catalog: cannot inspect --dist {args.dist}: {err}", file=sys.stderr)
        return 1
    if stat.S_ISLNK(dist_st.st_mode) or not stat.S_ISDIR(dist_st.st_mode):
        print(f"release-catalog: --dist must be a non-symlink directory: {args.dist}", file=sys.stderr)
        return 1

    prefix = f"somewhere-desktop-{version}-"
    dist_resolved = args.dist.resolve(strict=True)
    input_paths: set[pathlib.Path] = set()
    targets: dict[str, dict[str, object]] = {}
    sums: list[str] = []

    for path in sorted(args.dist.iterdir()):
        name = path.name
        try:
            st = os.lstat(path)
        except OSError as err:
            print(f"release-catalog: cannot inspect {path}: {err}", file=sys.stderr)
            return 1
        if stat.S_ISLNK(st.st_mode):
            print(f"release-catalog: refusing symlink in --dist: {path}", file=sys.stderr)
            return 1
        if name.startswith(prefix) or name.endswith(".sig"):
            if not stat.S_ISREG(st.st_mode):
                print(f"release-catalog: refusing non-regular file in --dist: {path}", file=sys.stderr)
                return 1
        if not name.startswith(prefix) or name.endswith(".sig"):
            continue
        target = next((t for t in TARGETS if name[len(prefix) :].split(".")[0] == t), None)
        if target is None:
            continue
        if target in targets:
            print(f"release-catalog: duplicate artifact for target {target}: {path}", file=sys.stderr)
            return 1

        artifact_url = f"{base}/{name}"
        if err := validate_https_url(artifact_url, f"url for {name}"):
            print(f"release-catalog: {err}", file=sys.stderr)
            return 1
        try:
            digest, size = read_regular_file_digest_and_size(path)
        except (OSError, ValueError) as err:
            print(f"release-catalog: refusing {path}: {err}", file=sys.stderr)
            return 1
        input_paths.add(dist_resolved / name)
        entry: dict[str, object] = {"url": artifact_url, "sha256": digest, "size": size}
        sums.append(f"{digest}  {name}")

        sig = path.with_name(name + ".sig")
        try:
            sig_st = os.lstat(sig)
        except FileNotFoundError:
            sig_st = None
        except OSError as err:
            print(f"release-catalog: cannot inspect {sig}: {err}", file=sys.stderr)
            return 1
        if sig_st is not None:
            if stat.S_ISLNK(sig_st.st_mode) or not stat.S_ISREG(sig_st.st_mode):
                print(f"release-catalog: refusing symlink or non-regular signature {sig}", file=sys.stderr)
                return 1
            sig_url = f"{base}/{sig.name}"
            if err := validate_https_url(sig_url, f"sig_url for {sig.name}"):
                print(f"release-catalog: {err}", file=sys.stderr)
                return 1
            try:
                sig_digest, _ = read_regular_file_digest_and_size(sig)
            except (OSError, ValueError) as err:
                print(f"release-catalog: refusing {sig}: {err}", file=sys.stderr)
                return 1
            input_paths.add(dist_resolved / sig.name)
            entry["sig_url"] = sig_url
            entry["sig_sha256"] = sig_digest
            sums.append(f"{sig_digest}  {sig.name}")
        elif target.startswith("linux-"):
            print(f"release-catalog: warning: {name} has no .sig; Linux self-update will refuse it", file=sys.stderr)

        if not all(SHA_RE.match(str(v)) for k, v in entry.items() if k in ("sha256", "sig_sha256")):
            print(f"release-catalog: bad digest for {name}", file=sys.stderr)
            return 1
        targets[target] = entry

    if not targets:
        print(f"release-catalog: no {prefix}* artifacts in {args.dist}", file=sys.stderr)
        return 1

    output_paths = [out_path, sums_path] + ([suite_path] if suite_path is not None else [])
    for dest in output_paths:
        if any(paths_conflict(dest, inp) for inp in input_paths):
            print(f"release-catalog: output path collides with input artifact: {dest}", file=sys.stderr)
            return 1

    primary = targets.get(PRIMARY) or next(iter(targets.values()))
    catalog: dict[str, object] = {
        "version": version,
        "archive": str(primary["url"]).rsplit("/", 1)[-1],
        "archive_sha256": primary["sha256"],
        "channel": args.channel,
        "rollout_percent": args.rollout_percent,
        "targets": targets,
    }
    if args.min_daemon_api is not None:
        catalog["min_daemon_api"] = args.min_daemon_api
    if args.seat_wire_protocol is not None:
        catalog["seat_wire_protocol"] = args.seat_wire_protocol
    if args.notes_url:
        catalog["notes_url"] = args.notes_url
    if args.required:
        catalog["required"] = True

    catalog_bytes = (json.dumps(catalog, indent=2, sort_keys=True) + "\n").encode("utf-8")
    sums_bytes = ("\n".join(sums) + "\n").encode("utf-8")
    write_atomic(out_path, catalog_bytes)
    write_atomic(sums_path, sums_bytes)
    if suite_path is not None:
        manifest_sha = hashlib.sha256(catalog_bytes).hexdigest()
        suite_entry: dict[str, object] = {
            "version": version,
            "repo": args.repo,
            "tag": args.tag,
            "manifest_url": manifest_url,
            "manifest_sha256": manifest_sha,
            "min_daemon_api": args.min_daemon_api,
            "seat_wire_protocol": args.seat_wire_protocol,
            "channel": args.channel,
            "required": bool(args.required),
        }
        suite_bytes = (json.dumps(suite_entry, indent=2, sort_keys=True) + "\n").encode("utf-8")
        write_atomic(suite_path, suite_bytes)
    print(f"release-catalog: wrote {out_path} ({len(targets)} targets)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
