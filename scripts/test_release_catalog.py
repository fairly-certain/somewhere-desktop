#!/usr/bin/env python3
"""Self-test for scripts/release-catalog.py: out-of-range numbers exit non-zero before
--dist is read, and a valid run writes the catalogue entry.

Run: python3 -I scripts/test_release_catalog.py
"""

from __future__ import annotations

import json
import pathlib
import subprocess
import sys
import tempfile

SCRIPT = pathlib.Path(__file__).resolve().parent / "release-catalog.py"


def run(dist: pathlib.Path, out: pathlib.Path, *extra: str) -> subprocess.CompletedProcess[str]:
    cmd = [sys.executable, "-I", str(SCRIPT), "--dist", str(dist), "--version", "v0.3.0",
           "--repo", "fairly-certain/somewhere-desktop", "--tag", "v0.3.0", "--out", str(out), *extra]
    return subprocess.run(cmd, capture_output=True, text=True, check=False)


def main() -> int:
    with tempfile.TemporaryDirectory() as tmp:
        root = pathlib.Path(tmp)
        missing = root / "no-such-dist"
        out = root / "clients-somewhere-desktop.json"
        bad = [
            ("--min-daemon-api", "-1"),
            ("--min-daemon-api", str(2**64)),
            ("--rollout-percent", "-1"),
            ("--rollout-percent", "101"),
        ]
        for flag, value in bad:
            # A missing --dist proves the range check runs before any artifact is read.
            result = run(missing, out, flag, value)
            assert result.returncode != 0, f"{flag} {value} was accepted"
            assert "must be" in result.stderr, (flag, value, result.stderr)
            assert not out.exists()

        dist = root / "dist"
        dist.mkdir()
        (dist / "somewhere-desktop-0.3.0-linux-x64").write_bytes(b"\x7fELF")
        (dist / "somewhere-desktop-0.3.0-linux-x64.sig").write_bytes(b"0" * 64)
        result = run(dist, out, "--min-daemon-api", str(2**64 - 1), "--rollout-percent", "0")
        assert result.returncode == 0, result.stderr
        catalog = json.loads(out.read_text(encoding="utf-8"))
        assert catalog["min_daemon_api"] == 2**64 - 1
        assert catalog["rollout_percent"] == 0
        assert set(catalog["targets"]) == {"linux-x64"}
    print("test_release_catalog: ok")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
