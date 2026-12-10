#!/usr/bin/env python3
"""Emit the `somewhere-desktop` release catalogue entry for a GitHub Release.

Reads `somewhere-desktop-<version>-<target>[.<ext>]` artifacts (and `<artifact>.sig`
companions) from --dist, and writes `clients-somewhere-desktop.json` shaped like
`sw_client_core::updates::UpdateClientCatalogEntry`:

    {"version", "archive", "archive_sha256", "min_daemon_api", "notes_url",
     "rollout_percent", "required", "targets": {"<target>": {"url", "sha256", "size",
     "sig_url", "sig_sha256"}}}

plus a `SHA256SUMS` file. Every URL is https:// and every digest 64 lowercase hex, the
same rules the daemon and the desktop re-check.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import pathlib
import re
import sys

TARGETS = ("macos-arm64", "macos-x64", "linux-x64", "linux-arm64", "windows-x64")
PRIMARY = "linux-x64"
SHA_RE = re.compile(r"^[0-9a-f]{64}$")
# `min_daemon_api` is a u64 in `UpdateClientCatalogEntry`.
U64_MAX = (1 << 64) - 1


def sha256(path: pathlib.Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--dist", required=True, type=pathlib.Path)
    parser.add_argument("--version", required=True)
    parser.add_argument("--repo", required=True, help="owner/name for release download URLs")
    parser.add_argument("--tag", required=True)
    parser.add_argument("--notes-url", default="")
    parser.add_argument("--min-daemon-api", type=int, default=None)
    parser.add_argument("--rollout-percent", type=int, default=100)
    parser.add_argument("--required", action="store_true")
    parser.add_argument("--out", required=True, type=pathlib.Path)
    args = parser.parse_args()

    version = args.version.lstrip("v")
    if not re.fullmatch(r"\d+\.\d+\.\d+(-[0-9A-Za-z.]+)?", version):
        print(f"release-catalog: {args.version!r} is not a release version", file=sys.stderr)
        return 1
    if not 0 <= args.rollout_percent <= 100:
        print(
            f"release-catalog: --rollout-percent must be 0-100, got {args.rollout_percent}",
            file=sys.stderr,
        )
        return 1
    if args.min_daemon_api is not None and not 0 <= args.min_daemon_api <= U64_MAX:
        print(
            f"release-catalog: --min-daemon-api must be 0-{U64_MAX}, got {args.min_daemon_api}",
            file=sys.stderr,
        )
        return 1
    if args.notes_url and not args.notes_url.startswith("https://"):
        print("release-catalog: --notes-url must be https://", file=sys.stderr)
        return 1
    base = f"https://github.com/{args.repo}/releases/download/{args.tag}"
    prefix = f"somewhere-desktop-{version}-"

    targets: dict[str, dict[str, object]] = {}
    sums: list[str] = []
    for path in sorted(args.dist.iterdir()):
        name = path.name
        if not path.is_file() or not name.startswith(prefix) or name.endswith(".sig"):
            continue
        target = next((t for t in TARGETS if name[len(prefix):].split(".")[0] == t), None)
        if target is None:
            continue
        digest = sha256(path)
        entry: dict[str, object] = {"url": f"{base}/{name}", "sha256": digest, "size": path.stat().st_size}
        sums.append(f"{digest}  {name}")
        sig = path.with_name(name + ".sig")
        if sig.is_file():
            sig_digest = sha256(sig)
            entry["sig_url"] = f"{base}/{sig.name}"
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
    primary = targets.get(PRIMARY) or next(iter(targets.values()))
    catalog: dict[str, object] = {
        "version": version,
        "archive": str(primary["url"]).rsplit("/", 1)[-1],
        "archive_sha256": primary["sha256"],
        "rollout_percent": args.rollout_percent,
        "targets": targets,
    }
    if args.min_daemon_api is not None:
        catalog["min_daemon_api"] = args.min_daemon_api
    if args.notes_url:
        catalog["notes_url"] = args.notes_url
    if args.required:
        catalog["required"] = True

    args.out.write_text(json.dumps(catalog, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    (args.out.parent / "SHA256SUMS").write_text("\n".join(sums) + "\n", encoding="utf-8")
    print(f"release-catalog: wrote {args.out} ({len(targets)} targets)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
