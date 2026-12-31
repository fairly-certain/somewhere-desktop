#!/usr/bin/env python3
"""Lint macOS app-bundle codesigning and TCC invariance for somewhere-desktop.

Default zero-arg mode verifies static invariants across:
  - scripts/install-macos.sh
  - Cargo.toml
  - ../plugged-in/crates/plugged-in-platform/src/seat_lease.rs (when present)
  - .github/workflows/release.yml and .github/workflows/canary.yml
  - crates/sw-desktop-updater/src/verify.rs (when present)

Live bundle modes inspect real `.app` bundles via `codesign` and `Info.plist`:
  - --app <path> [--expect-team-id <TEAM_ID>] [--require-stable-tcc] [--allow-adhoc]
  - --compare-upgrade <old.app> <new.app> [--expect-team-id <TEAM_ID>] [--allow-adhoc]
"""

from __future__ import annotations

import argparse
from dataclasses import dataclass
import os
import plistlib
import re
import stat
import subprocess
import sys
import xml.parsers.expat
from pathlib import Path
from typing import Callable

CANONICAL_CERT_PRIORITY = [
    "Fairly Certain Dev",
    "Apple Development:",
    "Developer ID Application:",
]
EXPECTED_BUNDLE_ID = "dev.fairlycertain.somewhere"
DEFAULT_CODESIGN_BIN = "/usr/bin/codesign"
WORKFLOW_PATHS = (
    ".github/workflows/release.yml",
    ".github/workflows/canary.yml",
)

REQUIRED_PLIST_KEYS = {
    "CFBundleShortVersionString": "${PKG_VERSION}",
    "CFBundleVersion": "${BUILD_NUMBER}",
    "SWBuildSHA": "${GIT_SHA}",
}
SEMVER = re.compile(r"^\d+\.\d+\.\d+$")
PLIST_BUNDLE_ID_RE = re.compile(
    r"<key>\s*CFBundleIdentifier\s*</key>\s*<string>\s*([^<]*?)\s*</string>"
)
DESIGNATED_RE = re.compile(r"^\s*(?:#\s*)?designated\s*=>\s*(.+?)\s*$", re.MULTILINE)
CDHASH_RE = re.compile(r"\bcdhash\b", re.IGNORECASE)
PURE_CDHASH_RE = re.compile(r'^cdhash\s+H"[0-9a-fA-F]+"$')
SUBJECT_OU_RE = re.compile(
    r'certificate\s+leaf\[subject\.OU\]\s*=\s*(?:"([A-Za-z0-9]{10})"|([A-Za-z0-9]{10})(?![A-Za-z0-9]))'
)
IDENTIFIER_FLAG_RE = re.compile(
    rf'--identifier(?:=|\s+)(?:"\$BUNDLE_ID"|"\$\{{BUNDLE_ID\}}"|\$BUNDLE_ID|{re.escape(EXPECTED_BUNDLE_ID)})(?=\s|$)'
)
ADHOC_SIGN_RE = re.compile(
    r'(?:^|\s)(?:--sign(?:=|\s+)|-s(?:=|\s+)?)(?:"-"|\'-\'|-(?=\s|$))'
)
SIGN_IDENTITY_RE = re.compile(
    r'(?:^|\s)(?:--sign(?:=|\s+)|-s(?:=|\s+))(?P<val>"[^"]*"|\'[^\']*\'|\S+)'
)
OPTIONS_RUNTIME_RE = re.compile(r"(?:^|\s)--options(?:=|\s+)runtime(?=\s|$)")
TIMESTAMP_FLAG_RE = re.compile(r"(?:^|\s)--timestamp(?=\s|$)")
VERIFY_DEEP_STRICT_RE = re.compile(r"--verify\b(?=.*--deep\b)(?=.*--strict\b)")
TEAM_ID_ENV_LINE_RE = re.compile(r"^\s*SOMEWHERE_APPLE_TEAM_ID\s*:(.*)$")
RUST_BUNDLE_ID_CONST_RE = re.compile(r'const\s+BUNDLE_ID\s*:\s*&str\s*=\s*"([^"]+)"')
RUST_IDENTIFIER_REQ_RE = re.compile(
    rf'identifier\s*\\"(?:\{{BUNDLE_ID\}}|{re.escape(EXPECTED_BUNDLE_ID)})\\"'
)
RUST_SUBJECT_OU_RE = re.compile(
    r'certificate\s+leaf\[subject\.OU\]\s*=\s*(?:\\"\{team_id\}\\"|\{team_id\})'
)
RUST_R_FLAG_RE = re.compile(
    r'format!\s*\(\s*"-R\{\}"\s*,\s*macos_requirement\s*\(\s*team_id\s*\)\s*\)'
)
RUST_ID_COMPARE_RE = re.compile(r"\bif\s+[A-Za-z_]\w*\s*!=\s*BUNDLE_ID\b")
RUST_CFG_TEST_RE = re.compile(r"#\[\s*cfg\s*\(\s*test\s*\)\s*\]")

