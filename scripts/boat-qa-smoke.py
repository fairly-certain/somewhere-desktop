#!/usr/bin/env python3
"""Reusable Boat desktop QA smoke script for somewhere-desktop.

Run inside a provisioned Boat sandbox via:
    somewhere/tools/scripts/boat-desktop-qa.py run <machine> \
        --app somewhere-desktop --with-swd --script scripts/boat-qa-smoke.py --out <dir>

Covers:
1. Headless fixture scene snapshots (asserts zero crashes and non-empty PNGs).
2. Fresh-host live swd onboarding (single bootstrap card, info toast, modal Escape
   dismissal, Diagnostics Check daemon + live daemon socket verification,
   deduplicated Build SHA, compact 900x600 geometry audit).
3. Isolated provider-backed swd phase opening the real `+ New machine` creation form
   (empty submit validation, valid submit verified against real daemon state/log
   rather than UI-only toast heuristics, Escape dismissal, and geometry audit).
4. Offline 900x600 mode (asserts redundant daemon-unreachable toast suppression).
"""

from __future__ import annotations

import json
import os
import re
import shutil
import socket
import subprocess
import tempfile
import time
from pathlib import Path
from typing import Any

from cua_qa import CuaSession, audit_geometry

BIN = os.environ["DESKTOP_APP_BIN"]
OUT = Path(os.environ["QA_OUT_DIR"])
DRIVER = os.environ["CUA_DRIVER_BIN"]

SCENE_JOBS = [
    ("vpn-form", "dark", "vpn-form_dark.png"),
    ("vpn-discover", "dark", "vpn-discover_dark.png"),
    ("machines-mobile-embedded", "dark", "machines-mobile-embedded_dark.png"),
    ("machines-controls", "dark", "machines-controls_dark.png"),
    ("federated-mesh", "dark", "federated-mesh_dark.png"),
    ("devices", "dark", "devices_dark.png"),
    ("devices-relayed", "dark", "devices-relayed_dark.png"),
    ("updates", "light", "updates_light.png"),
    ("settings-updates", "light", "settings-updates_light.png"),
    ("fleet-convergence", "dark", "fleet-convergence_dark.png"),
]

DUP_BUILD_SHA_RE = re.compile(r"\bswd\s+\S+-([0-9a-f]{7,12})\s+\1\b")
GEOMETRY_KEYS: tuple[str, ...] = (
    "duplicate_labels",
    "out_of_bounds",
    "overlapping_pairs",
    "oversized_elements",
)
REQUIRED_CHECKS: tuple[str, ...] = (
    "all_scenes_ok",
    "live_window_opened",
    "live_swd_daemon_verified",
    "single_onboarding_card",
    "info_toast_ctrl_r",
    "pair_modal_closed_by_esc",
    "lockdown_label_no_endpoint",
    "secrets_vault_closed_by_esc",
    "secrets_no_keychain_on_linux",
    "check_daemon_no_error",
    "diagnostics_build_no_dup_sha",
    "all_nonmfa_closed_by_esc",
    "compact_900x600_no_horiz_oob",
    "create_form_provider_swd_ready",
    "create_form_opened",
    "create_form_no_oob",
    "create_form_empty_rejected",
    "create_form_submit_handled",
    "create_form_closed_by_esc",
    "offline_home_no_redundant_toast",
)


def check_passed(value: Any) -> bool:
    if isinstance(value, bool):
        return value
    if isinstance(value, dict):
        return value.get("passed") is True
    return False


def labels_of(state: dict[str, Any]) -> list[str]:
    return [str(e.get("label") or "") for e in (state.get("elements") or [])]


def has_label(labels: list[str], needle: str, *, exact: bool = False) -> bool:
    if exact:
        return any(lbl == needle for lbl in labels)
    return any(needle in lbl for lbl in labels)


def normalize_geometry_audit(step: str, state: dict[str, Any]) -> dict[str, Any]:
    raw = audit_geometry(state)
    duplicate_labels = raw.get("duplicate_labels") or {}
    out_of_bounds = raw.get("out_of_bounds") or []
    overlapping_pairs = raw.get("overlapping_pairs") or []
    oversized_elements = raw.get("oversized_elements") or []
    return {
        "step": step,
        "window": raw.get("window") or {"width": 0, "height": 0},
        "element_count": int(raw.get("element_count") or 0),
        "duplicate_labels": duplicate_labels,
        "out_of_bounds": out_of_bounds,
        "overlapping_pairs": overlapping_pairs,
        "oversized_elements": oversized_elements,
        "counts": {
            "duplicate_labels": len(duplicate_labels),
            "out_of_bounds": len(out_of_bounds),
            "overlapping_pairs": len(overlapping_pairs),
            "oversized_elements": len(oversized_elements),
        },
    }


