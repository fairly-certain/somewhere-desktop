"""Measure the live Somewhere renderer using an enrolled, view-only display connection."""

import argparse
import hashlib
import itertools
import json
import math
import os
import queue
import re
import shlex
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

from federated_screen_probe import CARRIERS, Failure, digest, idle, require, rpc

PHASES = ("scroll", "typing", "cursor", "move_resize", "video")
DIAGNOSTIC_PHASES = ("scroll", "cursor")


def check_idle_input():
    if sys.platform == "darwin":
        cmd = ["ioreg", "-r", "-d", "1", "-c", "IOHIDSystem"]
        pattern, scale = r'"HIDIdleTime" = (\d+)', 1_000_000_000
    else:
        cmd = [
            "busctl",
            "--user",
            "call",
            "org.gnome.Mutter.IdleMonitor",
            "/org/gnome/Mutter/IdleMonitor/Core",
            "org.gnome.Mutter.IdleMonitor",
            "GetIdletime",
        ]
        pattern, scale = r"^t (\d+)", 1000
    output = subprocess.run(cmd, check=False, capture_output=True, text=True, timeout=3)
    sample = re.search(pattern, output.stdout)
    require(output.returncode == 0 and sample, "idle_unknown")
    require(int(sample[1]) >= 30 * scale, "recent_input")


def host_trace(client, session):
    proc = subprocess.run(
        [client, "--host-frame-timings"],
        check=False,
        input=session + "\n",
        capture_output=True,
        text=True,
        timeout=10,
    )
    require(proc.returncode == 0, "host_trace_unavailable")
    return json.loads(proc.stdout)


def agent_identity():
    service = subprocess.run(
        [
            "systemctl",
            "--user",
            "show",
            "plugged-in-agent.service",
            "--property=MainPID",
            "--value",
        ],
        capture_output=True,
        text=True,
        timeout=3,
        check=False,
    )
    pid = service.stdout.strip()
    require(
        service.returncode == 0 and pid.isdecimal() and int(pid) > 0,
        "missing_agent_pid",
    )
    with Path(f"/proc/{pid}/exe").open("rb") as f:
        return pid, hashlib.file_digest(f, "sha256").hexdigest()


def witness(local, viewer_hash, grant):
    seat = rpc("seats")["local"]
    active = seat["descriptor"].get("active_screen_session") or {}
    require(
        seat["daemon"] == local
        and seat["agent_running"] is True
        and active.get("role") == "host"
        and active.get("connected") is True
        and active.get("source_mode") == "display"
        and active.get("allow_input") is False
        and digest(active.get("peer_daemon_id")) == viewer_hash
        and digest(active.get("session_id")) == grant["session_sha256"],
        "wrong_session",
    )
    return active


def read_output(pipe, messages):
    try:
        for line in pipe:
            if line.startswith("SW_BENCH "):
                messages.put(json.loads(line[9:]))
    except ValueError:
        messages.put({"error": "viewer_error"})
    finally:
        messages.put({"error": "viewer_closed"})


def receive(messages, workspace, timeout, check=True):
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        workspace.pump()
        if check:
            workspace.check()
        try:
            msg = messages.get(timeout=0.01)
        except queue.Empty:
            continue
        if "error" in msg:
            raise Failure(
                msg["error"]
                if msg["error"]
                in {
                    "no_gpu_frame",
                    "viewer_closed",
                    "start_failed",
                    "start_rejected",
                    "viewer_state_changed",
                    "viewer_not_foreground",
                    "recent_input",
                }
                else "viewer_error"
            )
        return msg
    raise Failure("viewer_timeout")


def send(proc, line):
    proc.stdin.write(line + "\n")
    proc.stdin.flush()


