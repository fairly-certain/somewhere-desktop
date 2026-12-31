"""Frame-level checks with independent host and viewer clock origins."""

import unittest

from window_benchmark import Failure
from window_stalls import diagnose_stalls


class Stalls(unittest.TestCase):
    def setUp(self):
        self.windows = {"scroll": (100000, 500000), "cursor": (750000, 1200000)}
        self.sent = {}
        self.decoded = {}
        self.gpu = {}
        self.drops = []
        self.add_frame(1, 110000, 120000)
        self.add_frame(2, 130000, None)
        self.add_frame(3, 150000, 220000, wire=60000)
        self.add_frame(4, 800000, 810000)

    def add_frame(self, fid, first, gpu, wire=1000):
        self.sent[fid] = {"event": {"source_pts_us": 10**12 + fid * 20000}}
        self.decoded[fid] = {
            "event": {
                "viewer_first_slice_us": first,
                "viewer_present_call_us": first + wire + 5000,
                "fec_recovered": False,
                "secret": "omit",
            },
            "stages_us": {
                "wire_first_to_last_slice": wire,
                "reasm_to_dec_in": 1000,
                "decode": 3000,
            },
        }
        if gpu is not None:
            self.gpu[fid] = {"event": {"present_ts_us": gpu}}

    def evaluate(self):
        return diagnose_stalls(
            self.windows, self.sent, self.decoded, self.gpu, self.drops, len(self.drops)
        )

    def test_spacing_between_same_ids_ignores_clock_offset_and_window_edges(self):
        result = self.evaluate()
        phase = result["phases"]["scroll"]
        self.assertEqual(phase["slow_reassembly_ids"], [3])
        (gap,) = phase["gaps"]
        self.assertEqual((gap["from_id"], gap["to_id"]), (1, 3))
        self.assertEqual(gap["other_submissions"], 1)
        self.assertEqual(
            gap["spacing"],
            {
                "source_us": 40000,
                "first_us": 40000,
                "reassembled_us": 99000,
                "decode_submit_us": 99000,
                "decoded_us": 99000,
                "surface_us": 99000,
                "gpu_us": 100000,
            },
        )
        self.assertEqual(result["phases"]["cursor"]["gaps"], [])
        self.assertNotIn("secret", str(result))

    def test_missing_frame_ids_duplicate_callbacks_and_host_only_frames(self):
        del self.decoded[2]
        self.drops = [
            {
                "ts_us": 220000,
                "frame_id": None,
                "stage": "viewer_decode_err",
                "detail": "secret",
            },
            {"ts_us": 120000, "frame_id": 1, "stage": "viewer_decode_err"},
            *[
                {
                    "ts_us": 155000,
                    "frame_id": 2,
                    "stage": "viewer_keyframe_wait_suppressed",
                }
            ]
            * 2,
        ]
        result = self.evaluate()
        self.assertEqual(
            result["drops"][-1],
            {"at_us": 120000, "id": None, "stage": "viewer_decode_err"},
        )
        self.assertNotIn("secret", str(result))
        self.assertNotIn("first_us", result["frames"][1])
        self.assertEqual(
            result["phases"]["scroll"]["gaps"][0]["drops_during_gap"],
            {"viewer_keyframe_wait_suppressed": 2, "viewer_decode_err": 1},
        )

    def test_missing_drop_support_is_not_zero_loss(self):
        self.drops = None
        with self.assertRaisesRegex(Failure, "missing_drop_trace"):
            diagnose_stalls(self.windows, self.sent, self.decoded, self.gpu, None, 0)
        self.assertFalse(
            diagnose_stalls(self.windows, self.sent, self.decoded, self.gpu, [], 1)[
                "drop_count_matches_callbacks"
            ]
        )

    def test_late_frame_first_slice_and_missing_source(self):
        self.decoded[3]["event"]["viewer_first_slice_us"] = 105000
        self.sent[3]["event"]["source_pts_us"] = 0
        (gap,) = self.evaluate()["phases"]["scroll"]["gaps"]
        self.assertEqual(gap["spacing"]["first_us"], -5000)
        self.assertNotIn("source_us", gap["spacing"])


if __name__ == "__main__":
    unittest.main()
