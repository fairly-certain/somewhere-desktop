"""No daemons, real displays or network access."""

import io
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

import federated_screen_probe as probe


def response():
    common = {
        "session_id": "private-session",
        "host_node_id": "a" * 64,
        "host_media_node_id": "b" * 64,
        "direction": "viewer_dials_host",
        "pin_scheme": "spki_der_sha256_v2",
        "permissions": "view_only",
    }
    return {
        "peer": "peer",
        "session_id": common["session_id"],
        "answer": dict(
            common, protocol_version=2, source_mode="synthetic", allow_input=False
        ),
        "viewer_grant": dict(common, session_binding_token="private-token"),
    }


class ProbeTests(unittest.TestCase):
    def test_return_view_is_bound_to_the_same_safe_host_and_peer(self):
        card = {
            "role": "host",
            "source_mode": "synthetic",
            "allow_input": False,
            "session_id": "original",
            "peer_daemon_id": "peer",
            "frames_sent": 3,
            "connected": True,
        }
        local = {"daemon": "local", "agent_running": True, "descriptor": {}}
        seats = {"local": local, "seat_locked_down": False}
        with patch.object(probe, "rpc", return_value=seats) as rpc:
            local["descriptor"]["active_screen_session"] = card
            sid, count = probe.wait_for_card("local", "peer")
            self.assertEqual((sid, count), (probe.digest("original"), 3))
            for other in (
                None,
                dict(card, allow_input=True),
                dict(card, source_mode="display"),
                dict(card, peer_daemon_id="other"),
                dict(card, role="viewer"),
                dict(card, session_id="new"),
            ):
                local["descriptor"]["active_screen_session"] = other
                with self.assertRaises(probe.Failure):
                    probe.hosted_card("local", "peer", previous=sid)
            seats["seat_locked_down"] = True
            with self.assertRaisesRegex(probe.Failure, "lockdown"):
                probe.hosted_card("local", "peer", previous=sid)
            self.assertTrue(all(call.args == ("seats",) for call in rpc.call_args_list))

    def test_timing_uses_only_matched_viewer_clock_samples(self):
        frames = {
            1: (1, 200, 82000000),
            2: (210, 300, 82016000),
            3: (500, 5300, 82033000),
            4: (1, 9000000, 83000000),
        }
        result = probe.timing_summary(frames, {3, 1, 2})
        self.assertEqual(result["first_to_last_fps"], 392.16)
        self.assertEqual(
            result["present_call_gap_us"],
            {
                "samples": 2,
                "p50": 100,
                "p95": 5000,
                "max": 5000,
            },
        )
        self.assertEqual(result["first_slice_to_present_call_us"]["p50"], 199)
        self.assertEqual(result["consecutive_capture_gap_us"]["max"], 17000)
        skipped = probe.timing_summary(frames, {1, 3})
        self.assertIsNone(skipped["consecutive_capture_gap_us"])

    def test_recording_gaps_do_not_look_like_bad_video_or_zero_latency(self):
        for missing in [None, False, 0, -1, "1000", 2**64]:
            frames = {1: (0, 100, 50), 2: (100, missing, missing), 3: (901, 900, 45)}
            result = probe.timing_summary(frames, {1, 2, 3})
            self.assertEqual(result["timed_frames"], 2)
            self.assertIsNone(result["first_to_last_fps"])
            self.assertIsNone(result["present_call_gap_us"])
            self.assertIsNone(result["first_slice_to_present_call_us"])
            self.assertIsNone(result["consecutive_capture_gap_us"])

    def test_witness_requires_live_media_then_release(self):
        def sample(active):
            return {
                "local": {
                    "daemon": "host",
                    "agent_running": True,
                    "descriptor": {"active_screen_session": active},
                }
            }

        current = {
            "role": "host",
            "peer_daemon_id": "viewer",
            "session_id": "private-session",
            "source_mode": "synthetic",
            "allow_input": False,
            "connected": True,
            "frames_sent": 4,
            "carrier_tier": {"kind": "iroh_relay"},
        }
        with (
            patch.object(probe, "idle", return_value=sample(None)),
            patch("time.sleep"),
            patch("sys.stdout", new_callable=io.StringIO) as stdout,
            patch.object(
                probe, "rpc", side_effect=[sample(current), sample(None)]
            ) as rpc,
        ):
            report = {}
            probe.witness(report)
            self.assertEqual(report["carriers"], ["iroh_relay"])
            self.assertTrue(report["released"])
            self.assertEqual(report["session_sha256"], probe.digest("private-session"))
            self.assertNotIn("private-session", stdout.getvalue() + json.dumps(report))
            self.assertTrue(all(call.args == ("seats",) for call in rpc.call_args_list))
            current["carrier_tier"] = {"kind": "idle"}
            rpc.side_effect = [sample(current), sample(None)]
            with self.assertRaisesRegex(probe.Failure, "no_live_carrier"):
                probe.witness({})

    def test_bad_grant_and_viewer_timeout_stop_only_the_started_session(self):
        for bad_grant in (True, False):
            reply = response()
            if bad_grant:
                reply["viewer_grant"]["permissions"] = "interactive"
            peer = {"daemon": "peer", "reachable": True, "agent_running": True}
            report = {}
            with (
                patch.object(
                    probe,
                    "idle",
                    return_value={"peers": [peer], "local": {"daemon": "viewer"}},
                ),
                patch.object(
                    probe,
                    "rpc",
                    side_effect=[reply, {"message": "Screen sharing stopped cleanly"}],
                ) as rpc,
                patch("subprocess.Popen") as popen,
                patch.object(
                    probe,
                    "read_ready",
                    return_value={"control_node_id": "v", "media_node_id": "w"},
                ),
            ):
                proc = popen.return_value.__enter__.return_value
                proc.communicate.side_effect = subprocess.TimeoutExpired("bench", 25)
                with self.assertRaises(
                    probe.Failure if bad_grant else subprocess.TimeoutExpired
                ):
                    probe.viewer(probe.digest("peer"), report)
                self.assertEqual(proc.communicate.called, not bad_grant)
                start = rpc.call_args_list[0].args[1]
                self.assertEqual(start["permissions"], "view_only")
                self.assertIs(start["allow_input"], False)
                self.assertEqual(start["source_mode"], "synthetic")
                rpc.assert_called_with(
                    "screen/stop", {"peer": "peer", "session_id": "private-session"}
                )
                self.assertTrue(report["stop_acknowledged"])
                self.assertNotIn("private", json.dumps(report))

    def test_rejects_mismatched_pin_session_or_source(self):
        for field, value in (
            ("host_media_node_id", "a" * 64),
            ("session_id", "other"),
            ("source_mode", "display"),
        ):
            reply = response()
            reply["answer"][field] = value
            with self.assertRaises(probe.Failure):
                probe.validate(reply, "peer", reply["session_id"])

    def test_busy_or_locked_never_starts(self):
        for busy, locked in [(None, True), ({"session_id": "someone-else"}, False)]:
            seats = {
                "seat_locked_down": locked,
                "local": {
                    "agent_running": True,
                    "descriptor": {"active_screen_session": busy},
                },
            }
            with patch.object(probe, "rpc", return_value=seats) as rpc:
                with self.assertRaises(probe.Failure):
                    probe.viewer("peer", {})
                rpc.assert_called_once_with("seats")

    def test_requires_matching_frame_metadata_and_barcode(self):
        def trace(seq=0, frame=3, barcode="true", **tags):
            return map(
                json.dumps,
                [
                    {
                        "role": "viewer",
                        "event": {
                            "type": "frame_viewer",
                            "frame_id": 3,
                            "last_injected_input_seq": seq,
                        },
                    },
                    {
                        "role": "viewer",
                        "event": {"type": "frame_present", "frame_id": frame},
                    },
                    {
                        "role": "viewer",
                        "event": {
                            "type": "session_meta",
                            "source": "Synthetic Test Card",
                        },
                        "tags": dict(
                            {
                                "visual_barcode_ok": barcode,
                                "visual_psnr_db": "38",
                                "visual_ssim": "0.97",
                            },
                            **tags,
                        ),
                    },
                ],
            )

        report = {}
        probe.analyse(trace(), report)
        self.assertEqual(report["headless_presented"], 1)
        self.assertEqual((report["psnr_db"], report["ssim"]), (38, 0.97))
        self.assertIsNone(report["luma_psnr_db"])
        self.assertIsNone(report["color_bar_max_err"])
        failed = {}
        with self.assertRaises(probe.Failure):
            probe.analyse(
                trace(
                    visual_psnr_db="25.1",
                    visual_luma_psnr_db="28",
                    visual_text_psnr_db="27.25",
                    visual_text_ssim="0.74",
                    visual_color_bar_max_err="0",
                    visual_mean_chroma_delta="NaN",
                ),
                failed,
            )
        self.assertEqual(failed["luma_psnr_db"], 28)
        self.assertEqual(failed["text_psnr_db"], 27.25)
        self.assertEqual(failed["text_ssim"], 0.74)
        self.assertEqual(failed["color_bar_max_err"], 0)
        self.assertIsNone(failed["mean_chroma_delta"])
        for incomplete in [
            trace(seq=False),
            trace(visual_ssim="NaN"),
            trace(visual_ssim="0.969"),
            trace(visual_ssim=1.1),
            trace(visual_psnr_db="inf"),
            trace(visual_psnr_db=True),
            trace(visual_psnr_db=None),
            trace(visual_psnr_db="37.999"),
            trace(readback_error="private"),
            [*trace(), *trace(barcode="false")],
            [*trace(barcode="false"), *trace()],
            [
                *trace(),
                json.dumps({"role": "viewer", "event": {"type": "input_trace"}}),
            ],
            trace(seq=None),
            trace(seq=1),
            trace(frame=4),
            trace(barcode=None),
            trace(barcode="false"),
        ]:
            with self.assertRaises(probe.Failure):
                probe.analyse(incomplete, {})

    def test_partial_readiness_times_out(self):
        with (
            patch("select.select", side_effect=[([1], [], []), ([], [], [])]),
            patch("os.read", return_value=b"PINNED_READY "),
            patch("time.monotonic", side_effect=[0, 1, 7]),
            self.assertRaisesRegex(probe.Failure, "ready_timeout"),
        ):
            probe.read_ready(Mock())

    def test_lost_start_never_stops_and_no_match_is_not_acknowledged(self):
        peer = {"daemon": "peer", "reachable": True, "agent_running": True}
        for replies in (
            [TimeoutError("private")],
            [
                response(),
                {"message": "No matching active screen-sharing session for peer"},
            ],
        ):
            report = {}
            with (
                patch.object(
                    probe,
                    "idle",
                    return_value={"local": {"daemon": "viewer"}, "peers": [peer]},
                ),
                patch.object(probe, "rpc", side_effect=replies) as rpc,
                patch.object(
                    probe,
                    "read_ready",
                    return_value={"control_node_id": "v", "media_node_id": "w"},
                ),
                patch("subprocess.Popen") as popen,
            ):
                popen.return_value.__enter__.return_value.returncode = 1
                with self.assertRaises((TimeoutError, probe.Failure)):
                    probe.viewer(probe.digest("peer"), report)
                self.assertEqual(rpc.call_count, len(replies))
                self.assertFalse(report.get("stop_acknowledged"))
                self.assertNotIn("private", json.dumps(report))


class CompareTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.witness = Path(tmp.name) / "private-host"
        self.viewer = Path(tmp.name) / "private-viewer"
        common = {
            "stage": "complete",
            "passed": True,
            "peer_sha256": probe.digest("host"),
            "viewer_sha256": probe.digest("viewer"),
            "session_sha256": probe.digest("session"),
            "allow_input": False,
            "source_mode": "synthetic",
        }
        self.ready = {"ready": True, "peer_sha256": common["peer_sha256"]}
        self.host = dict(
            common,
            schema="synthetic_host.v1",
            frames_sent=3,
            carriers=["iroh_direct"],
            released=True,
            observed_ms=250,
            released_ms=700,
        )
        self.view = dict(
            common,
            schema="synthetic_viewer.v1",
            permissions="view_only",
            last_injected_input_seq=0,
            decoded=4,
            headless_presented=2,
            psnr_db=38.0,
            ssim=0.97,
            barcode=True,
            readback_error=False,
            stop_session_sha256=common["session_sha256"],
            stop_acknowledged=True,
            private_token="private",
        )

    def test_reciprocal_comparison_binds_both_directions(self):
        self.witness.write_text(json.dumps(self.host))
        self.viewer.write_text(json.dumps(self.view))
        other_host = self.witness.with_name("return-host")
        other_view = self.viewer.with_name("return-viewer")
        sid = probe.digest("second")
        reverse = {
            "peer_sha256": self.view["viewer_sha256"],
            "viewer_sha256": self.view["peer_sha256"],
            "session_sha256": sid,
        }
        other_host.write_text(json.dumps(dict(self.host, **reverse)))
        returning = dict(
            self.view,
            **reverse,
            stop_session_sha256=sid,
            hosting_at_start_sha256=self.view["session_sha256"],
        )
        other_view.write_text(json.dumps(returning))
        paths = self.witness, self.viewer, other_host, other_view
        probe.compare_reciprocal(*paths)
        other_view.write_text(json.dumps(dict(returning, hosting_at_start_sha256=sid)))
        with self.assertRaisesRegex(probe.Failure, "unmatched_return_view"):
            probe.compare_reciprocal(*paths)
        with self.assertRaisesRegex(probe.Failure, "unmatched_return_view"):
            probe.compare_reciprocal(*paths[:2], *paths[:2])

    def verdict(self, host, viewer, reason=None):
        self.witness.write_text(host)
        self.viewer.write_text(viewer)
        result = subprocess.run(
            [sys.executable, probe.__file__, "--compare", self.witness, self.viewer],
            capture_output=True,
            text=True,
            timeout=3,
            check=False,
        )
        self.assertEqual(result.stderr, "")
        self.assertEqual(result.returncode, int(reason is not None))
        self.assertEqual(len(result.stdout.splitlines()), 1)
        self.assertEqual(
            json.loads(result.stdout),
            {
                "schema": "synthetic_pair.v1",
                "passed": reason is None,
                "reasons": [reason] if reason else [],
            },
        )

    def test_pair_with_or_without_readiness(self):
        host, viewer = json.dumps(self.host), json.dumps(self.view)
        self.verdict(host, viewer)
        self.verdict(json.dumps(self.ready) + "\n" + host, viewer)
        self.verdict(
            json.dumps(dict(self.ready, peer_sha256="private")) + "\n" + host,
            viewer,
            "wrong_readiness",
        )
        self.verdict(host, viewer + "\n" + viewer, "wrong_record_count")
        self.verdict(host, "private", "invalid_evidence")
        self.verdict(host, '{"passed":false,"passed":true}', "duplicate_field")

    def test_stale_lost_or_contradictory_evidence(self):
        for row, changes, reason in [
            (
                self.host,
                {"session_sha256": probe.digest("old")},
                "mismatch_session_sha256",
            ),
            (
                self.host,
                {"viewer_sha256": probe.digest("other")},
                "mismatch_viewer_sha256",
            ),
            (self.host, {"peer_sha256": "private"}, "mismatch_peer_sha256"),
            (self.host, {"frames_sent": True}, "invalid_frames"),
            (self.host, {"carriers": ["iroh_direct", "private"]}, "no_live_carrier"),
            (self.host, {"released": False}, "release_unconfirmed"),
            (self.host, {"released_ms": 20}, "release_unconfirmed"),
            (self.host, {"allow_input": True}, "unsafe_session"),
            (self.view, {"source_mode": "display"}, "unsafe_session"),
            (self.view, {"permissions": "interactive"}, "wrong_permission"),
            (self.view, {"stage": "start", "passed": False}, "viewer_incomplete"),
            (self.view, {"error": "private"}, "viewer_incomplete"),
            (self.view, {"stop_acknowledged": False}, "stop_unconfirmed"),
            (
                self.view,
                {"stop_session_sha256": probe.digest("old")},
                "stop_unconfirmed",
            ),
            (self.view, {"headless_presented": 5}, "invalid_frames"),
            (
                self.view,
                {"last_injected_input_seq": False},
                "input_or_missing_metadata",
            ),
            (self.view, {"psnr_db": float("inf")}, "psnr_failed_or_unavailable"),
            (self.view, {"ssim": "0.99"}, "ssim_failed_or_unavailable"),
            (self.view, {"barcode": 1}, "barcode_failed_or_unavailable"),
            (self.view, {"readback_error": "private"}, "readback_error_or_unknown"),
        ]:
            with self.subTest(changes=changes), patch.dict(row, changes):
                self.verdict(json.dumps(self.host), json.dumps(self.view), reason)


if __name__ == "__main__":
    unittest.main()
