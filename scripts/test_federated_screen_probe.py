"""No daemons, real displays or network access."""

import io
import json
import subprocess
import unittest
from unittest.mock import patch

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
                patch.object(probe, "idle", return_value={"peers": [peer]}),
                patch.object(probe, "rpc", side_effect=[reply, {}]) as rpc,
                patch("subprocess.Popen") as popen,
                patch("select.select", return_value=([1], [], [])),
            ):
                proc = popen.return_value.__enter__.return_value
                proc.stdout = io.BytesIO(
                    b'PINNED_READY {"control_node_id":"v","media_node_id":"w"}\n'
                )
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
        def trace(seq=0, frame=3, barcode="true"):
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
                        "event": {"type": "session_meta"},
                        "tags": {"visual_barcode_ok": barcode},
                    },
                ],
            )

        report = {}
        probe.analyse(trace(), report)
        self.assertEqual(report["headless_presented"], 1)
        for incomplete in [
            trace(seq=None),
            trace(seq=1),
            trace(frame=4),
            trace(barcode=None),
            trace(barcode="false"),
        ]:
            with self.assertRaises(probe.Failure):
                probe.analyse(incomplete, {})


if __name__ == "__main__":
    unittest.main()