def trial(args, report):
    from window_workload import Workspace

    require(shutil.which(args.host_client), "missing_host_client")
    check_idle_input()
    seats = idle()
    identity = agent_identity()
    report.update(
        host_agent_sha256=identity[1],
        host_load_1m=os.getloadavg()[0],
        host_cpus=os.cpu_count(),
    )
    local = seats["local"]["daemon"]
    desc = seats["local"]["descriptor"]
    require(len(desc["topology"]["displays"]) == 1, "single_display_required")
    require(
        any(
            s["mode"] == "display" and s["readiness"] == "ready"
            for s in desc["sources"]
        ),
        "host_capture_not_ready",
    )
    require(shutil.which("ffmpeg"), "ffmpeg_required")
    # Matching hashes on both enrolled daemons prevent choosing a different peer on retry.
    cmd = shlex.join(
        [
            "python3",
            "-B",
            str(Path(args.viewer_dir) / "scripts/window_benchmark.py"),
            "--preflight",
            digest(local),
            "--view",
            args.view,
        ]
    )
    proc = subprocess.Popen(
        [
            "ssh",
            "-T",
            "-o",
            "BatchMode=yes",
            "-o",
            "ConnectTimeout=6",
            "--",
            args.viewer,
            cmd,
        ],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        text=True,
    )
    inbox = queue.SimpleQueue()
    threading.Thread(target=read_output, args=(proc.stdout, inbox), daemon=True).start()
    workspace = None
    session = None
    try:
        try:
            peer = inbox.get(timeout=12)
        except queue.Empty:
            raise Failure("preflight_timeout") from None
        require(peer.get("error") != "recent_input", "viewer_recent_input")
        require("viewer_sha256" in peer, "viewer_unavailable")
        viewer_hash = peer["viewer_sha256"]
        require(
            sum(
                digest(p["daemon"]) == viewer_hash
                and p["reachable"]
                and p["agent_running"]
                for p in seats["peers"]
            )
            == 1,
            "unexpected_peer",
        )
        report.update(
            viewer_binary_sha256=peer["binary_sha256"],
            host_sha256=digest(local),
            viewer_sha256=viewer_hash,
        )
        check_idle_input()
        workspace = Workspace()
        workspace.check()
        report.update(host_refresh_hz=workspace.refresh, stage="start")
        require(idle()["local"]["daemon"] == local, "host_changed")
        workspace.pump()
        workspace.check()
        send(proc, "start")
        send(proc, local)
        ready = receive(inbox, workspace, 25)
        if "attempt" in ready:
            report.update(attempt=ready["attempt"], terminal=ready["terminal"])
            receive(inbox, workspace, 3, check=False)
            raise Failure("viewer_not_ready")
        require(
            ready.get("ready") is True and ready["focus"] == (args.view == "focus"),
            "viewer_not_ready",
        )
        grant = ready["grant"]
        require(
            grant["source"] == "display" and grant["input_allowed"] is False,
            "wrong_grant",
        )
        first = witness(local, viewer_hash, grant)
        session = first["session_id"]
        require(
            ready["dimensions"] and min(ready["dimensions"]) > 0, "invalid_dimensions"
        )
        report.update(
            stage="workloads",
            dimensions=ready["dimensions"],
            session_sha256=digest(session),
            workload={},
        )

        def watch_viewer():
            if not inbox.empty():
                reply = receive(inbox, workspace, 2)
                report.update(terminal=reply["terminal"], attempt=reply["attempt"])
                receive(inbox, workspace, 3, check=False)
                raise Failure("viewer_closed")

        for name in DIAGNOSTIC_PHASES if args.diagnose else PHASES:
            report["workload"][name] = workspace.phase(
                name, args.rate, args.seconds, lambda: send(proc, "mark"), watch_viewer
            )
        workspace.pump(0.25)
        last = witness(local, viewer_hash, grant)
        require(first.get("carrier_tier") == last.get("carrier_tier"), "route_changed")
        report.update(
            stage="stop",
            host_frames=[first["frames_sent"], last["frames_sent"]],
            carrier=last.get("carrier_tier", {}).get("kind"),
        )
        send(proc, "stop")
        result = receive(inbox, workspace, 15, check=False)
        report.update(terminal=result["terminal"], attempt=result["attempt"])
        require(result["terminal"] == ["stop", True], "stop_not_confirmed")
        require(idle()["local"]["daemon"] == local, "host_not_released")
        require(result["attempt"]["grant"] == grant, "grant_changed")
        require(identity == agent_identity(), "agent_changed")
        workspace.area.close()
        workspace.pump()
        report.update(released=True)
        finished = receive(inbox, workspace, 10, check=False)
        require(finished.get("idle_viewer") == viewer_hash, "viewer_not_released")
        report.update(viewer_released=True, stage="analysis")
        try:
            host = host_trace(args.host_client, session)
        except Failure:
            host = None
        score(report, host, result, diagnose=args.diagnose)
        report.update(stage="complete", passed=True)
    finally:
        try:
            proc.stdin.close()
        except OSError:
            pass
        if workspace and "terminal" not in report:
            try:
                while True:
                    reply = receive(inbox, workspace, 12, check=False)
                    if "terminal" in reply:
                        report.update(
                            terminal=reply["terminal"], attempt=reply["attempt"]
                        )
                        break
            except Failure:
                pass
        if workspace and "released" not in report:
            try:
                report["released"] = idle()["local"]["daemon"] == local
            except (Failure, OSError):
                report["released"] = False
        try:
            proc.wait(timeout=12)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait()
        if workspace:
            workspace.area.close()
            workspace.pump()