CodesignRunner = Callable[[list[str]], tuple[int, str, str]]


@dataclass(frozen=True)
class BundleInspection:
    path: Path
    plist_bundle_id: str
    codesign_identifier: str
    team_identifier: str
    designated_requirement: str
    authorities: tuple[str, ...]


def make_codesign_runner(codesign_bin: str = DEFAULT_CODESIGN_BIN) -> CodesignRunner:
    def runner(args: list[str]) -> tuple[int, str, str]:
        try:
            proc = subprocess.run(
                [codesign_bin, *args],
                capture_output=True,
                text=True,
                check=False,
            )
        except OSError as exc:
            return 127, "", f"failed to execute {codesign_bin!r}: {exc}"
        return proc.returncode, proc.stdout, proc.stderr

    return runner


default_codesign_runner = make_codesign_runner(DEFAULT_CODESIGN_BIN)


def check_bundle_versioning(script: Path, text: str) -> list[str]:
    """G5 (ADR-006): numeric CFBundleVersion, strict-semver short version, SHA in SWBuildSHA."""
    errors: list[str] = []
    for key, value in REQUIRED_PLIST_KEYS.items():
        pattern = rf"<key>{key}</key>\s*<string>{re.escape(value)}</string>"
        if not re.search(pattern, text):
            errors.append(f"{script}: Info.plist must set {key} = {value}")
    if re.search(r"\+\$\{?GIT_SHA", text):
        errors.append(f"{script}: CFBundleVersion must not embed `+<sha>` build metadata")
    if 'BUILD_NUMBER="${BUILD_NUMBER:-$(git -C' not in text or "rev-list --count HEAD" not in text:
        errors.append(f"{script}: BUILD_NUMBER must default to `git rev-list --count HEAD`")
    if '"$BUILD_NUMBER" =~ ^[0-9]+$' not in text:
        errors.append(f"{script}: must reject a non-numeric BUILD_NUMBER")
    return errors


def check_cargo_version(manifest: Path) -> list[str]:
    m = re.search(r'^version = "([^"]+)"', manifest.read_text(encoding="utf-8"), re.MULTILINE)
    if m and not SEMVER.match(m.group(1)):
        return [f"{manifest}: version {m.group(1)!r} must be strict MAJOR.MINOR.PATCH"]
    return []


def _strip_shell_comment(line: str) -> str:
    """Strip an unquoted inline `# ...` comment from a shell or YAML line."""
    in_single = False
    in_double = False
    escaped = False
    for idx, ch in enumerate(line):
        if escaped:
            escaped = False
            continue
        if in_single:
            if ch == "'":
                in_single = False
            continue
        if ch == "\\":
            escaped = True
            continue
        if in_double:
            if ch == '"':
                in_double = False
            continue
        if ch == "'":
            in_single = True
        elif ch == '"':
            in_double = True
        elif ch == "#" and (idx == 0 or line[idx - 1].isspace() or line[idx - 1] in ";&|()"):
            return line[:idx]
    return line


def _iter_codesign_invocations(text: str) -> list[str]:
    """Extract non-comment `codesign ...` command invocations, joining trailing `\\` continuations."""
    invocations: list[str] = []
    joined_lines: list[str] = []
    buf = ""
    for raw_line in text.splitlines():
        cleaned = _strip_shell_comment(raw_line)
        stripped = cleaned.lstrip()
        if not buf and not stripped:
            continue
        if stripped.endswith("\\") and not stripped.endswith("\\\\"):
            buf += stripped[:-1].rstrip() + " "
        else:
            joined_lines.append((buf + stripped).strip())
            buf = ""
    if buf.strip():
        joined_lines.append(buf.strip())

    for line in joined_lines:
        if not line:
            continue
        for match in re.finditer(r"(?:^|[;&|]\s*)(codesign\s+[^;&|]+)", line):
            invocations.append(match.group(1).strip())
    return invocations


