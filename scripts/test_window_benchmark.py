"""Offline checks for live screen evidence. No desktop or SSH access."""

import io
import json
import tempfile
import unittest
from contextlib import redirect_stdout
from pathlib import Path
from unittest.mock import patch

from window_benchmark import (
    PHASES,
    Failure,
    check_idle_input,
    digest,
    preflight,
    score,
    summarize_rune_trace,
    witness,
)


class WindowBenchmark(unittest.TestCase):
    def setUp(self):
        grant = {"source": "display", "input_allowed": False, "session_sha256": "same"}
        self.report = {
            "carrier": "direct_lan",
            "session_sha256": "same",
            "released": True,
            "viewer_released": True,
            "terminal": ["stop", True],
            "host_frames": [1, 11],
            "workload": {p: {"changes": 120} for p in PHASES},
        }
        self.result = {
            "attempt": {
                "grant": grant,
                "source_requested": "display",
                "input_requested": False,
                "first_gpu_complete_us": 1024,
                "media_carrier": {"kind": "direct_lan"},
                "simulated_carrier": None,
            },
            "markers": [],
            "frames": [],
        }
        self.host = []
        # The host clock is 2s ahead, with a symmetric 4ms RTT.
        self.result["frames"].append(
            {
                "event": {
                    "type": "clock_sync",
                    "t1_tx_us": 100000,
                    "t2_rx_us": 2102000,
                    "t3_tx_us": 2102000,
                    "t4_rx_us": 104000,
                }
            }
        )
        for i in range(len(PHASES)):
            start = 1000000 + 3000000 * i
            self.result["markers"].extend([start, start + 2000000])
            for j in range(2):
                at = start + 500000 + j * 25000
                fid = i * 2 + j + 1
                self.host.append(
                    {
                        "event": {
                            "type": "frame_host",
                            "frame_id": fid,
                            "source_pts_us": at + 2000000 - 20000,
                        },
                        "stages_us": {"encode": 2000},
                    }
                )
                self.result["frames"].extend(
                    [
                        {
                            "event": {
                                "type": "frame_viewer",
                                "frame_id": fid,
                                "viewer_first_slice_us": at - 8000,
                                "viewer_present_call_us": at - 5000,
                                "zero_copy": True,
                            },
                            "stages_us": {"decode": 1000},
                        },
                        {
                            "event": {
                                "type": "frame_present",
                                "frame_id": fid,
                                "present_ts_us": at,
                            }
                        },
                    ]
                )

    def evaluate(self):
        score(self.report, self.host, self.result)
        return self.report["phases"]["scroll"]

    def test_clock_and_frame_identity(self):
        self.host.reverse()
        scroll = self.evaluate()
        self.assertEqual(self.report["asymmetry_bound_ms"], 2)
        self.assertEqual(scroll["stages"]["estimated_source_to_gpu"]["p95_ms"], 20)
        self.assertEqual(scroll["stages"]["first_slice_to_gpu"]["p50_ms"], 8)
        self.assertEqual(scroll["gpu_gap"]["p95_ms"], 25)
        self.assertEqual(scroll["longest_gap_ms"], 1475)

    def test_no_cross_machine_estimate_without_sync(self):
        self.result["frames"].pop(0)
        self.assertNotIn("estimated_source_to_gpu", self.evaluate()["stages"])

    def test_diagnostics_use_only_the_two_target_windows(self):
        self.result["markers"] = self.result["markers"][:4]
        self.result["drops"] = []
        self.result["attempt"]["receiver"] = {"drops": {"total": 0}}
        for row in self.result["frames"]:
            if row["event"]["type"] == "frame_viewer":
                row["event"]["fec_recovered"] = False
                row["stages_us"].update(
                    wire_first_to_last_slice=1000, reasm_to_dec_in=25
                )
        score(self.report, self.host, self.result, diagnose=True)
        trace = self.report["diagnostics"]
        self.assertEqual(list(trace["phases"]), ["scroll", "cursor"])
        self.assertTrue(trace["drop_count_matches_callbacks"])
        self.assertEqual(trace["frames"][0]["first_us"], 242000)
        self.assertEqual(trace["frames"][0]["source_us"], 0)
        self.assertEqual(self.report["phases"]["cursor"]["viewer_gpu_frames"], 2)

    def test_impossible_clock_sample_is_flagged(self):
        self.host[0]["event"]["source_pts_us"] += 50000
        scroll = self.evaluate()
        self.assertEqual(scroll["invalid_clock_frames"], 1)
        self.assertEqual(scroll["stages"]["estimated_source_to_gpu"]["samples"], 1)

    def test_host_missing_preserves_viewer_only(self):
        self.host = None
        with self.assertRaisesRegex(Failure, "host_trace_unavailable"):
            self.evaluate()
        self.assertEqual(self.report["phases"]["video"]["viewer_gpu_frames"], 2)

    def test_unmatched_and_duplicate(self):
        self.host.pop()
        with self.assertRaisesRegex(Failure, "unmatched_gpu_frames"):
            self.evaluate()
        self.host.append(self.host[0])
        with self.assertRaisesRegex(Failure, "duplicate_frame"):
            self.evaluate()

    def test_incomplete_windows(self):
        self.result["frames"].pop()
        with self.assertRaisesRegex(Failure, "insufficient_motion"):
            self.evaluate()
        self.result["markers"].pop()
        with self.assertRaisesRegex(Failure, "bad_markers"):
            self.evaluate()

    def test_exact_grant_stop_and_route(self):
        for obj, key, value, error in [
            (self.report, "terminal", ["stop", False], "missing_stop"),
            (self.report, "released", False, "missing_stop"),
            (self.report, "viewer_released", False, "missing_stop"),
            (self.report, "session_sha256", "other", "wrong_grant"),
            (self.result["attempt"]["grant"], "input_allowed", True, "wrong_grant"),
            (
                self.result["attempt"],
                "simulated_carrier",
                "direct_lan",
                "unknown_route",
            ),
            (self.report, "carrier", "unknown", "unknown_route"),
            (self.report, "host_frames", [1, 1], "host_not_advancing"),
        ]:
            with (
                self.subTest(key=key),
                patch.dict(obj, {key: value}),
                self.assertRaisesRegex(Failure, error),
            ):
                self.evaluate()

    @patch("window_benchmark.rpc")
    def test_never_accept_another_active_session(self, rpc):
        rpc.return_value = {
            "local": {
                "daemon": "host",
                "agent_running": True,
                "descriptor": {
                    "active_screen_session": {
                        "role": "host",
                        "connected": True,
                        "source_mode": "display",
                        "allow_input": False,
                        "peer_daemon_id": "somebody",
                    }
                },
            }
        }
        with self.assertRaisesRegex(Failure, "wrong_session"):
            witness("host", "different", self.result["attempt"]["grant"])

    @patch("window_benchmark.subprocess.run")
    def test_idle_threshold_both_systems(self, run):
        run.return_value.returncode = 0
        for platform, prefix, scale in [
            ("darwin", '"HIDIdleTime" = ', 10**9),
            ("linux", "t ", 1000),
        ]:
            with patch("window_benchmark.sys.platform", platform):
                run.return_value.stdout = prefix + str(30 * scale)
                check_idle_input()
                run.return_value.stdout = prefix + str(30 * scale - 1)
                with self.assertRaisesRegex(Failure, "recent_input"):
                    check_idle_input()
                run.return_value.stdout = ""
                with self.assertRaisesRegex(Failure, "idle_unknown"):
                    check_idle_input()

    def test_summarize_rune_trace_extracts_gpu_frame_and_stage_percentiles(self):
        trace = {
            "traceEvents": [
                {"name": "process_name", "ph": "M", "args": {"name": "somewhere-desktop"}},
                {"name": "gpu_frame", "cat": "gpu", "ph": "X", "ts": 0, "dur": 1000},
                {"name": "gpu_frame", "cat": "gpu", "ph": "X", "ts": 1000, "dur": 2500},
                {"name": "gpu_frame", "cat": "gpu", "ph": "X", "ts": 2000, "dur": 4000},
                {"name": "acquire", "cat": "stage", "ph": "X", "ts": 0, "dur": 300},
                {"name": "present", "cat": "stage", "ph": "X", "ts": 1000, "dur": 700},
                {"name": "present_worker_submit", "cat": "gpu.present", "ph": "X", "ts": 1000, "dur": 500},
                {"name": "layout", "cat": "stage", "ph": "X", "ts": 0, "dur": 900},
                {"name": "gpu_frame", "cat": "gpu", "ph": "i", "ts": 0, "dur": 99999},
                {"name": "gpu_frame", "cat": "gpu", "ph": "X", "ts": 0, "dur": True},
            ]
        }
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "trace.json"
            path.write_text(json.dumps(trace), encoding="utf-8")
            summary = summarize_rune_trace(path)
        self.assertEqual(
            summary["gpu_frame"],
            {"samples": 3, "p50_ms": 2.5, "p95_ms": 4.0, "p99_ms": 4.0},
        )
        self.assertEqual(
            summary["acquire"],
            {"samples": 1, "p50_ms": 0.3, "p95_ms": 0.3, "p99_ms": 0.3},
        )
        self.assertEqual(
            summary["present"],
            {"samples": 1, "p50_ms": 0.7, "p95_ms": 0.7, "p99_ms": 0.7},
        )
        self.assertEqual(
            summary["present_worker_submit"],
            {"samples": 1, "p50_ms": 0.5, "p95_ms": 0.5, "p99_ms": 0.5},
        )
        self.assertNotIn("acquire_worker_wait", summary)

    def test_summarize_rune_trace_rejects_invalid_payload(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "bad.json"
            path.write_text(json.dumps({"notEvents": []}), encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "missing traceEvents"):
                summarize_rune_trace(path)
            for non_object in ("[]", '"hello"', "42", "null"):
                path.write_text(non_object, encoding="utf-8")
                with self.assertRaisesRegex(ValueError, "JSON object"):
                    summarize_rune_trace(path)

    def test_summarize_rune_trace_preserves_metadata_counters(self):
        trace = {
            "traceEvents": [
                {"name": "gpu_frame", "cat": "gpu", "ph": "X", "ts": 0, "dur": 1500},
            ],
            "metadata": {
                "droppedEvents": 3,
                "unmatchedGpuTimes": 2,
                "ignoredBool": True,
            },
        }
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "trace.json"
            path.write_text(json.dumps(trace), encoding="utf-8")
            summary = summarize_rune_trace(path)
        self.assertEqual(summary["droppedEvents"], 3)
        self.assertEqual(summary["unmatchedGpuTimes"], 2)
        self.assertNotIn("ignoredBool", summary)

    def _run_preflight(self, dest, viewer_call):
        fake_seats = {
            "local": {"daemon": "viewer-id"},
            "peers": [
                {
                    "daemon": "host-id",
                    "reachable": True,
                    "agent_running": True,
                }
            ],
        }
        buf = io.StringIO()
        with tempfile.TemporaryDirectory() as fake_root:
            fake_exe = Path(fake_root) / "target/release/somewhere-desktop"
            fake_exe.parent.mkdir(parents=True)
            fake_exe.write_bytes(b"fake-bin")
            fake_script = Path(fake_root) / "scripts/window_benchmark.py"
            fake_script.parent.mkdir(parents=True)
            fake_script.write_text("", encoding="utf-8")
            fake_stdin = type("FakeStdin", (), {"buffer": type("B", (), {"raw": io.BytesIO(b"start\n")})()})()
            with (
                patch("window_benchmark.__file__", str(fake_script)),
                patch("window_benchmark.check_idle_input"),
                patch("window_benchmark.idle", return_value=fake_seats),
                patch("window_benchmark.sys.stdin", fake_stdin),
                patch("window_benchmark.subprocess.call", side_effect=viewer_call),
                redirect_stdout(buf),
            ):
                try:
                    preflight(digest("host-id"), "normal", rune_trace_out=str(dest))
                except SystemExit as exc:
                    self.assertEqual(exc.code, 0)
        lines = [json.loads(line[9:]) for line in buf.getvalue().splitlines() if line.startswith("SW_BENCH ")]
        return lines

    def test_preflight_never_attributes_stale_trace_and_publishes_fresh_trace(self):
        with tempfile.TemporaryDirectory() as tmp:
            dest = Path(tmp) / "out/rune-trace.json"
            dest.parent.mkdir(parents=True)
            stale_payload = {
                "traceEvents": [
                    {"name": "gpu_frame", "cat": "gpu", "ph": "X", "ts": 0, "dur": 99000},
                ],
                "metadata": {"droppedEvents": 9, "unmatchedGpuTimes": 8},
            }
            dest.write_text(json.dumps(stale_payload), encoding="utf-8")

            # Case 1: viewer exits 0 without writing fresh trace -> stale file MUST NOT be read.
            seen_args = []

            def silent_viewer(cmd, env=None):
                seen_args.append(cmd)
                return 0

            lines = self._run_preflight(dest, silent_viewer)
            trace_arg = seen_args[0][seen_args[0].index("--rune-trace-out") + 1]
            self.assertNotEqual(Path(trace_arg).resolve(), dest.resolve())
            self.assertNotIn("rune_trace", lines[-1])
            self.assertEqual(lines[-1]["rune_trace_error"], "missing_rune_trace_file")
            self.assertEqual(json.loads(dest.read_text(encoding="utf-8")), stale_payload)

            # Case 2: viewer writes non-zero exit -> raises Failure and preserves stale dest untouched.
            with self.assertRaisesRegex(Failure, "viewer_exit"):
                self._run_preflight(dest, lambda cmd, env=None: 1)
            self.assertEqual(json.loads(dest.read_text(encoding="utf-8")), stale_payload)

            # Case 3: viewer writes invalid non-object JSON -> reports error and preserves stale dest.
            def non_object_viewer(cmd, env=None):
                out_path = Path(cmd[cmd.index("--rune-trace-out") + 1])
                out_path.write_text("[]", encoding="utf-8")
                return 0

            lines = self._run_preflight(dest, non_object_viewer)
            self.assertNotIn("rune_trace", lines[-1])
            self.assertIn("JSON object", lines[-1]["rune_trace_error"])
            self.assertEqual(json.loads(dest.read_text(encoding="utf-8")), stale_payload)

            # Case 4: viewer writes valid fresh trace -> summarized with metadata and atomically published.
            fresh_payload = {
                "traceEvents": [
                    {"name": "gpu_frame", "cat": "gpu", "ph": "X", "ts": 0, "dur": 2000},
                ],
                "metadata": {"droppedEvents": 1, "unmatchedGpuTimes": 0},
            }

            def valid_viewer(cmd, env=None):
                out_path = Path(cmd[cmd.index("--rune-trace-out") + 1])
                out_path.write_text(json.dumps(fresh_payload), encoding="utf-8")
                return 0

            lines = self._run_preflight(dest, valid_viewer)
            self.assertEqual(lines[-1]["rune_trace"]["gpu_frame"]["p50_ms"], 2.0)
            self.assertEqual(lines[-1]["rune_trace"]["droppedEvents"], 1)
            self.assertEqual(lines[-1]["rune_trace"]["unmatchedGpuTimes"], 0)
            self.assertEqual(json.loads(dest.read_text(encoding="utf-8")), fresh_payload)


if __name__ == "__main__":
    unittest.main()