def record_geometry_audit(
    audits: list[dict[str, Any]],
    warnings: list[dict[str, Any]],
    step: str,
    state: dict[str, Any],
) -> dict[str, Any]:
    audit = normalize_geometry_audit(step, state)
    audits.append(audit)
    issues = {key: audit[key] for key in GEOMETRY_KEYS if audit[key]}
    if issues:
        warnings.append({"step": step, **issues})
    return audit


def summarize_geometry_audits(audits: list[dict[str, Any]]) -> dict[str, Any]:
    totals = {key: sum(int(a["counts"][key]) for a in audits) for key in GEOMETRY_KEYS}
    return {
        "audited_steps": len(audits),
        "totals": totals,
        "steps_with_findings": [
            a["step"] for a in audits if any(int(v) > 0 for v in a["counts"].values())
        ],
    }


def run_scene(scene: str, theme: str, filename: str) -> dict[str, Any]:
    out_png = OUT / "scenes" / filename
    out_png.parent.mkdir(parents=True, exist_ok=True)
    cmd = [BIN, "--scene", scene, "--theme", theme, "--snap", str(out_png)]
    proc = subprocess.run(cmd, capture_output=True, text=True, timeout=30)
    return {
        "scene": scene,
        "theme": theme,
        "file": str(out_png),
        "rc": proc.returncode,
        "exists": out_png.is_file() and out_png.stat().st_size > 0,
        "stderr_tail": proc.stderr[-300:],
    }


def xdo(*args: str, settle: float = 0.45) -> None:
    subprocess.run(["xdotool", *args], check=False)
    if settle > 0:
        time.sleep(settle)


def find_xwin(pid: int) -> str | None:
    for _ in range(40):
        p = subprocess.run(
            ["xdotool", "search", "--pid", str(pid)],
            capture_output=True,
            text=True,
        )
        ids = [line.strip() for line in p.stdout.splitlines() if line.strip()]
        if ids:
            return ids[-1]
        time.sleep(0.25)
    return None


def click_el_xdo(
    win_id: str, state: dict[str, Any], label: str, *, contains: bool = False
) -> dict[str, Any]:
    els = state.get("elements") or []
    matches = [
        e
        for e in els
        if (
            (label in str(e.get("label") or ""))
            if contains
            else (str(e.get("label") or "") == label)
        )
    ]
    if not matches:
        return {"found": False, "label": label, "available": labels_of(state)}
    f = matches[0].get("frame") or {}
    cx = int(f.get("x", 0)) + int(f.get("w", 0)) // 2
    cy = int(f.get("y", 0)) + int(f.get("h", 0)) // 2
    xdo("windowactivate", "--sync", win_id, settle=0.1)
    xdo("mousemove", str(cx), str(cy), settle=0.1)
    xdo("click", "1", settle=0.55)
    return {"found": True, "label": matches[0].get("label"), "xy": [cx, cy]}


def find_swd_bin() -> str | None:
    found = shutil.which("swd")
    if found:
        return found
    fallback = Path.home() / ".local" / "bin" / "swd"
    return str(fallback) if fallback.is_file() and os.access(fallback, os.X_OK) else None


def query_swd_view(sock_path: Path, view: str, timeout_s: float = 2.0) -> dict[str, Any]:
    if not sock_path.exists():
        return {"ok": False, "error": f"socket missing: {sock_path}", "rows": []}
    try:
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as sock:
            sock.settimeout(timeout_s)
            sock.connect(str(sock_path))
            req = (
                f"GET /v1/views/{view} HTTP/1.0\r\n"
                "Host: localhost\r\n"
                "X-Sw-API: 1\r\n\r\n"
            ).encode("ascii")
            sock.sendall(req)
            chunks: list[bytes] = []
            while True:
                chunk = sock.recv(65536)
                if not chunk:
                    break
                chunks.append(chunk)
        raw = b"".join(chunks).decode("utf-8", "replace")
        head, _, body = raw.partition("\r\n\r\n")
        status_line = head.splitlines()[0] if head else ""
        parts = status_line.split()
        status = int(parts[1]) if len(parts) >= 2 and parts[1].isdigit() else 0
        payload = json.loads(body) if body.strip() else {}
        rows = list(payload.get("rows") or []) if isinstance(payload, dict) else []
        return {"ok": status == 200, "status": status, "rows": rows}
    except (OSError, json.JSONDecodeError, ValueError) as exc:
        return {"ok": False, "error": f"{type(exc).__name__}: {exc}", "rows": []}


def wait_for_providers(sock_path: Path, timeout_s: float = 12.0) -> list[dict[str, Any]]:
    deadline = time.monotonic() + timeout_s
    while time.monotonic() < deadline:
        res = query_swd_view(sock_path, "providers")
        if res["ok"] and res["rows"]:
            return list(res["rows"])
        time.sleep(0.25)
    return []