def _extract_rust_production_code(text: str) -> str:
    """Strip Rust `//` and `/* ... */` comments and stop at the first top-level `#[cfg(test)]`."""
    out: list[str] = []
    i = 0
    n = len(text)
    brace_depth = 0
    while i < n:
        ch = text[i]
        nxt = text[i + 1] if i + 1 < n else ""

        if ch == "/" and nxt == "/":
            i += 2
            while i < n and text[i] != "\n":
                i += 1
            continue

        if ch == "/" and nxt == "*":
            depth = 1
            i += 2
            while i < n and depth > 0:
                if text[i : i + 2] == "/*":
                    depth += 1
                    i += 2
                elif text[i : i + 2] == "*/":
                    depth -= 1
                    i += 2
                else:
                    if text[i] == "\n":
                        out.append("\n")
                    i += 1
            out.append(" ")
            continue

        is_ident_start = i == 0 or not (text[i - 1].isalnum() or text[i - 1] == "_")
        if is_ident_start and (ch == "r" or (ch == "b" and nxt == "r")):
            j = i + (2 if ch == "b" else 1)
            hashes = 0
            while j < n and text[j] == "#":
                hashes += 1
                j += 1
            if j < n and text[j] == '"':
                close = '"' + ("#" * hashes)
                end = text.find(close, j + 1)
                if end == -1:
                    out.append(text[i:])
                    break
                end += len(close)
                out.append(text[i:end])
                i = end
                continue

        if ch == '"' or (is_ident_start and ch == "b" and nxt == '"'):
            start = i
            i += 2 if ch == "b" else 1
            while i < n:
                if text[i] == "\\" and i + 1 < n:
                    i += 2
                elif text[i] == '"':
                    i += 1
                    break
                else:
                    i += 1
            out.append(text[start:i])
            continue

        if ch == "'":
            if i + 2 < n and text[i + 1] != "\\" and text[i + 2] == "'":
                out.append(text[i : i + 3])
                i += 3
                continue
            if i + 3 < n and text[i + 1] == "\\" and text[i + 3] == "'":
                out.append(text[i : i + 4])
                i += 4
                continue

        if brace_depth == 0 and ch == "#" and nxt == "[":
            if RUST_CFG_TEST_RE.match(text, i):
                break

        if ch == "{":
            brace_depth += 1
        elif ch == "}" and brace_depth > 0:
            brace_depth -= 1

        out.append(ch)
        i += 1

    return "".join(out)


def _strip_matching_quotes(value: str) -> str:
    if len(value) >= 2 and value[0] == value[-1] and value[0] in ("'", '"'):
        return value[1:-1]
    return value


def _has_real_signing_identity(cmd: str) -> bool:
    if ADHOC_SIGN_RE.search(cmd):
        return False
    matches = list(SIGN_IDENTITY_RE.finditer(cmd))
    if not matches:
        return False
    return all(_strip_matching_quotes(m.group("val")).strip() not in ("", "-") for m in matches)


def check_workflow_tcc(workflow: Path, text: str) -> list[str]:
    """Verify a GitHub Actions workflow preserves macOS bundle ID, signing flags, and Team ID pin."""
    errors: list[str] = []

    bundle_ids = PLIST_BUNDLE_ID_RE.findall(text)
    if not bundle_ids:
        errors.append(
            f"{workflow}: must set <key>CFBundleIdentifier</key> to {EXPECTED_BUNDLE_ID}"
        )
    else:
        for found in bundle_ids:
            if found != EXPECTED_BUNDLE_ID:
                errors.append(
                    f"{workflow}: CFBundleIdentifier={found!r}, expected {EXPECTED_BUNDLE_ID!r}"
                )

    invocations = _iter_codesign_invocations(text)
    signing_cmds = [cmd for cmd in invocations if "--verify" not in cmd]
    verify_cmds = [cmd for cmd in invocations if "--verify" in cmd]

    if not signing_cmds:
        errors.append(f"{workflow}: missing codesign signing step")
    dev_id_signing_seen = False
    for cmd in signing_cmds:
        if not IDENTIFIER_FLAG_RE.search(cmd):
            errors.append(
                f"{workflow}: codesign signing step must pass --identifier {EXPECTED_BUNDLE_ID}: {cmd}"
            )
        if not ADHOC_SIGN_RE.search(cmd):
            if not _has_real_signing_identity(cmd):
                errors.append(
                    f"{workflow}: Developer ID codesign step must pass a non-ad-hoc --sign identity: {cmd}"
                )
            elif not (OPTIONS_RUNTIME_RE.search(cmd) and TIMESTAMP_FLAG_RE.search(cmd)):
                errors.append(
                    f"{workflow}: Developer ID codesign step must pass --options runtime --timestamp: {cmd}"
                )
            else:
                dev_id_signing_seen = True
    if signing_cmds and not dev_id_signing_seen:
        errors.append(f"{workflow}: missing non-ad-hoc Developer ID codesign signing step")

    if not any(VERIFY_DEEP_STRICT_RE.search(cmd) for cmd in verify_cmds):
        errors.append(f"{workflow}: must run `codesign --verify --deep --strict`")

    team_id_values: list[str] = []
    for raw_line in text.splitlines():
        cleaned = _strip_shell_comment(raw_line)
        m = TEAM_ID_ENV_LINE_RE.match(cleaned)
        if m:
            team_id_values.append(_strip_matching_quotes(m.group(1).strip()).strip())
    if not team_id_values or any(not val for val in team_id_values):
        errors.append(
            f"{workflow}: must wire a non-empty SOMEWHERE_APPLE_TEAM_ID into the build"
        )

    return errors


