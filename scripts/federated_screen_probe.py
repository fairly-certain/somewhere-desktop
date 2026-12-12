"""View a synthetic test card through two enrolled daemons. Never request input."""

import argparse
import hashlib
import http.client
import itertools
import json
import math
import os
import re
import select
import socket
import subprocess
import tempfile
import time
from pathlib import Path

CARRIERS = (
    "direct_lan",
    "tailscale_direct",
    "tailscale_relay",
    "iroh_direct",
    "iroh_relay",
)


class Failure(Exception):
    """Only fixed codes and bounded daemon reason codes reach stdout."""


def require(condition, reason):
    if not condition:
        raise Failure(reason)


def digest(value):
    require(isinstance(value, str) and value.strip(), "missing_identity")
    return hashlib.sha256(value.encode()).hexdigest()


class Daemon(http.client.HTTPConnection):
    def connect(self):
        self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.sock.settimeout(self.timeout)
        self.sock.connect(str(Path.home() / ".local/state/somewhere/sw-api.sock"))


def rpc(path, body=None, *, timeout=10):
    conn = Daemon("localhost", timeout=timeout)
    try:
        conn.request(
            "GET" if body is None else "POST",
            "/v1/devices/" + path,
            None if body is None else json.dumps(body),
            {"X-Sw-API": "1", "Content-Type": "application/json"},
        )
        response = conn.getresponse()
        data = json.loads(response.read(2**20))
        if not 200 <= response.status < 300:
            reason = data.get("error", {}).get("reason") or data.get("reason")
            if isinstance(reason, str) and re.fullmatch(r"SW_[A-Z0-9_]{1,72}", reason):
                raise Failure(reason)
            raise Failure(f"http_{response.status}")
        return data
    finally:
        conn.close()


def idle():
    seats = rpc("seats")
    require(seats.get("seat_locked_down") is False, "lockdown_or_unknown")
    require(seats["local"]["agent_running"], "agent_unavailable")
    require(not seats["local"]["descriptor"].get("active_screen_session"), "busy")
    return seats


def validate(reply, peer, sid):
    answer, grant = reply["answer"], reply["viewer_grant"]
    require(
        reply["peer"] == peer and answer["protocol_version"] == 2,
        "wrong_peer_or_version",
    )
    require(answer["source_mode"] == "synthetic", "wrong_source")
    require(answer["allow_input"] is False, "input_enabled")
    for item in (answer, grant):
        require(item.get("allow_input", False) is False, "input_enabled")
        require(item.get("source_mode", "synthetic") == "synthetic", "wrong_source")
        require(item["session_id"] == sid, "wrong_session")
        require(item["permissions"] == "view_only", "wrong_permission")
        require(item["pin_scheme"] == "spki_der_sha256_v2", "wrong_scheme")
        require(item["direction"] == "viewer_dials_host", "wrong_direction")
    for key in ("host_node_id", "host_media_node_id"):
        require(
            answer[key] == grant[key] and re.fullmatch("[a-f0-9]{64}", grant[key]),
            "wrong_pin",
        )
    require(grant["host_node_id"] != grant["host_media_node_id"], "duplicate_pin")
    return grant


def unique_object(pairs):
    result = dict(pairs)
    require(len(result) == len(pairs), "duplicate_field")
    return result


def finite(value):
    return type(value) in (float, int) and math.isfinite(value)


def metric(value):
    if isinstance(value, str):
        require(
            re.fullmatch(r"-?[0-9]+(?:\.[0-9]+)?(?:[eE][+-]?[0-9]+)?", value),
            "invalid_metric",
        )
        value = float(value)
    require(finite(value), "invalid_metric")
    return value


def diagnostic(value):
    try:
        return metric(value)
    except (Failure, OverflowError):
        return None


def check_image(report):
    require(report.get("readback_error") is False, "readback_error_or_unknown")
    require(report.get("barcode") is True, "barcode_failed_or_unavailable")
    psnr, ssim = report.get("psnr_db"), report.get("ssim")
    require(finite(psnr) and psnr >= 38, "psnr_failed_or_unavailable")
    require(finite(ssim) and 0.97 <= ssim <= 1, "ssim_failed_or_unavailable")