def verify_live_swd_daemon() -> dict[str, Any]:
    sock_raw = os.environ.get("SW_SOCKET") or os.environ.get("SOMEWHERE_SOCKET") or ""
    sock_path = Path(sock_raw) if sock_raw else None
    if sock_path is None or not sock_path.exists():
        return {
            "passed": True,
            "with_swd": False,
            "skipped": True,
            "socket": sock_raw,
            "reason": "SW_SOCKET not present (--no-swd)",
        }
    daemon_res = query_swd_view(sock_path, "daemon")
    providers_res = query_swd_view(sock_path, "providers")
    swd_log = OUT / "swd.log"
    swd_log_bytes = swd_log.stat().st_size if swd_log.is_file() else 0
    return {
        "passed": bool(daemon_res["ok"]),
        "with_swd": True,
        "socket": str(sock_path),
        "daemon_view_ok": bool(daemon_res["ok"]),
        "daemon_status": daemon_res.get("status"),
        "daemon_rows": len(daemon_res.get("rows") or []),
        "providers_view_ok": bool(providers_res["ok"]),
        "providers_count": len(providers_res.get("rows") or []),
        "swd_log_present": swd_log.is_file(),
        "swd_log_bytes": swd_log_bytes,
    }


def _row_matches_any(row: dict[str, Any], needles: tuple[str, ...]) -> bool:
    blob = json.dumps(row, sort_keys=True).lower()
    return any(needle.lower() in blob for needle in needles)


def inspect_swd_create_outcome(
    sock_path: Path,
    log_path: Path,
    machine_name: str,
    *,
    base_decisions_count: int,
    base_operations_count: int,
    base_log_size: int,
    timeout_s: float = 4.0,
) -> dict[str, Any]:
    """Inspect real swd state and log output after submitting the create-machine form."""
    needles = ("machine.create", machine_name)
    deadline = time.monotonic() + timeout_s
    last_snapshot: dict[str, Any] = {
        "daemon_outcome_observed": False,
        "outcome_kind": "none",
        "decisions_count": 0,
        "matching_decisions": [],
        "operations_count": 0,
        "matching_operations": [],
        "matching_machines": [],
        "matching_issues": [],
        "log_delta_bytes": 0,
        "log_matched": False,
    }

    while True:
        decisions = query_swd_view(sock_path, "decisions")
        operations = query_swd_view(sock_path, "operations")
        machines = query_swd_view(sock_path, "machines")
        issues = query_swd_view(sock_path, "issues")

        decision_rows = list(decisions.get("rows") or [])
        operation_rows = list(operations.get("rows") or [])
        machine_rows = list(machines.get("rows") or [])
        issue_rows = list(issues.get("rows") or [])

        matching_decisions = [r for r in decision_rows if _row_matches_any(r, needles)]
        matching_operations = [r for r in operation_rows if _row_matches_any(r, needles)]
        matching_machines = [r for r in machine_rows if _row_matches_any(r, (machine_name,))]
        matching_issues = [
            r for r in issue_rows if _row_matches_any(r, (machine_name, "nonexistent-fc.sock"))
        ]

        log_delta = ""
        log_delta_bytes = 0
        if log_path.is_file():
            raw_bytes = log_path.read_bytes()
            delta_bytes = raw_bytes[base_log_size:]
            log_delta_bytes = len(delta_bytes)
            log_delta = delta_bytes.decode("utf-8", "replace")
        log_lower = log_delta.lower()
        log_matched = any(
            token in log_lower
            for token in ("machine.create", machine_name.lower(), "nonexistent-fc.sock", "/v1/intents")
        )

        outcome_kind = "none"
        if matching_decisions or len(decision_rows) > base_decisions_count:
            outcome_kind = "daemon_decision"
        elif matching_operations or len(operation_rows) > base_operations_count:
            outcome_kind = "daemon_operation"
        elif matching_machines:
            outcome_kind = "daemon_machine"
        elif matching_issues:
            outcome_kind = "daemon_issue"
        elif log_matched:
            outcome_kind = "daemon_log"

        last_snapshot = {
            "daemon_outcome_observed": outcome_kind != "none",
            "outcome_kind": outcome_kind,
            "decisions_view_ok": bool(decisions.get("ok")),
            "decisions_count": len(decision_rows),
            "matching_decisions": matching_decisions[:5],
            "operations_view_ok": bool(operations.get("ok")),
            "operations_count": len(operation_rows),
            "matching_operations": matching_operations[:5],
            "matching_machines": matching_machines[:5],
            "matching_issues": matching_issues[:5],
            "log_delta_bytes": log_delta_bytes,
            "log_matched": log_matched,
            "log_delta_tail": log_delta[-400:],
        }
        if last_snapshot["daemon_outcome_observed"] or time.monotonic() >= deadline:
            return last_snapshot
        time.sleep(0.25)