def _extract_rust_fn_body(code: str, fn_name: str) -> str | None:
    """Return the brace-delimited body of production Rust function `fn_name`, or None."""
    m = re.search(rf"\bfn\s+{re.escape(fn_name)}\b", code)
    if not m:
        return None
    i = m.end()
    n = len(code)
    in_string = False
    while i < n:
        ch = code[i]
        if in_string:
            if ch == "\\" and i + 1 < n:
                i += 2
                continue
            if ch == '"':
                in_string = False
            i += 1
            continue
        if ch == '"':
            in_string = True
            i += 1
            continue
        if ch == "{":
            break
        i += 1
    if i >= n or code[i] != "{":
        return None
    start = i
    depth = 0
    in_string = False
    while i < n:
        ch = code[i]
        if in_string:
            if ch == "\\" and i + 1 < n:
                i += 2
                continue
            if ch == '"':
                in_string = False
            i += 1
            continue
        if ch == '"':
            in_string = True
            i += 1
            continue
        if ch == "{":
            depth += 1
        elif ch == "}":
            depth -= 1
            if depth == 0:
                return code[start : i + 1]
        i += 1
    return None


def check_updater_verifier(verify_rs: Path, text: str) -> list[str]:
    """Verify production code in crates/sw-desktop-updater/src/verify.rs pins bundle ID, subject.OU, and Team ID."""
    errors: list[str] = []
    code = _extract_rust_production_code(text)

    m_const = RUST_BUNDLE_ID_CONST_RE.search(code)
    if not m_const or m_const.group(1) != EXPECTED_BUNDLE_ID:
        found = m_const.group(1) if m_const else None
        errors.append(
            f"{verify_rs}: BUNDLE_ID={found!r}, expected {EXPECTED_BUNDLE_ID!r}"
        )

    if 'option_env!("SOMEWHERE_APPLE_TEAM_ID")' not in code:
        errors.append(
            f'{verify_rs}: must pin Team ID via option_env!("SOMEWHERE_APPLE_TEAM_ID")'
        )

    req_body = _extract_rust_fn_body(code, "macos_requirement")
    if req_body is None or not RUST_IDENTIFIER_REQ_RE.search(req_body):
        errors.append(
            f'{verify_rs}: macos_requirement must enforce identifier "{EXPECTED_BUNDLE_ID}" (or {{BUNDLE_ID}})'
        )
    if req_body is None or not RUST_SUBJECT_OU_RE.search(req_body):
        errors.append(
            f"{verify_rs}: macos_requirement must enforce certificate leaf[subject.OU] = team_id"
        )

    plist_body = _extract_rust_fn_body(code, "plist_bundle_identifier")
    read_body = _extract_rust_fn_body(code, "read_bundle_identifier")
    verify_body = _extract_rust_fn_body(code, "verify_macos_bundle")

    plist_lookup_ok = (
        plist_body is not None
        and "<key>CFBundleIdentifier</key>" in plist_body
        and read_body is not None
        and '"Info.plist"' in read_body
        and re.search(r"\bplist_bundle_identifier\s*\(", read_body) is not None
    )
    verify_id_cmp_ok = False
    if verify_body is not None:
        m_bind = re.search(
            r"\blet\s+(?:mut\s+)?([A-Za-z_][A-Za-z0-9_]*)\s*=\s*read_bundle_identifier\s*\([^)]*\)\s*\?",
            verify_body,
        )
        if m_bind:
            var = re.escape(m_bind.group(1))
            verify_id_cmp_ok = (
                re.search(
                    rf"\bif\s+(?:{var}\s*!=\s*BUNDLE_ID|BUNDLE_ID\s*!=\s*{var})\b",
                    verify_body,
                )
                is not None
            )
    if not (plist_lookup_ok and verify_id_cmp_ok):
        errors.append(
            f"{verify_rs}: verify_macos_bundle must read Info.plist CFBundleIdentifier via read_bundle_identifier and compare it against BUNDLE_ID"
        )

    args_vec_match = (
        re.search(
            r"\blet\s+(?:mut\s+)?([A-Za-z_][A-Za-z0-9_]*)\s*=\s*vec!\s*\[(.*?)\]\s*;",
            verify_body,
            re.DOTALL,
        )
        if verify_body is not None
        else None
    )
    args_items = args_vec_match.group(2) if args_vec_match else ""
    args_var = re.escape(args_vec_match.group(1)) if args_vec_match else None
    full_args_passed = (
        verify_body is not None
        and args_var is not None
        and re.search(
            rf'\brun\s*\(\s*"/usr/bin/codesign"\s*,\s*&{args_var}\s*,',
            verify_body,
        )
        is not None
    )

    if not (args_vec_match and RUST_R_FLAG_RE.search(args_items) and full_args_passed):
        errors.append(
            f"{verify_rs}: verify_macos_bundle must pass -R designated requirement from macos_requirement(team_id) in full args to /usr/bin/codesign"
        )
    if not (
        args_vec_match
        and full_args_passed
        and '"--verify"' in args_items
        and '"--deep"' in args_items
        and '"--strict"' in args_items
    ):
        errors.append(
            f"{verify_rs}: verify_macos_bundle must run /usr/bin/codesign with full --verify --deep --strict args"
        )
    return errors


