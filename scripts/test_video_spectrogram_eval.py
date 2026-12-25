"""Unit tests for video_spectrogram_eval.py."""

from __future__ import annotations

import json
import sys
import tempfile
import unittest
from pathlib import Path

import numpy as np
from PIL import Image, ImageFilter

SCRIPTS_DIR = Path(__file__).resolve().parent
if str(SCRIPTS_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPTS_DIR))

import video_spectrogram_eval as vse  # noqa: E402


class TestCRCAndBarcode(unittest.TestCase):
    def test_crc8_smbus_standard_vector(self) -> None:
        # Standard check value for CRC-8/SMBUS (poly=0x07, init=0x00, refin/out=False)
        self.assertEqual(vse.crc8(b"123456789"), 0xF4)

    def test_payload_round_trip_boundaries(self) -> None:
        for fid in (0, 1, 42, 255, 256, 32767, 65534, 65535):
            packed = vse.pack_frame_payload(fid)
            out_id, crc_rx, crc_exp, ok = vse.unpack_frame_payload(packed)
            self.assertTrue(ok)
            self.assertEqual(out_id, fid)
            self.assertEqual(crc_rx, crc_exp)

        with self.assertRaises(ValueError):
            vse.pack_frame_payload(-1)
        with self.assertRaises(ValueError):
            vse.pack_frame_payload(65536)

    def test_barcode_auto_locate_and_roi_decode_across_distortions(self) -> None:
        layout = vse.FrameLayout.for_size(1280, 720)
        renderer = vse.SyntheticFrameRenderer(layout, fps=60.0)
        for fid in (0, 17, 1024, 40961, 65535):
            frame = renderer.render_frame(fid)

            # Auto-locate
            res = vse.decode_barcode(frame)
            self.assertTrue(res.ok, f"Auto-locate failed for fid={fid}: {res}")
            self.assertEqual(res.frame_id, fid)
            self.assertTrue(res.crc_ok)

            # Explicit ROI
            roi_res = vse.decode_barcode(frame, roi=layout.barcode_rect)
            self.assertTrue(roi_res.ok, f"ROI decode failed for fid={fid}: {roi_res}")
            self.assertEqual(roi_res.frame_id, fid)

        # Mild Gaussian blur
        frame = renderer.render_frame(12345)
        blurred = np.asarray(Image.fromarray(frame).filter(ImageFilter.GaussianBlur(radius=2.0)), dtype=np.uint8)
        res_blur = vse.decode_barcode(blurred)
        self.assertTrue(res_blur.ok, res_blur)
        self.assertEqual(res_blur.frame_id, 12345)

        # Scaling down & up
        for size in ((960, 540), (1600, 900)):
            scaled = np.asarray(Image.fromarray(frame).resize(size, Image.Resampling.BILINEAR), dtype=np.uint8)
            res_scaled = vse.decode_barcode(scaled)
            self.assertTrue(res_scaled.ok, f"Scale {size} failed: {res_scaled}")
            self.assertEqual(res_scaled.frame_id, 12345)

        # Limited-range TV YUV luma shift (16..235)
        limited = np.clip(16.0 + frame.astype(np.float64) * (219.0 / 255.0), 0, 255).astype(np.uint8)
        res_lim = vse.decode_barcode(limited)
        self.assertTrue(res_lim.ok, res_lim)
        self.assertEqual(res_lim.frame_id, 12345)

    def test_barcode_rejects_bit_flip_rotation_and_blank(self) -> None:
        bc = vse.render_barcode_rgb(777, module_px=16)
        # Embed in dark canvas matching layout
        canvas = np.full((300, 400, 3), 17, dtype=np.uint8)
        canvas[20 : 20 + bc.shape[0], 20 : 20 + bc.shape[1]] = bc
        self.assertEqual(vse.decode_barcode(canvas).frame_id, 777)

        # Corrupt a single data module (row 3, col 4 inside 8x10 matrix)
        corrupted = canvas.copy()
        y0, x0 = 20 + 3 * 16, 20 + 4 * 16
        corrupted[y0 : y0 + 16, x0 : x0 + 16] = 255 - corrupted[y0 : y0 + 16, x0 : x0 + 16]
        res_bad = vse.decode_barcode(corrupted)
        self.assertFalse(res_bad.ok)
        self.assertEqual(res_bad.reason, "crc_mismatch")

        # Rotate 180 degrees -> asymmetric finder anchor fails
        rot_bc = np.rot90(bc, k=2)
        rot_canvas = np.full((300, 400, 3), 17, dtype=np.uint8)
        rot_canvas[20 : 20 + bc.shape[0], 20 : 20 + bc.shape[1]] = rot_bc
        res_rot = vse.decode_barcode(rot_canvas)
        self.assertFalse(res_rot.ok)
        self.assertEqual(res_rot.reason, "finder_mismatch")

        # Flat blank frame
        blank = np.full((240, 320, 3), 40, dtype=np.uint8)
        res_blank = vse.decode_barcode(blank)
        self.assertFalse(res_blank.ok)
        self.assertEqual(res_blank.reason, "finder_not_found")