def start_provider_swd(tmp_dir: Path) -> tuple[subprocess.Popen[bytes], Path, Any, Path]:
    swd_bin = find_swd_bin()
    if not swd_bin:
        raise RuntimeError("swd binary not found (run boat-desktop-qa.py with --with-swd)")

    cfg_dir = tmp_dir / "cfg" / "somewhere"
    home_cfg_dir = tmp_dir / ".config" / "somewhere"
    state_dir = tmp_dir / "state"
    cfg_dir.mkdir(parents=True, exist_ok=True)
    home_cfg_dir.mkdir(parents=True, exist_ok=True)
    state_dir.mkdir(parents=True, exist_ok=True)

    sock_path = tmp_dir / "swd-prov.sock"
    nonexistent_fc = tmp_dir / "nonexistent-fc.sock"
    cfg_path = cfg_dir / "config.toml"
    cfg_text = (
        "[[instances]]\n"
        'id = "local"\n'
        'kind = "firecracker"\n'
        f'configuration = {{ socket = "{nonexistent_fc}" }}\n'
    )
    cfg_path.write_text(cfg_text)
    (home_cfg_dir / "config.toml").write_text(cfg_text)

    log_path = OUT / "swd-prov.log"
    log_file = open(log_path, "wb")
    env = os.environ.copy()
    env.update(
        {
            "HOME": str(tmp_dir),
            "XDG_CONFIG_HOME": str(tmp_dir / "cfg"),
            "XDG_STATE_HOME": str(state_dir),
            "XDG_RUNTIME_DIR": str(tmp_dir),
        }
    )
    proc = subprocess.Popen(
        [
            swd_bin,
            "--foreground",
            "--socket",
            str(sock_path),
            "--config",
            str(cfg_path),
        ],
        env=env,
        stdout=log_file,
        stderr=log_file,
    )
    return proc, sock_path, log_file, log_path


