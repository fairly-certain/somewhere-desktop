"""View a synthetic test card through two enrolled daemons. Never request input."""

import argparse
import hashlib
import http.client
import json
import re
import select
import socket
import subprocess
import tempfile
import time
from pathlib import Path


class Failure(Exception):
    """Only fixed codes and bounded daemon reason codes reach stdout."""


def require(condition, reason):
    if not condition:
        raise Failure(reason)


def digest(value):
    return hashlib.sha256(value.encode()).hexdigest()


class Daemon(http.client.HTTPConnection):
    def connect(self):
        self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.sock.settimeout(self.timeout)
        self.sock.connect(str(Path.home() / ".local/state/somewhere/sw-api.sock"))


def rpc(path, body=None):
    conn = Daemon("localhost", timeout=15)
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


def analyse(trace, report):
    frames, presented = set(), set()
    for line in trace:
        row = json.loads(line)
        if row.get("role") != "viewer":
            continue
        event = row["event"]
        if event["type"] == "session_meta":
            report["handshake_ms"] = event.get("handshake_ms")
            report["first_frame_ms"] = event.get("time_to_first_frame_ms")
            report["barcode"] = {"true": True, "false": False}.get(
                row.get("tags", {}).get("visual_barcode_ok")
            )
        elif event["type"] == "frame_viewer" and event["frame_id"]:
            require(
                event.get("last_injected_input_seq") == 0, "input_or_missing_metadata"
            )
            frames.add(event["frame_id"])
        elif event["type"] == "frame_present":
            presented.add(event["frame_id"])
    report.update(decoded=len(frames), headless_presented=len(frames & presented))
    require(frames & presented, "no_presented_frame")
    require(report.get("barcode") is True, "barcode_failed_or_unavailable")


def viewer(target, report):
    seats = idle()
    peers = [p for p in seats["peers"] if digest(p["daemon"]) == target]
    require(
        len(peers) == 1 and peers[0]["reachable"] and peers[0]["agent_running"],
        "peer_unavailable",
    )
    peer = peers[0]["daemon"]
    path = peers[0].get("network_path_kind")
    report["diagnostic_route"] = (
        path
        if path
        in ("tailscale_direct", "direct_lan", "derp_relay", "tailscale_peer_relay")
        else None
    )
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
                require(select.select([proc.stdout], [], [], 12)[0], "ready_timeout")
                raw = proc.stdout.readline(4096)
                require(raw.startswith(b"PINNED_READY "), "viewer_not_ready")
                ready = json.loads(raw.split(b" ", 1)[1])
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
                    report["stage"] = "viewer"
                    proc.communicate(json.dumps(grant).encode() + b"\n", timeout=25)
                    require(proc.returncode == 0, "viewer_failed")
                    report["stage"] = "trace"
                    with trace.open() as stream:
                        analyse(stream, report)
                finally:
                    report["stop_acknowledged"] = False
                    rpc("screen/stop", {"peer": peer, "session_id": sid})
                    report["stop_acknowledged"] = True
            finally:
                if proc.poll() is None:
                    proc.kill()


def witness(report):
    """Observe the host independently. Never issue a stop or other mutation here."""
    host = idle()["local"]["daemon"]
    print(json.dumps({"ready": True, "peer_sha256": digest(host)}), flush=True)
    start = time.monotonic()
    report.update(stage="waiting", carriers=[], released=False)
    while time.monotonic() - start < 45:
        time.sleep(0.35)
        seats = rpc("seats")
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
        report.setdefault("observed_ms", elapsed)
        report["stage"] = "observing"
        count = current.get("frames_sent")
        if current.get("connected") is True and type(count) is int and count > 0:
            report["frames_sent"] = count
            kind = current.get("carrier_tier", {}).get("kind")
            if (
                kind
                in (
                    "direct_lan",
                    "tailscale_direct",
                    "tailscale_relay",
                    "iroh_direct",
                    "iroh_relay",
                )
                and kind not in report["carriers"]
            ):
                report["carriers"].append(kind)
    raise Failure("host_timeout")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument(
        "--witness",
        action="store_true",
        help="observe the host seat for up to 45 seconds",
    )
    mode.add_argument("--peer-sha256", help="SHA-256 of the host daemon ID")
    args = parser.parse_args()
    report = {"schema": "synthetic_viewer.v1", "stage": "preflight", "passed": False}
    try:
        if args.witness:
            report["schema"] = "synthetic_host.v1"
            witness(report)
        else:
            viewer(args.peer_sha256, report)
        report.update(stage="complete", passed=True)
    except Failure as err:
        report["error"] = str(err)
    except (
        OSError,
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