class TestMetricsAndSequence(unittest.TestCase):
    def test_ssim_psnr_and_laplacian_sharpness(self) -> None:
        layout = vse.FrameLayout.for_size(1280, 720)
        renderer = vse.SyntheticFrameRenderer(layout, fps=60.0)
        ref = renderer.render_frame(10)[layout.text_rect.as_slice()]
        blurred = np.asarray(Image.fromarray(ref).filter(ImageFilter.GaussianBlur(radius=2.0)), dtype=np.uint8)

        self.assertAlmostEqual(vse.compute_ssim(ref, ref), 1.0, places=6)
        self.assertIsNone(vse.compute_psnr(ref, ref))

        ssim_blur = vse.compute_ssim(ref, blurred)
        psnr_blur = vse.compute_psnr(ref, blurred)
        self.assertLess(ssim_blur, 0.90)
        self.assertIsNotNone(psnr_blur)
        assert psnr_blur is not None
        self.assertGreater(psnr_blur, 10.0)

        sharp_ref = vse.compute_laplacian_sharpness(ref)
        sharp_blur = vse.compute_laplacian_sharpness(blurred)
        self.assertGreater(sharp_ref, sharp_blur * 2.0)

        flat = np.full((64, 64, 3), 120, dtype=np.uint8)
        self.assertEqual(vse.compute_laplacian_sharpness(flat), 0.0)

    def test_sequence_analysis_drops_dupes_reorder_crc_and_wraparound(self) -> None:
        # Sequence of decoded IDs: 65535 -> 0 (wrap OK) -> 0 (dup) -> 3 (2 dropped: 1,2) -> 2 (reorder) -> FAIL -> 4 (1 dropped: 3 vs prev valid 2)
        seq_spec = [
            (True, 65535, "ok"),
            (True, 0, "ok"),
            (True, 0, "ok"),
            (True, 3, "ok"),
            (True, 2, "ok"),
            (False, None, "crc_mismatch"),
            (True, 4, "ok"),
        ]
        records = [
            {"video_index": i, "pts_s": i / 60.0, "barcode_ok": ok, "frame_id": fid, "decode_reason": reason}
            for i, (ok, fid, reason) in enumerate(seq_spec)
        ]
        res = vse.analyze_frame_sequence(records, reference_fps=60.0)
        self.assertEqual(res["total_frames"], 7)
        self.assertEqual(res["valid_crc_frames"], 6)
        self.assertEqual(res["failed_crc_frames"], 1)
        self.assertEqual(res["failure_reasons"], {"crc_mismatch": 1})
        self.assertEqual(res["duplicate_count"], 1)
        self.assertEqual(res["dropped_count"], 3)  # (1,2) and (3)
        self.assertEqual(res["out_of_order_count"], 1)
        self.assertEqual(res["stall_spikes_gt_33_3ms_pts"], 0)
        # 2 * 16.6667 ms = 33.3333 ms > 33.3 ms (dup 0->3 and corrupt gap 2->4)
        self.assertEqual(res["stall_spikes_gt_33_3ms_content"], 2)
        # Verify exact interval percentiles exist
        self.assertIsNotNone(res["pts_interval_ms"])
        self.assertIsNotNone(res["content_interval_ms"])

    def test_sequence_detects_content_stall_spike(self) -> None:
        # Three consecutive identical frame IDs -> content interval jumps to 50 ms (>33.3 ms)
        ids = [0, 1, 1, 1, 2]
        records = [
            {"video_index": i, "pts_s": i / 60.0, "barcode_ok": True, "frame_id": fid, "decode_reason": "ok"}
            for i, fid in enumerate(ids)
        ]
        res = vse.analyze_frame_sequence(records, reference_fps=60.0)
        self.assertEqual(res["duplicate_count"], 2)
        self.assertEqual(res["stall_spikes_gt_33_3ms_content"], 1)
        self.assertAlmostEqual(res["content_interval_ms"]["max_ms"], 50.0, places=2)