def check_static_repo(root: Path) -> list[str]:
    errors: list[str] = []
    script = root / "scripts/install-macos.sh"
    if not script.is_file():
        return [f"missing {script}"]

    text = script.read_text(encoding="utf-8")
    m_id = re.search(r'^BUNDLE_ID="([^"]+)"', text, re.MULTILINE)
    if not m_id or m_id.group(1) != EXPECTED_BUNDLE_ID:
        errors.append(
            f"{script}: BUNDLE_ID={m_id.group(1) if m_id else None!r}, expected {EXPECTED_BUNDLE_ID!r}"
        )

    m_prio = re.search(r"for\s+pattern\s+in\s+([^\n;]+)", text)
    prio = re.findall(r'"([^"]+)"', m_prio.group(1)) if m_prio else []
    if prio != CANONICAL_CERT_PRIORITY:
        errors.append(
            f"{script}: certificate priority {prio!r} != canonical {CANONICAL_CERT_PRIORITY!r}"
        )

    if '--identifier "$BUNDLE_ID"' not in text:
        errors.append(f'{script}: codesign must pass --identifier "$BUNDLE_ID"')
    if "codesign --verify --deep --strict" not in text:
        errors.append(f"{script}: must run `codesign --verify --deep --strict` before installing")

    errors.extend(check_bundle_versioning(script, text))
    errors.extend(check_cargo_version(root / "Cargo.toml"))

    seat_lease = root.parent / "plugged-in/crates/plugged-in-platform/src/seat_lease.rs"
    if seat_lease.is_file():
        sl_text = seat_lease.read_text(encoding="utf-8")
        if f'"{EXPECTED_BUNDLE_ID}"' not in sl_text:
            errors.append(
                f"{seat_lease}: ALLOWED_MACOS_SEAT_IDENTIFIERS missing {EXPECTED_BUNDLE_ID!r}"
            )

    for rel in WORKFLOW_PATHS:
        wf = root / rel
        if not wf.is_file():
            errors.append(f"missing workflow {wf}")
            continue
        errors.extend(check_workflow_tcc(wf, wf.read_text(encoding="utf-8")))

    verify_rs = root / "crates/sw-desktop-updater/src/verify.rs"
    if not verify_rs.is_file():
        errors.append(f"missing verifier {verify_rs}")
    else:
        errors.extend(check_updater_verifier(verify_rs, verify_rs.read_text(encoding="utf-8")))

    return errors


def parse_codesign_dvv(output: str) -> tuple[str, str, tuple[str, ...]]:
    """Extract Identifier, TeamIdentifier, and Authority values from `codesign -dvv` output."""
    identifier = ""
    team_identifier = ""
    authorities: list[str] = []
    for line in output.splitlines():
        if line.startswith("Identifier="):
            identifier = line.split("=", 1)[1].strip()
        elif line.startswith("TeamIdentifier="):
            team_identifier = line.split("=", 1)[1].strip()
        elif line.startswith("Authority="):
            authorities.append(line.split("=", 1)[1].strip())
    return identifier, team_identifier, tuple(authorities)