def preflight(target, view):
    check_idle_input()
    seats = idle()
    require(
        sum(
            digest(p["daemon"]) == target and p["reachable"] and p["agent_running"]
            for p in seats["peers"]
        )
        == 1,
        "unexpected_host",
    )
    exe = Path(__file__).resolve().parents[1] / "target/release/somewhere-desktop"
    with exe.open("rb") as f:
        binary = hashlib.sha256(f.read()).hexdigest()
    print(
        "SW_BENCH "
        + json.dumps(
            {"viewer_sha256": digest(seats["local"]["daemon"]), "binary_sha256": binary}
        ),
        flush=True,
    )
    # Leave the peer line in the pipe for the viewer. No window until both ends agree.
    require(sys.stdin.buffer.raw.readline(6) == b"start\n", "cancelled")
    check_idle_input()
    require(idle()["local"]["daemon"] == seats["local"]["daemon"], "viewer_changed")
    with tempfile.TemporaryDirectory(prefix="sw-window-") as tmp:
        env = dict(os.environ, SOMEWHERE_DESKTOP_STORE=str(Path(tmp) / "benchmark.db"))
        status = subprocess.call([str(exe), "--screen-benchmark", view], env=env)
    require(status == 0, "viewer_exit")
    print(
        "SW_BENCH " + json.dumps({"idle_viewer": digest(idle()["local"]["daemon"])}),
        flush=True,
    )
    raise SystemExit(0)


def distribution(times):
    ordered = sorted(times)
    if not ordered:
        return None
    return {
        "samples": len(ordered),
        **{
            f"p{p}_ms": round(ordered[math.ceil(len(ordered) * p / 100) - 1] / 1000, 3)
            for p in (50, 95, 99)
        },
    }


def index(events, kind):
    frames = {}
    for row in events:
        event = row["event"]
        if event["type"] != kind or event["frame_id"] == 0:
            continue
        require(event["frame_id"] not in frames, "duplicate_frame")
        frames[event["frame_id"]] = row
    return frames