def run_fresh_host_phase(
    cua: CuaSession,
    checks: dict[str, Any],
    geometry_audits: list[dict[str, Any]],
    geometry_warnings: list[dict[str, Any]],
) -> list[dict[str, Any]]:
    steps: list[dict[str, Any]] = []
    live_daemon = verify_live_swd_daemon()
    checks["live_swd_daemon_verified"] = live_daemon
    steps.append({"step": "live_swd_daemon", **live_daemon})

    live_log = open(OUT / "live.log", "w")
    proc = subprocess.Popen([BIN, "--theme", "dark"], stdout=live_log, stderr=live_log)
    try:
        win_id = find_xwin(proc.pid)
        if not win_id:
            checks["live_window_opened"] = False
            return [*steps, {"step": "open_window", "found": False}]
        checks["live_window_opened"] = True
        time.sleep(1.8)
        xdo("windowmove", "--sync", win_id, "0", "0", settle=0.2)
        xdo("windowsize", "--sync", win_id, "1120", "720", settle=0.6)

        # Machines: + New machine (verify single onboarding card)
        xdo("windowactivate", "--sync", win_id, "key", "--clearmodifiers", "ctrl+2", settle=0.6)
        s = cua.snapshot(proc.pid)
        r_new = click_el_xdo(win_id, s, "New machine", contains=True)
        s_new = cua.snapshot(proc.pid, screenshot_out=str(OUT / "live_01_machines_new_single.png"))
        new_labels = labels_of(s_new)
        docker_btns = sum(1 for lbl in new_labels if "Enable local Docker" in lbl)
        checks["single_onboarding_card"] = docker_btns == 1
        steps.append(
            {
                "step": "machines_new_single",
                "click": r_new,
                "docker_btns": docker_btns,
                "labels": new_labels,
            }
        )

        # Ctrl+R -> check info toast bottom-right
        xdo("windowactivate", "--sync", win_id, "key", "--clearmodifiers", "Escape", settle=0.35)
        xdo("windowactivate", "--sync", win_id, "key", "--clearmodifiers", "ctrl+r", settle=0.4)
        s_toast = cua.snapshot(proc.pid, screenshot_out=str(OUT / "live_02_info_toast_ctrl_r.png"))
        toast_labels = labels_of(s_toast)
        checks["info_toast_ctrl_r"] = has_label(toast_labels, "Dismiss notification")
        steps.append({"step": "info_toast_ctrl_r", "labels": toast_labels})

        # Devices: open Pair a device -> verify Escape closes
        xdo("windowactivate", "--sync", win_id, "key", "--clearmodifiers", "ctrl+8", settle=0.6)
        s_dev = cua.snapshot(proc.pid, screenshot_out=str(OUT / "live_03_devices_dark.png"))
        dev_audit = record_geometry_audit(geometry_audits, geometry_warnings, "live_devices", s_dev)
        r_pair = click_el_xdo(win_id, s_dev, "Pair a device", contains=True)
        s_pair_open = cua.snapshot(proc.pid, screenshot_out=str(OUT / "live_04_pair_modal_padded.png"))
        click_el_xdo(win_id, s_pair_open, "sw://pair", contains=True)
        xdo("windowactivate", "--sync", win_id, "key", "--clearmodifiers", "Escape", settle=0.5)
        s_pair_esc = cua.snapshot(proc.pid, screenshot_out=str(OUT / "live_05_pair_modal_after_esc.png"))
        pair_esc_labels = labels_of(s_pair_esc)
        checks["pair_modal_closed_by_esc"] = r_pair["found"] and not has_label(
            pair_esc_labels, "Verify and pair"
        )
        checks["lockdown_label_no_endpoint"] = not has_label(
            labels_of(s_dev), "/v1/devices/seat/lockdown"
        )
        steps.append(
            {
                "step": "pair_modal_esc",
                "audit": dev_audit,
                "open_click": r_pair,
                "open_labels": labels_of(s_pair_open),
                "after_esc_labels": pair_esc_labels,
            }
        )

        # Secrets: click Secrets in sidebar, open Connect a vault ("Add custom…") -> verify no Keychain on Linux + Escape closes
        click_el_xdo(win_id, s_pair_esc, "Secrets", contains=False)
        s_sec = cua.snapshot(proc.pid)
        r_vault = click_el_xdo(win_id, s_sec, "Add custom", contains=True)
        s_vault = cua.snapshot(proc.pid, screenshot_out=str(OUT / "live_06_secrets_vault_modal.png"))
        vault_labels = labels_of(s_vault)
        xdo("windowactivate", "--sync", win_id, "key", "--clearmodifiers", "Escape", settle=0.5)
        s_vault_esc = cua.snapshot(proc.pid)
        closed_vault = not has_label(labels_of(s_vault_esc), "Close", exact=True)
        checks["secrets_vault_closed_by_esc"] = r_vault["found"] and closed_vault
        checks["secrets_no_keychain_on_linux"] = not has_label(vault_labels, "Keychain")
        steps.append(
            {
                "step": "secrets_vault_esc",
                "click": r_vault,
                "modal_labels": vault_labels,
                "closed_by_esc": closed_vault,
            }
        )

        # Settings -> Diagnostics -> Check daemon (verify NO error toast, live daemon socket healthy, and no duplicate SHA)
        xdo("windowactivate", "--sync", win_id, "key", "--clearmodifiers", "ctrl+comma", settle=0.6)
        s_set = cua.snapshot(proc.pid)
        click_el_xdo(win_id, s_set, "Diagnostics", contains=False)
        s_diag = cua.snapshot(proc.pid)
        r_chk = click_el_xdo(win_id, s_diag, "Check daemon", contains=False)
        time.sleep(1.0)
        s_diag_after = cua.snapshot(proc.pid, screenshot_out=str(OUT / "live_07_settings_check_daemon.png"))
        diag_labels = labels_of(s_diag_after)
        no_error_toast = not has_label(diag_labels, "Something went wrong")
        post_daemon = verify_live_swd_daemon()
        daemon_ok = bool(post_daemon["passed"])
        checks["check_daemon_no_error"] = {
            "passed": bool(r_chk["found"]) and no_error_toast and daemon_ok,
            "button_clicked": bool(r_chk["found"]),
            "no_error_toast": no_error_toast,
            "with_swd": bool(post_daemon.get("with_swd")),
            "daemon_view_ok": bool(post_daemon.get("daemon_view_ok", daemon_ok)),
        }
        checks["diagnostics_build_no_dup_sha"] = not any(
            DUP_BUILD_SHA_RE.search(lbl) for lbl in diag_labels
        )
        steps.append(
            {
                "step": "check_daemon",
                "click": r_chk,
                "daemon": post_daemon,
                "labels": diag_labels,
            }
        )

        # Settings -> Approvals -> All non-MFA modal & Escape close
        click_el_xdo(win_id, s_diag_after, "Approvals", contains=False)
        s_app = cua.snapshot(proc.pid, screenshot_out=str(OUT / "live_08_settings_approvals_dark.png"))
        app_audit = record_geometry_audit(
            geometry_audits, geometry_warnings, "live_settings_approvals", s_app
        )
        click_el_xdo(win_id, s_app, "All non-MFA", contains=False)
        s_mfa = cua.snapshot(proc.pid, screenshot_out=str(OUT / "live_09_all_nonmfa_modal_dark.png"))
        mfa_labels = labels_of(s_mfa)
        modal_opened = has_label(mfa_labels, "Enable All non-MFA")
        xdo("windowactivate", "--sync", win_id, "key", "--clearmodifiers", "Escape", settle=0.5)
        s_mfa_esc = cua.snapshot(proc.pid)
        still_open = has_label(labels_of(s_mfa_esc), "Enable All non-MFA")
        checks["all_nonmfa_closed_by_esc"] = modal_opened and (not still_open)
        steps.append(
            {
                "step": "all_nonmfa_esc",
                "audit": app_audit,
                "modal_opened": modal_opened,
                "modal_labels": mfa_labels,
                "after_esc_has_confirm": still_open,
            }
        )

        # Compact 900x600 sidebar spacing & horizontal bounds check (content below y=600 is vertically scrollable)
        xdo("windowactivate", "--sync", win_id, "key", "--clearmodifiers", "ctrl+1", settle=0.5)
        xdo("windowmove", "--sync", win_id, "0", "0", settle=0.2)
        xdo("windowsize", "--sync", win_id, "900", "600", settle=0.6)
        s_900 = cua.snapshot(proc.pid, screenshot_out=str(OUT / "live_10_home_900x600_dark.png"))
        audit_900 = record_geometry_audit(
            geometry_audits, geometry_warnings, "compact_900x600", s_900
        )
        horiz_oob_900 = [
            item
            for item in audit_900["out_of_bounds"]
            if int(item["frame"].get("x", 0)) < -2
            or (int(item["frame"].get("x", 0)) + int(item["frame"].get("w", 0))) > 904
        ]
        checks["compact_900x600_no_horiz_oob"] = {
            "passed": len(horiz_oob_900) == 0
            and len(audit_900["overlapping_pairs"]) == 0
            and len(audit_900["oversized_elements"]) == 0,
            "horiz_out_of_bounds": len(horiz_oob_900),
            "out_of_bounds": audit_900["counts"]["out_of_bounds"],
            "overlapping_pairs": audit_900["counts"]["overlapping_pairs"],
            "duplicate_labels": audit_900["counts"]["duplicate_labels"],
            "oversized_elements": audit_900["counts"]["oversized_elements"],
        }
        steps.append({"step": "compact_900x600", "audit": audit_900})
    finally:
        proc.terminate()
        proc.wait(timeout=5)
        live_log.close()
    return steps