def parse_designated_requirement(output: str) -> str | None:
    m = DESIGNATED_RE.search(output)
    return m.group(1).strip() if m else None


def has_bundle_id_anchor(designated: str, bundle_id: str) -> bool:
    return re.search(rf'\bidentifier\s+"{re.escape(bundle_id)}"', designated) is not None


def has_cdhash(designated: str) -> bool:
    return CDHASH_RE.search(designated) is not None


def is_pure_cdhash_requirement(designated: str) -> bool:
    return PURE_CDHASH_RE.fullmatch(designated.strip()) is not None


def extract_subject_ou(designated: str) -> str | None:
    m = SUBJECT_OU_RE.search(designated)
    if not m:
        return None
    return m.group(1) or m.group(2)


def _read_regular_file_bytes(path: Path) -> bytes:
    flags = os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0)
    fd = os.open(path, flags)
    try:
        st = os.fstat(fd)
        if not stat.S_ISREG(st.st_mode):
            raise ValueError(f"{path} is not a regular file")
        with os.fdopen(fd, "rb", closefd=False) as handle:
            return handle.read()
    finally:
        os.close(fd)


def inspect_app_bundle(
    app_path: Path,
    runner: CodesignRunner = default_codesign_runner,
    *,
    codesign_bin: str | None = None,
) -> tuple[BundleInspection | None, list[str]]:
    errors: list[str] = []
    if codesign_bin is not None:
        runner = make_codesign_runner(codesign_bin)

    try:
        app_st = os.lstat(app_path)
    except OSError:
        return None, [f"{app_path}: app bundle directory does not exist"]
    if stat.S_ISLNK(app_st.st_mode):
        return None, [f"{app_path}: refusing symlink app bundle"]
    if not stat.S_ISDIR(app_st.st_mode):
        return None, [f"{app_path}: app bundle path is not a directory"]

    contents_path = app_path / "Contents"
    try:
        contents_st = os.lstat(contents_path)
    except OSError:
        return None, [f"{contents_path}: missing Contents directory"]
    if stat.S_ISLNK(contents_st.st_mode):
        return None, [f"{contents_path}: refusing symlink Contents directory"]
    if not stat.S_ISDIR(contents_st.st_mode):
        return None, [f"{contents_path}: Contents is not a directory"]

    plist_path = contents_path / "Info.plist"
    try:
        plist_st = os.lstat(plist_path)
    except OSError:
        return None, [f"{plist_path}: missing Info.plist"]
    if stat.S_ISLNK(plist_st.st_mode):
        return None, [f"{plist_path}: refusing symlink Info.plist"]
    if not stat.S_ISREG(plist_st.st_mode):
        return None, [f"{plist_path}: Info.plist is not a regular file"]

    try:
        plist_data = plistlib.loads(_read_regular_file_bytes(plist_path))
    except (plistlib.InvalidFileException, xml.parsers.expat.ExpatError, OSError, ValueError) as exc:
        return None, [f"{plist_path}: invalid Info.plist: {exc}"]
    if not isinstance(plist_data, dict):
        return None, [f"{plist_path}: Info.plist root must be a dict"]
    raw_id = plist_data.get("CFBundleIdentifier")
    if not isinstance(raw_id, str) or not raw_id.strip():
        return None, [f"{plist_path}: missing or empty CFBundleIdentifier"]
    plist_bundle_id = raw_id.strip()

    rc, out, err = runner(["--verify", "--deep", "--strict", str(app_path)])
    if rc != 0:
        detail = (err or out).strip()
        errors.append(f"{app_path}: codesign --verify --deep --strict failed (rc={rc}): {detail}")
        return None, errors

    rc, out, err = runner(["-dvv", str(app_path)])
    if rc != 0:
        detail = (err or out).strip()
        errors.append(f"{app_path}: codesign -dvv failed (rc={rc}): {detail}")
        return None, errors
    codesign_id, team_id, authorities = parse_codesign_dvv(f"{err}\n{out}")
    if not codesign_id:
        errors.append(f"{app_path}: codesign -dvv missing Identifier=")

    rc, out, err = runner(["-dr", "-", str(app_path)])
    if rc != 0:
        detail = (err or out).strip()
        errors.append(f"{app_path}: codesign -dr - failed (rc={rc}): {detail}")
        return None, errors
    designated = parse_designated_requirement(f"{out}\n{err}")
    if not designated:
        errors.append(f"{app_path}: codesign -dr - missing designated requirement")

    if errors:
        return None, errors

    return (
        BundleInspection(
            path=app_path,
            plist_bundle_id=plist_bundle_id,
            codesign_identifier=codesign_id,
            team_identifier=team_id,
            designated_requirement=designated or "",
            authorities=authorities,
        ),
        [],
    )


