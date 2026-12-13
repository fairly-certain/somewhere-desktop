"""Offline checks for live screen evidence. No desktop or SSH access."""

import unittest
from unittest.mock import patch

from window_benchmark import PHASES, Failure, check_idle_input, score, witness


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