def run_create_form_phase(
    cua: CuaSession,
    checks: dict[str, Any],
    geometry_audits: list[dict[str, Any]],
    geometry_warnings: list[dict[str, Any]],
) -> list[dict[str, Any]]:
    steps: list[dict[str, Any]] = []
    with tempfile.TemporaryDirectory(prefix="sw-qa-prov-") as tmp_str:
        tmp_dir = Path(tmp_str)
        swd_proc, sock_path, swd_log, swd_log_path = start_provider_swd(tmp_dir)
        app_log = open(OUT / "create_form.log", "w")
        app_proc: subprocess.Popen[str] | None = None
        try:
            providers = wait_for_providers(sock_path, timeout_s=12.0)
            checks["create_form_provider_swd_ready"] = len(providers) > 0
            if not providers:
                return [{"step": "provider_swd", "providers": [], "sock": str(sock_path)}]

            env = os.environ.copy()
            env["HOME"] = str(tmp_dir)
            env["XDG_CONFIG_HOME"] = str(tmp_dir / "cfg")
            env["XDG_STATE_HOME"] = str(tmp_dir / "state")
            env["SW_SOCKET"] = str(sock_path)
            env["SOMEWHERE_SOCKET"] = str(sock_path)
            app_proc = subprocess.Popen(
                [BIN, "--theme", "dark"],
                stdout=app_log,
                stderr=app_log,
                env=env,
            )
            win_id = find_xwin(app_proc.pid)
            if not win_id:
                checks["create_form_opened"] = False
                return [{"step": "open_window", "found": False}]

            time.sleep(2.2)
            xdo("windowmove", "--sync", win_id, "0", "0", settle=0.2)
            xdo("windowsize", "--sync", win_id, "1120", "720", settle=0.6)
            xdo("windowactivate", "--sync", win_id, "key", "--clearmodifiers", "ctrl+2", settle=0.8)

            s_machines = cua.snapshot(app_proc.pid)
            r_new = click_el_xdo(win_id, s_machines, "New machine", contains=True)
            s_open = cua.snapshot(
                app_proc.pid, screenshot_out=str(OUT / "create_form_01_open.png")
            )
            open_labels = labels_of(s_open)
            audit_open = record_geometry_audit(
                geometry_audits, geometry_warnings, "create_form_open", s_open
            )
            form_opened = (
                r_new["found"]
                and has_label(open_labels, "Machine name")
                and has_label(open_labels, "Provider instance")
                and has_label(open_labels, "Create", exact=True)
                and not has_label(open_labels, "Enable local Docker")
            )
            checks["create_form_opened"] = form_opened
            checks["create_form_no_oob"] = {
                "passed": len(audit_open["out_of_bounds"]) == 0
                and len(audit_open["overlapping_pairs"]) == 0
                and len(audit_open["oversized_elements"]) == 0,
                "out_of_bounds": audit_open["counts"]["out_of_bounds"],
                "overlapping_pairs": audit_open["counts"]["overlapping_pairs"],
                "duplicate_labels": audit_open["counts"]["duplicate_labels"],
                "oversized_elements": audit_open["counts"]["oversized_elements"],
            }
            steps.append(
                {
                    "step": "create_form_open",
                    "click": r_new,
                    "providers_count": len(providers),
                    "audit": audit_open,
                    "labels": open_labels,
                }
            )

            # Empty submit validation check (must stay open and report error toast with Copy)
            r_empty = click_el_xdo(win_id, s_open, "Create", contains=False)
            s_empty = cua.snapshot(app_proc.pid)
            empty_labels = labels_of(s_empty)
            empty_rejected = (
                has_label(empty_labels, "Dismiss notification")
                and has_label(empty_labels, "Copy")
                and has_label(empty_labels, "Machine name")
            )
            checks["create_form_empty_rejected"] = r_empty["found"] and empty_rejected
            steps.append(
                {
                    "step": "create_form_empty_submit",
                    "click": r_empty,
                    "empty_rejected": empty_rejected,
                    "labels": empty_labels,
                }
            )

            # Clear validation toast, select local provider chip, enter name, and submit
            xdo("windowactivate", "--sync", win_id, "key", "--clearmodifiers", "Escape", settle=0.35)
            # Re-open if Escape closed the drawer instead of the toast
            s_cur = cua.snapshot(app_proc.pid)
            if not has_label(labels_of(s_cur), "Machine name"):
                click_el_xdo(win_id, s_cur, "New machine", contains=True)
                s_cur = cua.snapshot(app_proc.pid)
            click_el_xdo(win_id, s_cur, "local (firecracker", contains=True)
            s_picked = cua.snapshot(app_proc.pid)
            click_el_xdo(win_id, s_picked, "Machine name", contains=False)
            xdo("type", "--delay", "20", "smoke-vm", settle=0.3)
            s_filled = cua.snapshot(app_proc.pid)

            base_decisions_count = len(query_swd_view(sock_path, "decisions").get("rows") or [])
            base_operations_count = len(query_swd_view(sock_path, "operations").get("rows") or [])
            swd_log.flush()
            base_log_size = swd_log_path.stat().st_size if swd_log_path.is_file() else 0

            clicked_at = time.monotonic()
            r_submit = click_el_xdo(win_id, s_filled, "Create", contains=False)
            daemon_outcome = inspect_swd_create_outcome(
                sock_path,
                swd_log_path,
                "smoke-vm",
                base_decisions_count=base_decisions_count,
                base_operations_count=base_operations_count,
                base_log_size=base_log_size,
                timeout_s=4.0,
            )
            elapsed = time.monotonic() - clicked_at
            if elapsed < 1.0:
                time.sleep(1.0 - elapsed)
            s_submit = cua.snapshot(
                app_proc.pid, screenshot_out=str(OUT / "create_form_02_submit.png")
            )
            submit_labels = labels_of(s_submit)
            ui_approval_prompt = has_label(submit_labels, "Allow once")
            ui_notification = has_label(submit_labels, "Dismiss notification")
            ui_responded = ui_approval_prompt or ui_notification
            daemon_observed = bool(daemon_outcome["daemon_outcome_observed"])
            response_mode = (
                "daemon_outcome"
                if daemon_observed
                else ("ui_only" if ui_responded else "none")
            )
            checks["create_form_submit_handled"] = {
                "passed": bool(r_submit["found"]) and ui_responded and daemon_observed,
                "response_mode": response_mode,
                "daemon_outcome_observed": daemon_observed,
                "daemon_outcome_kind": daemon_outcome["outcome_kind"],
                "ui_responded": ui_responded,
                "ui_approval_prompt": ui_approval_prompt,
                "ui_notification": ui_notification,
            }
            steps.append(
                {
                    "step": "create_form_valid_submit",
                    "click": r_submit,
                    "response_mode": response_mode,
                    "daemon_outcome": daemon_outcome,
                    "labels": submit_labels,
                }
            )

            # Dismiss any remaining drawer/toast with Escape and verify clean state
            xdo("windowactivate", "--sync", win_id, "key", "--clearmodifiers", "Escape", settle=0.45)
            s_esc = cua.snapshot(
                app_proc.pid, screenshot_out=str(OUT / "create_form_03_after_esc.png")
            )
            esc_labels = labels_of(s_esc)
            if has_label(esc_labels, "Create machine"):
                xdo(
                    "windowactivate",
                    "--sync",
                    win_id,
                    "key",
                    "--clearmodifiers",
                    "Escape",
                    settle=0.45,
                )
                s_esc = cua.snapshot(
                    app_proc.pid, screenshot_out=str(OUT / "create_form_03_after_esc.png")
                )
                esc_labels = labels_of(s_esc)
            checks["create_form_closed_by_esc"] = not has_label(esc_labels, "Create machine")
            steps.append({"step": "create_form_after_esc", "labels": esc_labels})
        finally:
            if app_proc is not None:
                app_proc.terminate()
                app_proc.wait(timeout=5)
            app_log.close()
            swd_proc.terminate()
            swd_proc.wait(timeout=5)
            swd_log.close()
    return steps