def timing_summary(frames, presented):
    """Matched frames only. Never subtract timestamps from different machines."""
    calls = []
    receive = []
    capture_gaps = []
    for frame in presented:
        first, call, capture = frames[frame]
        # A dropped or reordered source frame must not look like slow capture.
        if frame - 1 in presented:
            previous = frames[frame - 1][2]
            if (
                type(previous) is int
                and type(capture) is int
                and 0 < previous < capture < 2**64
            ):
                capture_gaps.append(capture - previous)
        if type(call) is not int or not 0 < call < 2**64:
            continue
        calls.append(call)
        if type(first) is int and 0 < first <= call:
            receive.append(call - first)
    calls.sort()
    gaps = [b - a for a, b in itertools.pairwise(calls)]

    def summary(samples):
        if not samples:
            return None
        samples.sort()
        return {
            "samples": len(samples),
            "p50": samples[(len(samples) - 1) // 2],
            "p95": samples[(95 * len(samples) - 1) // 100],
            "max": samples[-1],
        }

    # A missing timestamp would turn a recording gap into an apparent video stall.
    complete = len(calls) == len(presented)
    span = calls[-1] - calls[0] if complete and calls else 0
    return {
        "timed_frames": len(calls),
        "first_to_last_fps": round(len(gaps) * 1_000_000 / span, 2) if span else None,
        "present_call_gap_us": summary(gaps) if complete else None,
        "consecutive_capture_gap_us": summary(capture_gaps),
        "first_slice_to_present_call_us": summary(receive),
    }


def analyse(trace, report):
    frames, presented = {}, set()
    for line in trace:
        row = json.loads(line, object_pairs_hook=unique_object)
        if row.get("role") != "viewer":
            continue
        event, tags = row["event"], row.get("tags", {})
        if "readback_error" in tags:
            report["readback_error"] = True
            raise Failure("readback_error")
        require(event["type"] != "input_trace", "input_trace")
        if event["type"] == "session_meta":
            require("barcode" not in report, "duplicate_session_meta")
            require(
                event.get("source") in ("Synthetic Test Card", "synthetic"),
                "wrong_source",
            )
            require(tags.get("visual_required", "true") == "true", "visual_disabled")
            require(
                tags.get("readback_mode", "final_frame_only") == "final_frame_only",
                "wrong_readback",
            )
            for key, field in (
                ("handshake_ms", "handshake_ms"),
                ("time_to_first_frame_ms", "first_frame_ms"),
            ):
                value = event.get(key)
                report[field] = value if finite(value) and value >= 0 else None
            report.update(
                barcode=tags.get("visual_barcode_ok") == "true",
                psnr_db=metric(tags.get("visual_psnr_db")),
                ssim=metric(tags.get("visual_ssim")),
                luma_psnr_db=diagnostic(tags.get("visual_luma_psnr_db")),
                text_psnr_db=diagnostic(tags.get("visual_text_psnr_db")),
                text_ssim=diagnostic(tags.get("visual_text_ssim")),
                color_bar_max_err=diagnostic(tags.get("visual_color_bar_max_err")),
                mean_chroma_delta=diagnostic(tags.get("visual_mean_chroma_delta")),
                readback_error=False,
            )
        elif any(
            k in tags for k in ("visual_barcode_ok", "visual_psnr_db", "visual_ssim")
        ):
            raise Failure("unexpected_visual_evidence")
        elif event["type"] in ("frame_viewer", "frame_present"):
            frame = event["frame_id"]
            require(type(frame) is int and frame >= 0, "invalid_frame")
            if event["type"] == "frame_viewer":
                seq = event.get("last_injected_input_seq")
                require(type(seq) is int and seq == 0, "input_or_missing_metadata")
                if frame:
                    frames.setdefault(
                        frame,
                        (
                            event.get("viewer_first_slice_us"),
                            event.get("viewer_present_call_us"),
                            event.get("host_capture_ts_us"),
                        ),
                    )
            elif frame:
                presented.add(frame)
    matched = presented.intersection(frames)
    report.update(decoded=len(frames), headless_presented=len(matched))
    require(matched, "no_presented_frame")
    report["viewer_timing"] = timing_summary(frames, matched)
    report["last_injected_input_seq"] = 0
    check_image(report)


def read_ready(stream):
    # A partial line must not turn a readable pipe into an unbounded readline.
    deadline = time.monotonic() + 8
    raw = b""
    while b"\n" not in raw:
        left = deadline - time.monotonic()
        require(left > 0 and select.select([stream], [], [], left)[0], "ready_timeout")
        chunk = os.read(stream.fileno(), 4096 - len(raw))
        require(chunk, "viewer_not_ready")
        raw += chunk
    require(raw.startswith(b"PINNED_READY "), "viewer_not_ready")
    return json.loads(raw.splitlines()[0].split(b" ", 1)[1])


def hosted_card(local, peer, *, previous=None):
    """Observe only a view-only synthetic host. Never change or stop it."""
    seats = rpc("seats", timeout=3)
    require(seats.get("seat_locked_down") is False, "lockdown_or_unknown")
    seat = seats["local"]
    require(seat["daemon"] == local and seat["agent_running"] is True, "host_changed")
    current = seat["descriptor"].get("active_screen_session")
    if current is None and previous is None:
        return None
    require(
        isinstance(current, dict)
        and current.get("role") == "host"
        and current.get("source_mode") == "synthetic"
        and current.get("peer_daemon_id") == peer
        and current.get("allow_input") is False,
        "unexpected_session",
    )
    sid = digest(current.get("session_id"))
    require(previous is None or sid == previous, "session_changed")
    count = current.get("frames_sent")
    return sid, count if current.get("connected") is True and type(count) is int else 0


def wait_for_card(local, peer):
    deadline = time.monotonic() + 20
    sid = None
    while time.monotonic() < deadline:
        sample = hosted_card(local, peer, previous=sid)
        if sample:
            sid, count = sample
            if count > 0:
                return sid, count
        time.sleep(0.25)
    raise Failure("card_timeout")


def viewer(target, report, *, reciprocal=False):
    seats = idle()
    peers = [p for p in seats["peers"] if digest(p["daemon"]) == target]
    require(
        len(peers) == 1 and peers[0]["reachable"] and peers[0]["agent_running"],
        "peer_unavailable",
    )
    peer = peers[0]["daemon"]
    report.update(
        peer_sha256=digest(peer), viewer_sha256=digest(seats["local"]["daemon"])
    )
    require(report["viewer_sha256"] != target, "self_target")
    path = peers[0].get("network_path_kind")
    report["diagnostic_route"] = (
        path
        if path
        in ("tailscale_direct", "direct_lan", "derp_relay", "tailscale_peer_relay")
        else None
    )
    if reciprocal:
        report["stage"] = "waiting_for_card"
        local = seats["local"]["daemon"]
        hosted, initial = wait_for_card(local, peer)
        # Stagger the two short probes so the first direction normally stops first.
        time.sleep(1)
    with tempfile.TemporaryDirectory() as tmp:
        trace = Path(tmp) / "trace.jsonl"
        cmd = [
            "plugged-in-bench",
            "session-e2e",
            "--role",
            "viewer",
            "--pinned",
            "--direction",
            "viewer-dials-host",
            "--source",
            "synthetic",
            "--workload",
            "static_idle",
            "--duration-s",
            "5",
            "--readback-mode",
            "final_frame_only",
            "--trace-out",
            str(trace),
        ]
        with subprocess.Popen(
            cmd,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
        ) as proc:
            try:
                ready = read_ready(proc.stdout)
                if reciprocal:
                    _, count = hosted_card(local, peer, previous=hosted)
                    require(count > initial, "host_not_advancing")
                    report["hosting_at_start_sha256"] = hosted
                report["stage"] = "start"
                start = time.monotonic()
                reply = rpc(
                    "screen/start",
                    {
                        "peer": peer,
                        "source_mode": "synthetic",
                        "allow_input": False,
                        "permissions": "view_only",
                        "viewer_node_id": ready["control_node_id"],
                        "viewer_media_node_id": ready["media_node_id"],
                        "pin_scheme": "spki_der_sha256_v2",
                        "direction": "viewer_dials_host",
                    },
                )
                sid = reply["session_id"]
                require(isinstance(sid, str) and sid.strip(), "missing_session")
                try:
                    report.update(
                        session_sha256=digest(sid),
                        stage="grant",
                        start_ms=round((time.monotonic() - start) * 1000),
                    )
                    grant = validate(reply, peer, sid)
                    report.update(
                        stage="viewer",
                        source_mode="synthetic",
                        permissions="view_only",
                        allow_input=False,
                    )
                    proc.communicate(json.dumps(grant).encode() + b"\n", timeout=18)
                    require(proc.returncode == 0, "viewer_failed")
                    report["stage"] = "trace"
                    with trace.open() as stream:
                        analyse(stream, report)
                finally:
                    report["stop_acknowledged"] = False
                    report["stop_session_sha256"] = digest(sid)
                    stop = rpc("screen/stop", {"peer": peer, "session_id": sid})
                    require(
                        stop.get("message") == "Screen sharing stopped cleanly"
                        and stop.get("stopped_session_id", sid) == sid
                        and "error" not in stop,
                        "stop_unconfirmed",
                    )
                    report["stop_acknowledged"] = True
            finally:
                if proc.poll() is None:
                    proc.kill()


def witness(report):
    """Observe the host independently. Never issue a stop or other mutation here."""
    host = idle()["local"]["daemon"]
    print(json.dumps({"ready": True, "peer_sha256": digest(host)}), flush=True)
    start = time.monotonic()
    report.update(
        stage="waiting", peer_sha256=digest(host), carriers=[], released=False
    )
    while time.monotonic() - start < 45:
        time.sleep(0.35)
        remaining = 45 - (time.monotonic() - start)
        require(remaining > 0, "host_timeout")
        seats = rpc("seats", timeout=min(remaining, 3))
        local = seats["local"]
        require(
            local["daemon"] == host and local["agent_running"] is True, "host_changed"
        )
        current = local["descriptor"].get("active_screen_session")
        elapsed = round((time.monotonic() - start) * 1000)
        if current is None:
            if "session_sha256" not in report:
                continue
            report.update(released=True, released_ms=elapsed)
            require(report["carriers"], "no_live_carrier")
            return
        require(
            current["role"] == "host"
            and current["source_mode"] == "synthetic"
            and current["allow_input"] is False,
            "unexpected_session",
        )
        sid = digest(current["session_id"])
        require(report.setdefault("session_sha256", sid) == sid, "session_changed")
        viewer_id = digest(current.get("peer_daemon_id"))
        require(
            report.setdefault("viewer_sha256", viewer_id) == viewer_id, "viewer_changed"
        )
        report.update(source_mode="synthetic", allow_input=False)
        report.setdefault("observed_ms", elapsed)
        report["stage"] = "observing"
        count = current.get("frames_sent")
        if current.get("connected") is True and type(count) is int and count > 0:
            report["frames_sent"] = count
            kind = current.get("carrier_tier", {}).get("kind")
            if kind in CARRIERS and kind not in report["carriers"]:
                report["carriers"].append(kind)
    raise Failure("host_timeout")


def records(path):
    # Reject pipes and oversized files before parsing untrusted local evidence.
    file = Path(path)
    require(file.is_file(), "invalid_file")
    with file.open("rb") as stream:
        raw = stream.read(65537)
    require(len(raw) <= 65536, "oversized_file")
    rows = [
        json.loads(line, object_pairs_hook=unique_object)
        for line in raw.splitlines()
        if line.strip()
    ]
    require(all(isinstance(row, dict) for row in rows), "invalid_record")
    return rows


def compare(witness_path, viewer_path):
    host_rows, viewer_rows = records(witness_path), records(viewer_path)
    require(len(host_rows) in (1, 2) and len(viewer_rows) == 1, "wrong_record_count")
    host, viewer = host_rows[-1], viewer_rows[0]
    if len(host_rows) == 2:
        ready = host_rows[0]
        require(
            ready.get("ready") is True
            and ready.get("peer_sha256") == host.get("peer_sha256")
            and set(ready) == {"ready", "peer_sha256"},
            "wrong_readiness",
        )
    for row, role in ((host, "host"), (viewer, "viewer")):
        require(row.get("schema") == f"synthetic_{role}.v1", "wrong_schema")
        require(
            row.get("passed") is True
            and row.get("stage") == "complete"
            and "error" not in row,
            f"{role}_incomplete",
        )
        require(
            row.get("source_mode") == "synthetic" and row.get("allow_input") is False,
            "unsafe_session",
        )
    for key in ("peer_sha256", "viewer_sha256", "session_sha256"):
        value = host.get(key)
        require(
            isinstance(value, str)
            and re.fullmatch("[0-9a-f]{64}", value)
            and value == viewer.get(key),
            f"mismatch_{key}",
        )
    require(host["peer_sha256"] != host["viewer_sha256"], "self_target")
    require(
        viewer.get("permissions") == "view_only"
        and host.get("permissions", "view_only") == "view_only",
        "wrong_permission",
    )
    seq = viewer.get("last_injected_input_seq")
    require(type(seq) is int and seq == 0, "input_or_missing_metadata")
    sent, decoded, presented = (
        host.get("frames_sent"),
        viewer.get("decoded"),
        viewer.get("headless_presented"),
    )
    require(
        all(type(n) is int and n > 0 for n in (sent, decoded, presented))
        and presented <= decoded,
        "invalid_frames",
    )
    carriers = host.get("carriers")
    require(
        isinstance(carriers, list)
        and carriers
        and all(kind in CARRIERS for kind in carriers),
        "no_live_carrier",
    )
    check_image(viewer)
    require(
        viewer.get("stop_acknowledged") is True
        and viewer.get("stop_session_sha256") == host["session_sha256"],
        "stop_unconfirmed",
    )
    observed, released = host.get("observed_ms"), host.get("released_ms")
    require(
        host.get("released") is True
        and type(observed) is int
        and type(released) is int
        and 0 <= observed < released,
        "release_unconfirmed",
    )
    return viewer


def compare_reciprocal(host_a, viewer_b, host_b, viewer_a):
    first = compare(host_a, viewer_b)
    second = compare(host_b, viewer_a)
    require(
        first["viewer_sha256"] == second["peer_sha256"]
        and first["peer_sha256"] == second["viewer_sha256"]
        and first["session_sha256"] != second["session_sha256"]
        and second.get("hosting_at_start_sha256") == first["session_sha256"],
        "unmatched_return_view",
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument(
        "--witness",
        action="store_true",
        help="observe the host seat for up to 45 seconds",
    )
    mode.add_argument("--peer-sha256", help="SHA-256 of the host daemon ID")
    mode.add_argument(
        "--return-to-sha256",
        help="from idle, wait for this peer to view our synthetic card before opening theirs",
    )
    mode.add_argument(
        "--compare-reciprocal",
        nargs=4,
        metavar=("HOST_A", "VIEWER_B", "HOST_B", "VIEWER_A"),
        help="check the first pair and its return view offline",
    )
    mode.add_argument(
        "--compare",
        nargs=2,
        metavar=("WITNESS", "VIEWER"),
        help="compare saved JSON reports offline",
    )
    args = parser.parse_args()
    if args.compare or args.compare_reciprocal:
        reasons = []
        try:
            if args.compare:
                compare(*args.compare)
            else:
                compare_reciprocal(*args.compare_reciprocal)
        except Failure as err:
            reasons.append(str(err))
        except (OSError, ValueError, RecursionError, OverflowError):
            reasons.append("invalid_evidence")
        print(
            json.dumps(
                {
                    "schema": "synthetic_pair.v1"
                    if args.compare
                    else "synthetic_reciprocal.v1",
                    "passed": not reasons,
                    "reasons": reasons,
                }
            )
        )
        return int(bool(reasons))
    report = {"schema": "synthetic_viewer.v1", "stage": "preflight", "passed": False}
    try:
        if args.witness:
            report["schema"] = "synthetic_host.v1"
            witness(report)
        elif args.return_to_sha256 is not None:
            viewer(args.return_to_sha256, report, reciprocal=True)
        else:
            viewer(args.peer_sha256, report)
        report.update(stage="complete", passed=True)
    except Failure as err:
        report["error"] = str(err)
    except (
        OSError,
        OverflowError,
        RecursionError,
        ValueError,
        TypeError,
        KeyError,
        AttributeError,
        http.client.HTTPException,
        subprocess.TimeoutExpired,
    ) as err:
        report["error"] = type(err).__name__
    print(json.dumps(report))
    return int(not report["passed"])


if __name__ == "__main__":
    raise SystemExit(main())