class TestVideoAndBenchmarkIO(unittest.TestCase):
    def test_short_ffmpeg_round_trip_and_missing_file_error(self) -> None:
        with tempfile.TemporaryDirectory(prefix="vse-unit-") as tmp:
            tmp_path = Path(tmp)
            mp4 = tmp_path / "mini.mp4"
            layout = vse.FrameLayout.for_size(640, 360, sweep_period=12)
            renderer = vse.SyntheticFrameRenderer(layout, fps=60.0)
            frames = [renderer.render_frame(i) for i in range(12)]
            vse.encode_frames_to_mp4(frames, mp4, 640, 360, fps=60.0, crf=16)

            report, slit = vse.analyze_video(mp4, reference_fps=60.0, sweep_period=12)
            self.assertEqual(report["sequence"]["total_frames"], 12)
            self.assertEqual(report["sequence"]["valid_crc_frames"], 12)
            self.assertEqual(report["sequence"]["dropped_count"], 0)
            self.assertEqual(report["sequence"]["duplicate_count"], 0)
            self.assertEqual(slit.shape, (layout.track_rect.w, 12))
            self.assertGreater(report["quality"]["mean_ssim"], 0.90)

            png = tmp_path / "mini.png"
            vse.render_spectrogram_report_png(report, slit, png, title="Unit Test")
            self.assertTrue(png.is_file())
            self.assertGreater(png.stat().st_size, 20_000)

            with self.assertRaises(FileNotFoundError):
                vse.probe_video(tmp_path / "does_not_exist.mp4")

    def test_analyze_benchmark_visible_screen_with_diagnostics(self) -> None:
        sample = {
            "schema": "visible_screen.v1",
            "passed": True,
            "view": "normal",
            "requested_hz": 60,
            "carrier": "direct_udp",
            "phases": {
                "scroll": {
                    "gpu_fps": 55.2,
                    "longest_gap_ms": 64.0,
                    "viewer_gpu_frames": 4,
                    "gpu_gap": {"samples": 3, "p50_ms": 16.7, "p95_ms": 64.0, "p99_ms": 64.0},
                    "stages": {
                        "encode": {"samples": 4, "p50_ms": 2.1, "p95_ms": 3.0, "p99_ms": 3.0},
                        "decode": {"samples": 4, "p50_ms": 1.8, "p95_ms": 2.5, "p99_ms": 2.5},
                    },
                }
            },
            "diagnostics": {
                "gap_threshold_us": 50_000,
                "drop_count_matches_callbacks": True,
                "drops": [{"at_us": 45_000, "id": 2, "stage": "viewer_decode_err"}],
                "phases": {
                    "scroll": {
                        "start_us": 0,
                        "end_us": 200_000,
                        "gaps": [
                            {
                                "from_id": 1,
                                "to_id": 3,
                                "spacing": {"gpu_us": 64_000, "reassembled_us": 60_000},
                                "drops_during_gap": {"viewer_decode_err": 1},
                                "other_submissions": 0,
                            }
                        ],
                        "slow_reassembly_ids": [3],
                    }
                },
                "frames": [
                    {
                        "id": 1,
                        "source_us": 0,
                        "encode_us": 2100,
                        "first_us": 10_000,
                        "reassembled_us": 11_200,
                        "decode_submit_us": 11_700,
                        "decoded_us": 13_500,
                        "surface_us": 14_000,
                        "gpu_us": 16_000,
                        "fec_recovered": False,
                    },
                    {
                        "id": 3,
                        "source_us": 33_000,
                        "encode_us": 2900,
                        "first_us": 26_000,
                        "reassembled_us": 71_000,
                        "decode_submit_us": 72_000,
                        "decoded_us": 74_500,
                        "surface_us": 75_500,
                        "gpu_us": 80_000,
                        "fec_recovered": True,
                    },
                ],
            },
        }
        with tempfile.TemporaryDirectory(prefix="vse-bench-") as tmp:
            tmp_path = Path(tmp)
            in_json = tmp_path / "window_benchmark.json"
            in_json.write_text(json.dumps(sample))
            out_dir = tmp_path / "out"
            rc = vse.main(["--analyze-benchmark", str(in_json), "--out-dir", str(out_dir)])
            self.assertEqual(rc, 0)
            png = out_dir / "benchmark_latency_report.png"
            out_json = out_dir / "benchmark_latency_summary.json"
            self.assertTrue(png.is_file())
            self.assertGreater(png.stat().st_size, 20_000)
            summary = json.loads(out_json.read_text())
            self.assertEqual(summary["stall_count"], 1)
            self.assertEqual(summary["drop_count"], 1)
            self.assertTrue(summary["has_per_frame_trace"])
            self.assertAlmostEqual(summary["stage_stats_ms"]["wire"]["max_ms"], 45.0, places=2)

    def test_analyze_benchmark_rejects_unknown_schema(self) -> None:
        with self.assertRaises(ValueError):
            vse._extract_benchmark_summary({"foo": "bar"})

    def test_analyze_benchmark_summary_only_mode(self) -> None:
        sample = {
            "schema": "visible_screen.v1",
            "carrier": "relay",
            "phases": {
                "typing": {
                    "gpu_fps": 60.0,
                    "longest_gap_ms": 22.0,
                    "stages": {
                        "encode": {"samples": 10, "p50_ms": 1.5, "p95_ms": 2.2, "p99_ms": 2.5},
                        "decode": {"samples": 10, "p50_ms": 1.0, "p95_ms": 1.6, "p99_ms": 1.9},
                    },
                }
            },
        }
        summary = vse._extract_benchmark_summary(sample)
        self.assertFalse(summary["has_per_frame_trace"])
        self.assertEqual(summary["carrier"], "relay")
        with tempfile.TemporaryDirectory(prefix="vse-bench2-") as tmp:
            png = Path(tmp) / "summary.png"
            vse.render_benchmark_report_png(summary, png)
            self.assertTrue(png.is_file())
            self.assertGreater(png.stat().st_size, 20_000)


if __name__ == "__main__":
    unittest.main()