def run_offline_phase(
    cua: CuaSession,
    checks: dict[str, Any],
    geometry_audits: list[dict[str, Any]],
    geometry_warnings: list[dict[str, Any]],
) -> list[dict[str, Any]]:
    off_log = open(OUT / "offline.log", "w")
    off_env = os.environ.copy()
    off_env["SW_SOCKET"] = "/tmp/nonexistent-swd-smoke.sock"
    off_env["SOMEWHERE_SOCKET"] = "/tmp/nonexistent-swd-smoke.sock"
    proc = subprocess.Popen([BIN, "--theme", "dark"], stdout=off_log, stderr=off_log, env=off_env)
    try:
        win_id = find_xwin(proc.pid)
        time.sleep(1.5)
        if win_id:
            xdo("windowmove", "--sync", win_id, "0", "0", settle=0.2)
            xdo("windowsize", "--sync", win_id, "900", "600", settle=0.6)
        s_off = cua.snapshot(proc.pid, screenshot_out=str(OUT / "offline_01_home_900x600_no_toast.png"))
        off_audit = record_geometry_audit(
            geometry_audits, geometry_warnings, "offline_home_900x600", s_off
        )
        has_toast = has_label(labels_of(s_off), "Dismiss notification")
        checks["offline_home_no_redundant_toast"] = not has_toast
        return [
            {
                "step": "offline_home_900x600",
                "audit": off_audit,
                "has_dismiss_toast": has_toast,
            }
        ]
    finally:
        proc.terminate()
        proc.wait(timeout=5)
        off_log.close()