def _is_unset_team_id(team_id: str) -> bool:
    return not team_id or team_id.lower() == "not set"


def check_app_bundle(
    app_path: Path,
    *,
    expected_bundle_id: str = EXPECTED_BUNDLE_ID,
    expect_team_id: str | None = None,
    require_stable_tcc: bool = False,
    allow_adhoc: bool = False,
    runner: CodesignRunner = default_codesign_runner,
    codesign_bin: str | None = None,
) -> tuple[BundleInspection | None, list[str]]:
    inspection, errors = inspect_app_bundle(
        app_path,
        runner=runner,
        codesign_bin=codesign_bin,
    )
    if inspection is None:
        return None, errors

    if inspection.plist_bundle_id != expected_bundle_id:
        errors.append(
            f"{app_path}: Info.plist CFBundleIdentifier={inspection.plist_bundle_id!r}, expected {expected_bundle_id!r}"
        )
    if inspection.codesign_identifier != expected_bundle_id:
        errors.append(
            f"{app_path}: codesign Identifier={inspection.codesign_identifier!r}, expected {expected_bundle_id!r}"
        )
    adhoc_cdhash_allowed = (
        allow_adhoc
        and not require_stable_tcc
        and expect_team_id is None
        and _is_unset_team_id(inspection.team_identifier)
        and is_pure_cdhash_requirement(inspection.designated_requirement)
    )
    if not adhoc_cdhash_allowed and not has_bundle_id_anchor(
        inspection.designated_requirement, expected_bundle_id
    ):
        errors.append(
            f'{app_path}: designated requirement must anchor identifier "{expected_bundle_id}": '
            f"{inspection.designated_requirement}"
        )

    if expect_team_id is not None:
        expected_team = expect_team_id.strip()
        if _is_unset_team_id(expected_team):
            errors.append(f"--expect-team-id must be a valid Team ID, got {expect_team_id!r}")
        elif _is_unset_team_id(inspection.team_identifier):
            errors.append(
                f"{app_path}: TeamIdentifier is {inspection.team_identifier!r}, expected {expected_team!r}"
            )
        elif inspection.team_identifier != expected_team:
            errors.append(
                f"{app_path}: TeamIdentifier={inspection.team_identifier!r}, expected {expected_team!r}"
            )

    if require_stable_tcc or expect_team_id is not None:
        if _is_unset_team_id(inspection.team_identifier):
            errors.append(
                f"{app_path}: TeamIdentifier must be set for stable macOS TCC grants, got {inspection.team_identifier!r}"
            )
        if has_cdhash(inspection.designated_requirement):
            errors.append(
                f"{app_path}: designated requirement uses cdhash (invalidates TCC grants across rebuilds): "
                f"{inspection.designated_requirement}"
            )
        req_ou = extract_subject_ou(inspection.designated_requirement)
        target_ou = expect_team_id.strip() if expect_team_id is not None else inspection.team_identifier
        if not req_ou:
            errors.append(
                f"{app_path}: designated requirement must pin certificate leaf[subject.OU]: "
                f"{inspection.designated_requirement}"
            )
        elif not _is_unset_team_id(target_ou) and req_ou != target_ou:
            errors.append(
                f"{app_path}: designated requirement subject.OU={req_ou!r} does not match TeamIdentifier {target_ou!r}"
            )

    return inspection, errors


