#!/usr/bin/env python3
"""Self-test for scripts/release-catalog.py: validates input checks, symlink/collision
refusals, atomic outputs, and valid catalogue generation.

Run: python3 -I scripts/test_release_catalog.py
"""

from __future__ import annotations

import hashlib
import json
import os
import pathlib
import subprocess
import sys
import tempfile

SCRIPT = pathlib.Path(__file__).resolve().parent / "release-catalog.py"


def run_raw(*args: str) -> subprocess.CompletedProcess[str]:
    return subprocess.run([sys.executable, "-I", str(SCRIPT), *args], capture_output=True, text=True, check=False)


def run(dist: pathlib.Path, out: pathlib.Path, *extra: str) -> subprocess.CompletedProcess[str]:
    return run_raw(
        "--dist", str(dist),
        "--version", "v0.3.0",
        "--repo", "fairly-certain/somewhere-desktop",
        "--tag", "v0.3.0",
        "--out", str(out),
        *extra,
    )


def main() -> int:
    with tempfile.TemporaryDirectory() as tmp:
        root = pathlib.Path(tmp)
        missing = root / "no-such-dist"
        out = root / "clients-somewhere-desktop.json"
        suite_out = root / "suite-entry-somewhere-desktop.json"
        bad = [
            ("--min-daemon-api", "-1"),
            ("--min-daemon-api", str(2**31)),
            ("--min-daemon-api", str(2**64)),
            ("--seat-wire-protocol", "-1"),
            ("--seat-wire-protocol", str(2**31)),
            ("--seat-wire-protocol", str(2**64)),
            ("--rollout-percent", "-1"),
            ("--rollout-percent", "101"),
            ("--channel", "nightly"),
            ("--channel", "STABLE"),
            ("--channel", ""),
        ]
        for flag, value in bad:
            # A missing --dist proves validation runs before any artifact is read.
            result = run(missing, out, "--suite-entry-out", str(suite_out), flag, value)
            assert result.returncode != 0, f"{flag} {value} was accepted"
            assert "must be" in result.stderr, (flag, value, result.stderr)
            assert not out.exists()
            assert not suite_out.exists()

        dist = root / "dist"
        dist.mkdir()
        (dist / "somewhere-desktop-0.3.0-linux-x64").write_bytes(b"\x7fELF")
        (dist / "somewhere-desktop-0.3.0-linux-x64.sig").write_bytes(b"0" * 64)

        # Invalid HTTPS URLs, versions, repos, and tags fail loudly even with a valid --dist.
        for bad_url in [
            "https://",
            "https://:443/file",
            "https://host:99999/",
            "https://host:/file",
            "https://host:0/file",
            "https://host:000001/file",
            "https://bad..host/file",
            "https://host./file",
            "https://-host.example/file",
            "https://host-.example/file",
            "https://bad|host/file",
            "https://%/notes",
            "https://user:pass@host/file",
            "https://user@host/file",
            "https://host/with space",
            "https://host/a\\b",
            "https://host/a\u0085b",
            "https://host/a\u009bb",
            "https://[dead]/file",
            "https://[fe80::1%eth0]/file",
            "https://::1/file",
            "HTTPS://host/file",
            "http://host/file",
            "https://host/a\nb",
        ]:
            result = run(dist, out, "--notes-url", bad_url)
            assert result.returncode != 0, f"bad --notes-url accepted: {bad_url!r}"
            assert not out.exists()

        # Valid bracketed IPv6 URL with port passes against populated --dist.
        ipv6_out = root / "ipv6-clients.json"
        ipv6_result = run(dist, ipv6_out, "--notes-url", "https://[::1]:8443/notes")
        assert ipv6_result.returncode == 0, ipv6_result.stderr
        assert json.loads(ipv6_out.read_text(encoding="utf-8"))["notes_url"] == "https://[::1]:8443/notes"
        ipv6_out.unlink()
        (root / "SHA256SUMS").unlink()

        # Zero-width format char (category Cf) and >253-char valid-label host match catalog.rs.
        cf_out = root / "cf-clients.json"
        cf_url = "https://host/a\u200bb"
        cf_result = run(dist, cf_out, "--notes-url", cf_url)
        assert cf_result.returncode == 0, cf_result.stderr
        assert json.loads(cf_out.read_text(encoding="utf-8"))["notes_url"] == cf_url
        cf_out.unlink()
        (root / "SHA256SUMS").unlink()

        long_host_out = root / "long-host-clients.json"
        long_host = ".".join(["a" * 60] * 5)  # 304 chars, every label <= 63
        long_url = f"https://{long_host}/notes"
        long_result = run(dist, long_host_out, "--notes-url", long_url)
        assert long_result.returncode == 0, long_result.stderr
        assert json.loads(long_host_out.read_text(encoding="utf-8"))["notes_url"] == long_url
        long_host_out.unlink()
        (root / "SHA256SUMS").unlink()

        # Signed 32-bit overflow rejected even against a populated --dist.
        for flag in ("--min-daemon-api", "--seat-wire-protocol"):
            overflow = run(dist, out, flag, str(2**31))
            assert overflow.returncode != 0, f"{flag} 2**31 accepted with populated --dist"
            assert "must be 0-2147483647" in overflow.stderr, overflow.stderr
            assert not out.exists()

        for bad_ver in ["vv0.1.0-..", "0.1.0-..", "0.1.0-", "01.2.3", "0.2.0-beta..1", "0.2.0-"]:
            result = run_raw(
                "--dist", str(dist),
                "--version", bad_ver,
                "--repo", "fairly-certain/somewhere-desktop",
                "--tag", "v0.3.0",
                "--out", str(out),
            )
            assert result.returncode != 0, f"bad --version accepted: {bad_ver!r}"
            assert not out.exists()

        for bad_repo in ["owner/..", "./name", "owner/name/extra", "bad repo/name", "onlyone", "/name"]:
            result = run_raw(
                "--dist", str(dist),
                "--version", "0.3.0",
                "--repo", bad_repo,
                "--tag", "v0.3.0",
                "--out", str(out),
            )
            assert result.returncode != 0, f"bad --repo accepted: {bad_repo!r}"
            assert not out.exists()

        for bad_tag in ["..", ".", "a/b", "v1.0.0 bad", "v1.0.0-..", "v1.0.0\n"]:
            result = run_raw(
                "--dist", str(dist),
                "--version", "0.3.0",
                "--repo", "fairly-certain/somewhere-desktop",
                "--tag", bad_tag,
                "--out", str(out),
            )
            assert result.returncode != 0, f"bad --tag accepted: {bad_tag!r}"
            assert not out.exists()

        # Colliding output paths (including case-insensitive and nested file/dir) fail closed.
        collide_dir = root / "collide"
        collide_dir.mkdir()
        c_out = collide_dir / "clients-somewhere-desktop.json"
        c_sums = collide_dir / "SHA256SUMS"
        for out_arg, suite_arg in [
            (collide_dir / "sha256sums", None),
            (c_out, c_out / "suite.json"),
            (c_out, c_sums / "suite.json"),
            (c_out, c_out),
            (c_out, c_sums),
            (c_sums, collide_dir / "suite.json"),
        ]:
            result = run(dist, out_arg, "--suite-entry-out", str(suite_arg))
            assert result.returncode != 0, f"colliding outputs accepted: {out_arg} / {suite_arg}"
            assert "collides" in result.stderr, result.stderr
            assert not c_out.exists()
            assert not c_sums.exists()

        # Symlinked outputs fail closed and never overwrite symlink target.
        sym_dir = root / "sym-out"
        sym_dir.mkdir()
        victim = sym_dir / "victim.txt"
        victim.write_text("KEEP-ME", encoding="utf-8")
        sym_out = sym_dir / "clients.json"
        sym_sums = sym_dir / "SHA256SUMS"
        sym_suite = sym_dir / "suite.json"
        os.symlink(victim, sym_out)
        result = run(dist, sym_out, "--suite-entry-out", str(sym_suite))
        assert result.returncode != 0, "symlinked --out accepted"
        assert victim.read_text(encoding="utf-8") == "KEEP-ME"
        sym_out.unlink()

        os.symlink(victim, sym_sums)
        result = run(dist, sym_out, "--suite-entry-out", str(sym_suite))
        assert result.returncode != 0, "symlinked SHA256SUMS accepted"
        assert victim.read_text(encoding="utf-8") == "KEEP-ME"
        sym_sums.unlink()

        os.symlink(victim, sym_suite)
        result = run(dist, sym_out, "--suite-entry-out", str(sym_suite))
        assert result.returncode != 0, "symlinked --suite-entry-out accepted"
        assert victim.read_text(encoding="utf-8") == "KEEP-ME"
        sym_suite.unlink()

        # Symlinked artifact, symlinked .sig companion, and non-regular file in --dist fail loudly.
        real_art = root / "real-artifact"
        real_art.write_bytes(b"\x7fELF")
        sym_art_dist = root / "sym-art-dist"
        sym_art_dist.mkdir()
        os.symlink(real_art, sym_art_dist / "somewhere-desktop-0.3.0-linux-x64")
        result = run(sym_art_dist, sym_out)
        assert result.returncode != 0, "symlinked artifact in --dist accepted"
        assert not sym_out.exists()

        sym_sig_dist = root / "sym-sig-dist"
        sym_sig_dist.mkdir()
        (sym_sig_dist / "somewhere-desktop-0.3.0-linux-x64").write_bytes(b"\x7fELF")
        os.symlink(real_art, sym_sig_dist / "somewhere-desktop-0.3.0-linux-x64.sig")
        result = run(sym_sig_dist, sym_out)
        assert result.returncode != 0, "symlinked .sig in --dist accepted"
        assert not sym_out.exists()

        dir_art_dist = root / "dir-art-dist"
        dir_art_dist.mkdir()
        (dir_art_dist / "somewhere-desktop-0.3.0-linux-x64").mkdir()
        result = run(dir_art_dist, sym_out)
        assert result.returncode != 0, "directory artifact in --dist accepted"
        assert not sym_out.exists()

        result = run(
            dist,
            out,
            "--min-daemon-api",
            str(2**31 - 1),
            "--seat-wire-protocol",
            "0",
            "--rollout-percent",
            "0",
            "--suite-entry-out",
            str(suite_out),
        )
        assert result.returncode == 0, result.stderr
        catalog = json.loads(out.read_text(encoding="utf-8"))
        assert catalog["channel"] == "stable"
        assert catalog["min_daemon_api"] == 2**31 - 1
        assert catalog["seat_wire_protocol"] == 0
        assert catalog["rollout_percent"] == 0
        assert set(catalog["targets"]) == {"linux-x64"}

        suite_entry = json.loads(suite_out.read_text(encoding="utf-8"))
        expected_keys = {
            "version",
            "repo",
            "tag",
            "manifest_url",
            "manifest_sha256",
            "min_daemon_api",
            "seat_wire_protocol",
            "channel",
            "required",
        }
        assert set(suite_entry) == expected_keys
        assert suite_entry["version"] == "0.3.0"
        assert suite_entry["repo"] == "fairly-certain/somewhere-desktop"
        assert suite_entry["tag"] == "v0.3.0"
        assert (
            suite_entry["manifest_url"]
            == "https://github.com/fairly-certain/somewhere-desktop/releases/download/v0.3.0/clients-somewhere-desktop.json"
        )
        assert suite_entry["manifest_sha256"] == hashlib.sha256(out.read_bytes()).hexdigest()
        assert suite_entry["min_daemon_api"] == 2**31 - 1
        assert suite_entry["seat_wire_protocol"] == 0
        assert suite_entry["channel"] == "stable"
        assert suite_entry["required"] is False

        # Canary run with explicit seat_wire_protocol, required flag, and nested suite output path.
        canary_dist = root / "canary-dist"
        canary_dist.mkdir()
        canary_ver = "0.3.0-canary.42.abcdef1"
        canary_tag = f"v{canary_ver}"
        (canary_dist / f"somewhere-desktop-{canary_ver}-linux-x64").write_bytes(b"\x7fELFcanary")
        (canary_dist / f"somewhere-desktop-{canary_ver}-linux-x64.sig").write_bytes(b"1" * 64)
        canary_out = root / "canary" / "clients-somewhere-desktop.json"
        canary_out.parent.mkdir()
        canary_suite_out = root / "nested" / "suite-entry-somewhere-desktop.json"
        cmd = [
            "--dist",
            str(canary_dist),
            "--version",
            canary_ver,
            "--repo",
            "fairly-certain/somewhere-desktop",
            "--tag",
            canary_tag,
            "--channel",
            "canary",
            "--min-daemon-api",
            "9",
            "--seat-wire-protocol",
            str(2**31 - 1),
            "--required",
            "--out",
            str(canary_out),
            "--suite-entry-out",
            str(canary_suite_out),
        ]
        result = run_raw(*cmd)
        assert result.returncode == 0, result.stderr
        canary_catalog = json.loads(canary_out.read_text(encoding="utf-8"))
        assert canary_catalog["channel"] == "canary"
        assert canary_catalog["seat_wire_protocol"] == 2**31 - 1
        assert canary_catalog["required"] is True

        canary_suite = json.loads(canary_suite_out.read_text(encoding="utf-8"))
        assert set(canary_suite) == expected_keys
        assert canary_suite["version"] == canary_ver
        assert canary_suite["tag"] == canary_tag
        assert canary_suite["channel"] == "canary"
        assert canary_suite["min_daemon_api"] == 9
        assert canary_suite["seat_wire_protocol"] == 2**31 - 1
        assert canary_suite["required"] is True
        assert (
            canary_suite["manifest_url"]
            == f"https://github.com/fairly-certain/somewhere-desktop/releases/download/{canary_tag}/clients-somewhere-desktop.json"
        )
        assert canary_suite["manifest_sha256"] == hashlib.sha256(canary_out.read_bytes()).hexdigest()

        # Omitted optional compatibility fields emit null in suite entry.
        default_out = root / "default-clients.json"
        default_suite_out = root / "default-suite.json"
        result = run(dist, default_out, "--channel", "beta", "--suite-entry-out", str(default_suite_out))
        assert result.returncode == 0, result.stderr
        default_suite = json.loads(default_suite_out.read_text(encoding="utf-8"))
        assert default_suite["channel"] == "beta"
        assert default_suite["min_daemon_api"] is None
        assert default_suite["seat_wire_protocol"] is None
        assert default_suite["required"] is False
    print("test_release_catalog: ok")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