def main() -> int:
    OUT.mkdir(parents=True, exist_ok=True)
    run_id = os.environ.get("QA_RUN_ID")
    checks: dict[str, Any] = {name: False for name in REQUIRED_CHECKS}
    geometry_audits: list[dict[str, Any]] = []
    geometry_warnings: list[dict[str, Any]] = []
    report: dict[str, Any] = {
        "run_id": run_id,
        "passed": False,
        "checks": checks,
        "failed_checks": [],
        "geometry_summary": {},
        "geometry_audits": geometry_audits,
        "geometry_warnings": geometry_warnings,
        "scenes": [],
        "live": [],
        "create_form": [],
        "offline": [],
    }

    try:
        # 1. Headless fixture scenes
        for scene, theme, fn in SCENE_JOBS:
            report["scenes"].append(run_scene(scene, theme, fn))
        checks["all_scenes_ok"] = len(report["scenes"]) == len(SCENE_JOBS) and all(
            s["rc"] == 0 and s["exists"] for s in report["scenes"]
        )

        cua = CuaSession(DRIVER, session="sw-smoke")
        cua.start()
        try:
            # 2. Fresh-host live swd onboarding & modal checks
            report["live"] = run_fresh_host_phase(
                cua, checks, geometry_audits, geometry_warnings
            )
            # 3. Isolated provider-backed swd phase for real machine creation form
            report["create_form"] = run_create_form_phase(
                cua, checks, geometry_audits, geometry_warnings
            )
            # 4. Offline 900x600 suppression check
            report["offline"] = run_offline_phase(
                cua, checks, geometry_audits, geometry_warnings
            )
        finally:
            cua.end()
    except Exception as exc:  # noqa: BLE001
        report["error"] = f"{type(exc).__name__}: {exc}"
    finally:
        report["geometry_summary"] = summarize_geometry_audits(geometry_audits)
        failed = [
            name
            for name in dict.fromkeys((*REQUIRED_CHECKS, *checks.keys()))
            if not check_passed(checks.get(name))
        ]
        report["failed_checks"] = failed
        report["passed"] = ("error" not in report) and bool(checks) and not failed
        (OUT / "report.json").write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")

    print(json.dumps({"passed": report["passed"], "failed_checks": report["failed_checks"]}))
    return 0 if report["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