def compare_upgrade_pair(
    old_app: Path,
    new_app: Path,
    *,
    expected_bundle_id: str = EXPECTED_BUNDLE_ID,
    expect_team_id: str | None = None,
    allow_adhoc: bool = False,
    runner: CodesignRunner = default_codesign_runner,
    codesign_bin: str | None = None,
) -> list[str]:
    require_stable = not allow_adhoc
    old_info, old_errors = check_app_bundle(
        old_app,
        expected_bundle_id=expected_bundle_id,
        expect_team_id=expect_team_id,
        require_stable_tcc=require_stable,
        allow_adhoc=allow_adhoc,
        runner=runner,
        codesign_bin=codesign_bin,
    )
    new_info, new_errors = check_app_bundle(
        new_app,
        expected_bundle_id=expected_bundle_id,
        expect_team_id=expect_team_id,
        require_stable_tcc=require_stable,
        allow_adhoc=allow_adhoc,
        runner=runner,
        codesign_bin=codesign_bin,
    )
    errors = [*old_errors, *new_errors]
    if old_info is None or new_info is None:
        return errors

    if old_info.plist_bundle_id != new_info.plist_bundle_id:
        errors.append(
            f"CFBundleIdentifier drifted across upgrade: {old_info.plist_bundle_id!r} -> {new_info.plist_bundle_id!r}"
        )
    if old_info.codesign_identifier != new_info.codesign_identifier:
        errors.append(
            f"codesign Identifier drifted across upgrade: {old_info.codesign_identifier!r} -> {new_info.codesign_identifier!r}"
        )
    if old_info.team_identifier != new_info.team_identifier:
        errors.append(
            f"TeamIdentifier drifted across upgrade: {old_info.team_identifier!r} -> {new_info.team_identifier!r}"
        )
    if not allow_adhoc and (
        _is_unset_team_id(old_info.team_identifier) or _is_unset_team_id(new_info.team_identifier)
    ):
        errors.append(
            f"TeamIdentifier must be set across upgrade unless --allow-adhoc is passed "
            f"({old_info.team_identifier!r} -> {new_info.team_identifier!r})"
        )
    if old_info.designated_requirement != new_info.designated_requirement:
        errors.append(
            "designated requirement drifted across upgrade:\n"
            f"  old: {old_info.designated_requirement}\n"
            f"  new: {new_info.designated_requirement}"
        )

    return errors


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description="Verify macOS codesigning and TCC permission invariance for somewhere-desktop."
    )
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument(
        "--app",
        type=Path,
        metavar="PATH",
        help="Verify a live .app bundle's bundle ID, Team ID, and designated requirement.",
    )
    mode.add_argument(
        "--compare-upgrade",
        nargs=2,
        type=Path,
        metavar=("OLD_APP", "NEW_APP"),
        help="Verify two .app bundles preserve TCC identity across an upgrade.",
    )
    parser.add_argument(
        "--expect-team-id",
        default=None,
        help="Require TeamIdentifier and designated leaf[subject.OU] to match this Team ID.",
    )
    parser.add_argument(
        "--require-stable-tcc",
        action="store_true",
        help="Reject ad-hoc/cdhash designated requirements and require leaf[subject.OU].",
    )
    parser.add_argument(
        "--allow-adhoc",
        action="store_true",
        help="Allow unset TeamIdentifier and cdhash requirements in --compare-upgrade.",
    )
    parser.add_argument(
        "--codesign-bin",
        default=None,
        metavar="PATH",
        help=f"Path to codesign executable (default: {DEFAULT_CODESIGN_BIN}).",
    )
    return parser


def main(argv: list[str] | None = None) -> int:
    args = build_parser().parse_args(argv)
    if args.allow_adhoc and (args.expect_team_id is not None or args.require_stable_tcc):
        print(
            "FAIL [check-codesign]: --allow-adhoc cannot be combined with --expect-team-id or --require-stable-tcc",
            file=sys.stderr,
        )
        return 1

    if args.app is not None:
        _, errors = check_app_bundle(
            args.app,
            expect_team_id=args.expect_team_id,
            require_stable_tcc=args.require_stable_tcc,
            allow_adhoc=args.allow_adhoc,
            codesign_bin=args.codesign_bin,
        )
        label = f"app {args.app}"
    elif args.compare_upgrade is not None:
        old_app, new_app = args.compare_upgrade
        errors = compare_upgrade_pair(
            old_app,
            new_app,
            expect_team_id=args.expect_team_id,
            allow_adhoc=args.allow_adhoc,
            codesign_bin=args.codesign_bin,
        )
        label = f"upgrade {old_app} -> {new_app}"
    else:
        if (
            args.expect_team_id is not None
            or args.require_stable_tcc
            or args.allow_adhoc
            or args.codesign_bin is not None
        ):
            print(
                "FAIL [check-codesign]: --expect-team-id, --require-stable-tcc, --allow-adhoc, and --codesign-bin require --app or --compare-upgrade",
                file=sys.stderr,
            )
            return 1
        root = Path(__file__).resolve().parent.parent
        errors = check_static_repo(root)
        label = EXPECTED_BUNDLE_ID

    if errors:
        for err in errors:
            print(f"FAIL [check-codesign]: {err}", file=sys.stderr)
        return 1

    print(f"check-codesign: ok ({label})")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