def score(report, host, result, *, diagnose=False):
    phases = DIAGNOSTIC_PHASES if diagnose else PHASES
    attempts = result["attempt"]
    require(
        report["terminal"] == ["stop", True]
        and report["terminal"][1] is True
        and report["released"] is True
        and report.get("viewer_released") is True,
        "missing_stop",
    )
    require(
        attempts["grant"]["session_sha256"] == report["session_sha256"]
        and attempts["grant"]["source"] == "display"
        and attempts["source_requested"] == "display"
        and attempts["input_requested"] is False
        and attempts["grant"]["input_allowed"] is False,
        "wrong_grant",
    )
    require(
        attempts["simulated_carrier"] is None
        and report["carrier"] in CARRIERS
        and (attempts["media_carrier"] or {}).get("kind") == report["carrier"],
        "unknown_route",
    )
    require(
        report["host_frames"][1] > report["host_frames"][0] > 0, "host_not_advancing"
    )
    marks = result["markers"] or []
    require(
        len(marks) == 2 * len(phases)
        and all(a < b for a, b in itertools.pairwise(marks)),
        "bad_markers",
    )
    events = result["frames"] or []
    sent = index(host or [], "frame_host")
    decoded = index(events, "frame_viewer")
    gpu = index(events, "frame_present")
    rendered = decoded.keys() & gpu.keys()
    joined = sent.keys() & rendered
    report["coverage"] = {
        "sent": len(sent),
        "decoded": len(decoded),
        "gpu": len(gpu),
        "joined": len(joined),
    }
    require(
        rendered and attempts["first_gpu_complete_us"] is not None, "missing_gpu_frames"
    )
    # Clock ping originates at the viewer. Keep the asymmetry uncertainty explicit.
    sync = []
    for row in events:
        e = row["event"]
        if e["type"] == "clock_sync":
            a, b, c, d = (
                e[k] for k in ("t1_tx_us", "t2_rx_us", "t3_tx_us", "t4_rx_us")
            )
            rtt = (d - a) - (c - b)
            if rtt > 0 and c >= b > 0 and a > 0:
                sync.append((rtt, (a + d - b - c) / 2))
    report["clock_samples"] = len(sync)
    if sync:
        rtt, offset = min(sync)
        report["min_rtt_ms"] = rtt / 1000
        report["asymmetry_bound_ms"] = rtt / 2000
    report["phases"] = {}
    windows = {}
    for i, name in enumerate(phases):
        # Exclude the transition and delayed frames from the preceding activity.
        start, end = marks[2 * i] + 250_000, marks[2 * i + 1]
        windows[name] = (start, end)
        ids = sorted(
            (f for f in rendered if start <= gpu[f]["event"]["present_ts_us"] < end),
            key=lambda f: gpu[f]["event"]["present_ts_us"],
        )
        done = [gpu[f]["event"]["present_ts_us"] for f in ids]
        gaps = [b - a for a, b in itertools.pairwise(done)]
        stages = {}
        invalid_clock = 0
        early_callbacks = 0
        for f, ts in zip(ids, done, strict=True):
            for source in (sent, decoded):
                for k, v in source.get(f, {}).get("stages_us", {}).items():
                    if type(v) is int and v >= 0:
                        stages.setdefault(k, []).append(v)
            e = decoded[f]["event"]
            first, call = e["viewer_first_slice_us"], e["viewer_present_call_us"]
            require(0 < first <= min(call, ts), "invalid_viewer_order")
            if ts >= call:
                stages.setdefault("surface_to_gpu", []).append(ts - call)
            else:
                early_callbacks += 1
            stages.setdefault("first_slice_to_gpu", []).append(ts - first)
            if f not in joined:
                continue
            origin = sent[f]["event"]["source_pts_us"]
            if sync and origin > 0:
                if origin + offset > first + rtt / 2 or origin + offset > ts:
                    invalid_clock += 1
                else:
                    stages.setdefault("estimated_source_to_gpu", []).append(
                        ts - origin - offset
                    )
        report["phases"][name] = {
            "joined_gpu_frames": len(joined.intersection(ids)),
            "viewer_gpu_frames": len(ids),
            "invalid_clock_frames": invalid_clock,
            "early_gpu_callbacks": early_callbacks,
            "window_ms": round((end - start) / 1000, 1),
            "gpu_fps": round(len(ids) * 1e6 / (end - start), 2)
            if end > start
            else None,
            "zero_copy_frames": sum(decoded[f]["event"]["zero_copy"] for f in ids),
            "gpu_gap": distribution(gaps),
            "longest_gap_ms": max(b - a for a, b in zip([start] + done, done + [end]))
            / 1000,
            "stages": {k: distribution(v) for k, v in stages.items()},
        }
    require(host is not None, "host_trace_unavailable")
    require(len(joined) == len(gpu), "unmatched_gpu_frames")
    for name, p in report["phases"].items():
        require(
            report["workload"][name]["changes"] >= 2
            and p["window_ms"] > 1000
            and p["joined_gpu_frames"] >= 2,
            "insufficient_motion",
        )
        require("encode" in p["stages"] and "decode" in p["stages"], "missing_stages")
    if diagnose:
        from window_stalls import diagnose_stalls

        report["diagnostics"] = diagnose_stalls(
            windows,
            sent,
            decoded,
            gpu,
            result.get("drops"),
            attempts["receiver"]["drops"]["total"],
        )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--host-client",
        default="plugged-in-desktop",
        help="Plugged-In Desktop with --host-frame-timings support",
    )
    parser.add_argument("--viewer", help="SSH alias of the enrolled viewer")
    parser.add_argument(
        "--viewer-dir", help="absolute path of the dedicated build on the viewer"
    )
    parser.add_argument("--view", choices=["normal", "focus"], default="normal")
    parser.add_argument("--rate", type=int, choices=[60, 120], default=60)
    parser.add_argument("--seconds", type=int, choices=range(2, 7), default=3)
    parser.add_argument(
        "--diagnose",
        action="store_true",
        help="Trace frame timing and drops for scrolling and drawn pointer movement only",
    )
    parser.add_argument("--preflight", help=argparse.SUPPRESS)
    args = parser.parse_args()
    if args.preflight:
        try:
            preflight(args.preflight, args.view)
        except Failure as err:
            print("SW_BENCH " + json.dumps({"error": str(err)}), flush=True)
            return 1
    if (
        not args.viewer
        or not args.viewer_dir
        or not Path(args.viewer_dir).is_absolute()
    ):
        parser.error("--viewer and an absolute --viewer-dir are required")
    report = {
        "schema": "visible_screen.v1",
        "stage": "preflight",
        "passed": False,
        "view": args.view,
        "requested_hz": args.rate,
        "seconds": args.seconds,
    }
    try:
        trial(args, report)
    except Failure as err:
        report["error"] = str(err)
    except (OSError, ValueError, TypeError, KeyError, subprocess.TimeoutExpired) as err:
        report["error"] = type(err).__name__
    print(json.dumps(report, allow_nan=False))
    return int(not report["passed"])


if __name__ == "__main__":
    raise SystemExit(main())
