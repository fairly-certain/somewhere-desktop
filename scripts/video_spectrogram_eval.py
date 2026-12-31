#!/usr/bin/env -S uv run --no-project --python 3.14 --with numpy --with pillow --with matplotlib --with loguru
"""Video Spectrogram evaluation harness: chroma-safe 24-bit barcode, slit-scan,
text sharpness (Laplacian variance), SSIM/PSNR, and window_benchmark latency reports.

No GPL code or third-party screen-capture bindings. Uses ffmpeg/ffprobe subprocesses
with strict exit-code checks, explicit timeouts, and bounded streaming I/O.
"""

from __future__ import annotations

import argparse
import json
import math
import shutil
import subprocess
import tempfile
from dataclasses import asdict, dataclass
from pathlib import Path
from typing import Any, Iterator

import matplotlib

matplotlib.use("Agg")
import matplotlib.pyplot as plt
from matplotlib.gridspec import GridSpec
from matplotlib.lines import Line2D
import numpy as np
from loguru import logger
from PIL import Image, ImageDraw, ImageFilter, ImageFont

# ---------------------------------------------------------------------------
# Constants & Geometry
# ---------------------------------------------------------------------------

CRC8_POLY = 0x07
DEFAULT_WIDTH = 1280
DEFAULT_HEIGHT = 720
DEFAULT_FPS = 60.0
DEFAULT_SWEEP_PERIOD = 120
DEFAULT_TIMEOUT_S = 120.0
BARCODE_DATA_COLS = 6
BARCODE_DATA_ROWS = 4
BARCODE_GRID_COLS = BARCODE_DATA_COLS + 4  # 10 (outer white + inner black + 6 data + inner + outer)
BARCODE_GRID_ROWS = BARCODE_DATA_ROWS + 4  # 8  (outer white + inner black + 4 data + inner + outer)
STALL_THRESHOLD_MS = 33.333
FRAME_INTERVAL_60HZ_MS = 16.667

FONT_CANDIDATES_REGULAR = (
    "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
    "/usr/share/fonts/truetype/liberation/LiberationMono-Regular.ttf",
    "/usr/share/fonts/truetype/noto/NotoSansMono-Regular.ttf",
    "/System/Library/Fonts/Menlo.ttc",
    "/System/Library/Fonts/Monaco.ttf",
)
FONT_CANDIDATES_BOLD = (
    "/usr/share/fonts/truetype/dejavu/DejaVuSansMono-Bold.ttf",
    "/usr/share/fonts/truetype/liberation/LiberationMono-Bold.ttf",
    "/usr/share/fonts/truetype/noto/NotoSansMono-Bold.ttf",
    "/System/Library/Fonts/Menlo.ttc",
    "/System/Library/Fonts/Monaco.ttf",
)

CODE_SAMPLE_LINES: tuple[tuple[str, tuple[int, int, int]], ...] = (
    ("fn decode_frame(packet: &[u8], pts_us: u64) -> Result<Frame, CodecErr> {", (125, 211, 252)),
    ("    let header = FrameHeader::parse(packet.get(..16).ok_or(CodecErr::Short)?)?;", (248, 250, 252)),
    ("    let crc_ok = crc8_smbus(&header.frame_id.to_be_bytes()) == header.crc8;", (134, 239, 172)),
    ("    if !crc_ok { return Err(CodecErr::ChecksumMismatch(header.frame_id)); }", (253, 164, 175)),
    ("    let luma = bt709_luma(&packet[16..]); // 0.2126R + 0.7152G + 0.0722B", (253, 224, 71)),
    ("    Ok(Frame { id: header.frame_id, pts_us, stride: 1280, luma })", (248, 250, 252)),
    ("}", (125, 211, 252)),
)

# Editorial white-background palette
PALETTE = {
    "bg": "#ffffff",
    "surface": "#f8fafc",
    "ink": "#0f172a",
    "muted": "#475569",
    "grid": "#e2e8f0",
    "navy": "#1e3a8a",
    "blue": "#1d4ed8",
    "teal": "#0d9488",
    "amber": "#d97706",
    "red": "#dc2626",
    "slate": "#64748b",
    "purple_free_accent": "#0369a1",
}


@dataclass(frozen=True)
class Rect:
    x: int
    y: int
    w: int
    h: int

    def as_slice(self) -> tuple[slice, slice]:
        return (slice(self.y, self.y + self.h), slice(self.x, self.x + self.w))

    def as_xyxy(self) -> tuple[int, int, int, int]:
        return (self.x, self.y, self.x + self.w, self.y + self.h)


@dataclass(frozen=True)
class FrameLayout:
    width: int = DEFAULT_WIDTH
    height: int = DEFAULT_HEIGHT
    barcode_module: int = 16
    barcode_x: int = 32
    barcode_y: int = 28
    track_margin_x: int = 64
    track_y: int = 210
    track_h: int = 180
    bar_width: int = 22
    text_y: int = 430
    text_h: int = 256
    sweep_period: int = DEFAULT_SWEEP_PERIOD

    @property
    def barcode_rect(self) -> Rect:
        return Rect(
            self.barcode_x,
            self.barcode_y,
            BARCODE_GRID_COLS * self.barcode_module,
            BARCODE_GRID_ROWS * self.barcode_module,
        )

    @property
    def track_rect(self) -> Rect:
        return Rect(
            self.track_margin_x,
            self.track_y,
            self.width - 2 * self.track_margin_x,
            self.track_h,
        )

    @property
    def slit_y_slice(self) -> slice:
        mid = self.track_y + self.track_h // 2
        half = max(4, self.track_h // 16)
        return slice(mid - half, mid + half)

    @property
    def text_rect(self) -> Rect:
        return Rect(
            self.track_margin_x,
            self.text_y,
            self.width - 2 * self.track_margin_x,
            min(self.text_h, self.height - self.text_y - 16),
        )

    @classmethod
    def for_size(cls, width: int, height: int, sweep_period: int = DEFAULT_SWEEP_PERIOD) -> "FrameLayout":
        if width < 320 or height < 240:
            raise ValueError(f"Frame dimensions too small: {width}x{height} (minimum 320x240)")
        if width == DEFAULT_WIDTH and height == DEFAULT_HEIGHT:
            return cls(width=width, height=height, sweep_period=sweep_period)
        scale_x = width / DEFAULT_WIDTH
        scale_y = height / DEFAULT_HEIGHT
        scale = min(scale_x, scale_y)
        module = max(6, int(round(16 * scale)))
        bx = max(8, int(round(32 * scale_x)))
        by = max(8, int(round(28 * scale_y)))
        margin_x = max(16, int(round(64 * scale_x)))
        track_y = max(by + BARCODE_GRID_ROWS * module + 12, int(round(210 * scale_y)))
        track_h = max(48, int(round(180 * scale_y)))
        bar_w = max(8, int(round(22 * scale_x)))
        text_y = min(height - 80, track_y + track_h + max(16, int(round(40 * scale_y))))
        text_h = max(64, height - text_y - max(8, int(round(24 * scale_y))))
        return cls(
            width=width,
            height=height,
            barcode_module=module,
            barcode_x=bx,
            barcode_y=by,
            track_margin_x=margin_x,
            track_y=track_y,
            track_h=track_h,
            bar_width=bar_w,
            text_y=text_y,
            text_h=text_h,
            sweep_period=sweep_period,
        )


@dataclass(frozen=True)
class BarcodeDecodeResult:
    ok: bool
    frame_id: int | None
    crc_ok: bool
    crc_expected: int | None
    crc_actual: int | None
    bbox: tuple[int, int, int, int] | None
    contrast: float
    reason: str


@dataclass(frozen=True)
class VideoMetadata:
    width: int
    height: int
    fps: float
    codec_name: str
    pix_fmt: str
    frame_pts_s: list[float]


# ---------------------------------------------------------------------------
# Font helpers
# ---------------------------------------------------------------------------


def _load_font(size: int, *, bold: bool = False) -> ImageFont.FreeTypeFont | ImageFont.ImageFont:
    candidates = FONT_CANDIDATES_BOLD if bold else FONT_CANDIDATES_REGULAR
    for path in candidates:
        if Path(path).is_file():
            return ImageFont.truetype(path, size=size)
    return ImageFont.load_default()


# ---------------------------------------------------------------------------
# CRC-8 & 24-bit Chroma-Safe Binary Tile Barcode
# ---------------------------------------------------------------------------


def crc8(data: bytes) -> int:
    """Compute standard CRC-8/SMBUS (poly=0x07, init=0x00, no reflect, xorout=0x00)."""
    crc = 0x00
    for byte in data:
        crc ^= byte
        for _ in range(8):
            if crc & 0x80:
                crc = ((crc << 1) ^ CRC8_POLY) & 0xFF
            else:
                crc = (crc << 1) & 0xFF
    return crc


def pack_frame_payload(frame_id: int) -> int:
    """Pack a 16-bit frame ID + 8-bit CRC-8 into a 24-bit integer."""
    if not (0 <= frame_id <= 0xFFFF):
        raise ValueError(f"frame_id must fit in uint16 (0..65535), got {frame_id}")
    checksum = crc8(frame_id.to_bytes(2, "big"))
    return (frame_id << 8) | checksum


def unpack_frame_payload(payload: int) -> tuple[int, int, int, bool]:
    """Unpack 24-bit value into (frame_id, crc_rx, crc_expected, crc_ok)."""
    payload &= 0xFFFFFF
    frame_id = (payload >> 8) & 0xFFFF
    crc_rx = payload & 0xFF
    crc_expected = crc8(frame_id.to_bytes(2, "big"))
    return frame_id, crc_rx, crc_expected, crc_rx == crc_expected


def build_barcode_matrix(frame_id: int) -> np.ndarray:
    """Build an 8x10 binary matrix (0=black, 1=white) with asymmetric finder border.

    Structure:
      - Outer ring (r=0,7 or c=0,9): solid WHITE (1) for crisp bounding-box localization.
      - Inner finder ring (r=1,6 or c=1,8): BLACK (0), EXCEPT asymmetric top-left
        orientation anchor at (1, 1) and (1, 2) = WHITE (1).
      - Data payload (r=2..5, c=2..7): 24 bits MSB-first (16-bit frame_id + 8-bit CRC-8).
    """
    payload = pack_frame_payload(frame_id)
    mat = np.zeros((BARCODE_GRID_ROWS, BARCODE_GRID_COLS), dtype=np.uint8)
    # Solid white outer perimeter
    mat[0, :] = 1
    mat[-1, :] = 1
    mat[:, 0] = 1
    mat[:, -1] = 1
    # Asymmetric top-left finder anchor (breaks all rotations and reflections)
    mat[1, 1] = 1
    mat[1, 2] = 1
    # 24 data bits (row-major, MSB first)
    for idx in range(24):
        bit = (payload >> (23 - idx)) & 1
        r = 2 + idx // BARCODE_DATA_COLS
        c = 2 + idx % BARCODE_DATA_COLS
        mat[r, c] = bit
    return mat


def render_barcode_rgb(frame_id: int, module_px: int = 16) -> np.ndarray:
    """Render barcode matrix as an RGB uint8 image (pure black 0 and pure white 255)."""
    if module_px < 2:
        raise ValueError(f"module_px must be >= 2, got {module_px}")
    mat = build_barcode_matrix(frame_id)
    scaled = np.repeat(np.repeat(mat, module_px, axis=0), module_px, axis=1)
    gray = scaled * np.uint8(255)
    return np.stack((gray, gray, gray), axis=-1)


def rgb_to_luma(rgb: np.ndarray) -> np.ndarray:
    """Convert RGB uint8/float image (H, W, 3) to BT.709 luminance float64 (0..255)."""
    arr = np.asarray(rgb, dtype=np.float64)
    return 0.2126 * arr[..., 0] + 0.7152 * arr[..., 1] + 0.0722 * arr[..., 2]


def _locate_barcode_bbox(luma: np.ndarray, search_roi: Rect | None = None) -> tuple[int, int, int, int] | None:
    """Auto-locate the bright rectangular outer finder frame of the barcode.

    Robust to all-black payloads (e.g. frame_id=0), adjacent bright text, scaling, and mild blur.
    """
    h, w = luma.shape
    if search_roi is None:
        x_off, y_off = 0, 0
        sub = luma[: max(1, h // 2), : max(1, w // 2)]
    else:
        x_off = max(0, search_roi.x)
        y_off = max(0, search_roi.y)
        x_end = min(w, search_roi.x + search_roi.w)
        y_end = min(h, search_roi.y + search_roi.h)
        if x_end - x_off < 20 or y_end - y_off < 16:
            return None
        sub = luma[y_off:y_end, x_off:x_end]

    hi = float(np.percentile(sub, 98))
    lo = float(np.percentile(sub, 10))
    if hi - lo < 50.0:
        return None
    thresh = lo + 0.62 * (hi - lo)
    mask = sub >= thresh
    sh, sw = mask.shape

    # Collect candidate horizontal top-edge runs (contiguous white spans >= min_bw)
    min_bw = max(32, min(sw // 8, 56))
    if search_roi is not None:
        min_bw = max(24, int(round(sw * 0.45)))

    best: tuple[float, tuple[int, int, int, int]] | None = None
    # Track already-tested x-intervals to avoid redundant work across rows of the same thick top bar
    visited_top: set[tuple[int, int, int]] = set()

    for y0 in range(sh - 24):
        row = mask[y0]
        if int(row.sum()) < min_bw:
            continue
        # Only inspect top edge transitions (above row is mostly non-solid)
        padded = np.empty(sw + 2, dtype=np.bool_)
        padded[0] = False
        padded[1:-1] = row
        padded[-1] = False
        diffs = np.diff(padded.view(np.int8))
        starts = np.flatnonzero(diffs == 1)
        ends = np.flatnonzero(diffs == -1)

        for x0_raw, x1_raw in zip(starts, ends):
            x0, x1 = int(x0_raw), int(x1_raw)
            bw = x1 - x0
            if bw < min_bw:
                continue
            key = (y0 // 4, x0 // 4, x1 // 4)
            if key in visited_top:
                continue
            visited_top.add(key)

            # Skip interior rows of a thick top border (row directly above also solid white)
            if y0 > 0 and float(mask[y0 - 1, x0:x1].mean()) > 0.80:
                continue

            bh_lo = max(24, int(round(bw * 0.62)))
            bh_hi = min(sh - y0, int(round(bw * 1.02)))
            if bh_hi <= bh_lo:
                continue

            # Edge strip widths scale with barcode width (1 module = bw / 10)
            strip = max(2, int(round(bw * 0.045)))
            left_col = mask[y0 : y0 + bh_hi, x0 : min(x1, x0 + strip)].mean(axis=1)
            right_col = mask[y0 : y0 + bh_hi, max(x0, x1 - strip) : x1].mean(axis=1)

            # Cumulative vertical support so we stop where left/right white borders end
            side_ok = (left_col >= 0.70) & (right_col >= 0.70)
            if not np.any(side_ok[bh_lo - 1 :]):
                continue

            # Bottom row density for candidate y1 in [y0 + bh_lo, y0 + bh_hi]
            # Pick the lowest row (within aspect range) whose bottom span AND side borders are solid
            cand_slice = mask[y0 + bh_lo - 1 : y0 + bh_hi, x0:x1]
            bot_dens = cand_slice.mean(axis=1)
            valid_offsets = np.flatnonzero(bot_dens >= 0.80)
            if valid_offsets.size == 0:
                continue

            # Group bottom rows; bottom border ends at the last row of the matching bottom bar
            y1_local = int(y0 + bh_lo - 1 + valid_offsets[-1] + 1)
            bh = y1_local - y0
            aspect = bw / bh
            if not (1.02 <= aspect <= 1.52):
                continue

            left_mean = float(left_col[:bh].mean())
            right_mean = float(right_col[:bh].mean())
            top_mean = float(mask[y0 : min(sh, y0 + strip), x0:x1].mean())
            bot_mean = float(mask[max(y0, y1_local - strip) : y1_local, x0:x1].mean())
            min_perim = min(top_mean, bot_mean, left_mean, right_mean)
            if min_perim < 0.72:
                continue

            # Prefer exact 10:8 (1.25) aspect ratio and complete bright perimeter
            score = abs(aspect - 1.25) * 2.0 + (1.0 - min_perim) * 3.0
            candidate = (x_off + x0, y_off + y0, bw, bh)
            if best is None or score < best[0]:
                best = (score, candidate)

    return best[1] if best is not None else None


def _sample_grid_luma(luma: np.ndarray, bbox: tuple[int, int, int, int]) -> np.ndarray:
    """Sample mean luminance from the central 40%x40% of each of the 8x10 modules."""
    x0, y0, bw, bh = bbox
    mod_w = bw / BARCODE_GRID_COLS
    mod_h = bh / BARCODE_GRID_ROWS
    samples = np.empty((BARCODE_GRID_ROWS, BARCODE_GRID_COLS), dtype=np.float64)
    img_h, img_w = luma.shape
    for r in range(BARCODE_GRID_ROWS):
        cy0 = max(0, int(round(y0 + (r + 0.30) * mod_h)))
        cy1 = min(img_h, max(cy0 + 1, int(round(y0 + (r + 0.70) * mod_h))))
        for c in range(BARCODE_GRID_COLS):
            cx0 = max(0, int(round(x0 + (c + 0.30) * mod_w)))
            cx1 = min(img_w, max(cx0 + 1, int(round(x0 + (c + 0.70) * mod_w))))
            samples[r, c] = float(luma[cy0:cy1, cx0:cx1].mean())
    return samples


def _decode_barcode_at_bbox(
    luma: np.ndarray,
    bbox: tuple[int, int, int, int],
    min_contrast: float,
) -> BarcodeDecodeResult:
    """Sample and validate a 24-bit CRC-8 barcode at an exact candidate bounding box."""
    samples = _sample_grid_luma(luma, bbox)
    # Outer white perimeter values
    outer_vals = np.concatenate([samples[0, :], samples[-1, :], samples[1:-1, 0], samples[1:-1, -1]])
    # Known black modules in the inner finder ring (all except (1,1) and (1,2))
    inner_black_coords = [
        (1, c) for c in range(3, BARCODE_GRID_COLS - 1)
    ] + [
        (BARCODE_GRID_ROWS - 2, c) for c in range(1, BARCODE_GRID_COLS - 1)
    ] + [
        (r, 1) for r in range(2, BARCODE_GRID_ROWS - 2)
    ] + [
        (r, BARCODE_GRID_COLS - 2) for r in range(2, BARCODE_GRID_ROWS - 2)
    ]
    black_vals = np.array([samples[r, c] for r, c in inner_black_coords], dtype=np.float64)
    anchor_vals = np.array([samples[1, 1], samples[1, 2]], dtype=np.float64)

    white_ref = float(np.median(outer_vals))
    black_ref = float(np.median(black_vals))
    contrast = white_ref - black_ref
    if contrast < min_contrast:
        return BarcodeDecodeResult(
            ok=False,
            frame_id=None,
            crc_ok=False,
            crc_expected=None,
            crc_actual=None,
            bbox=bbox,
            contrast=contrast,
            reason="low_contrast",
        )

    mid = 0.5 * (white_ref + black_ref)
    # Verify outer white perimeter, inner black ring, and asymmetric white anchor
    if not (np.all(outer_vals > mid) and np.all(anchor_vals > mid) and np.all(black_vals < mid)):
        return BarcodeDecodeResult(
            ok=False,
            frame_id=None,
            crc_ok=False,
            crc_expected=None,
            crc_actual=None,
            bbox=bbox,
            contrast=contrast,
            reason="finder_mismatch",
        )

    payload = 0
    for r in range(2, 2 + BARCODE_DATA_ROWS):
        for c in range(2, 2 + BARCODE_DATA_COLS):
            bit = 1 if samples[r, c] >= mid else 0
            payload = (payload << 1) | bit

    frame_id, crc_rx, crc_expected, crc_ok = unpack_frame_payload(payload)
    if not crc_ok:
        return BarcodeDecodeResult(
            ok=False,
            frame_id=None,
            crc_ok=False,
            crc_expected=crc_expected,
            crc_actual=crc_rx,
            bbox=bbox,
            contrast=contrast,
            reason="crc_mismatch",
        )

    return BarcodeDecodeResult(
        ok=True,
        frame_id=frame_id,
        crc_ok=True,
        crc_expected=crc_expected,
        crc_actual=crc_rx,
        bbox=bbox,
        contrast=contrast,
        reason="ok",
    )


def decode_barcode(
    frame_rgb: np.ndarray,
    roi: Rect | None = None,
    *,
    min_contrast: float = 60.0,
) -> BarcodeDecodeResult:
    """Locate (or use explicit ROI), verify asymmetric finder & CRC-8, decode 16-bit frame ID."""
    luma = rgb_to_luma(frame_rgb) if frame_rgb.ndim == 3 else np.asarray(frame_rgb, dtype=np.float64)
    img_h, img_w = luma.shape
    candidates: list[tuple[int, int, int, int]] = []
    if roi is not None:
        located = _locate_barcode_bbox(luma, search_roi=roi)
        if located is not None:
            candidates.append(located)
        # Also test exact provided ROI + small ±2 px bloom offsets when tight ROI is given.
        for dx in (0, -1, 1, -2, 2):
            for dy in (0, -1, 1):
                cx = max(0, min(img_w - 1, roi.x + dx))
                cy = max(0, min(img_h - 1, roi.y + dy))
                cw = min(roi.w, img_w - cx)
                ch = min(roi.h, img_h - cy)
                if cw >= 20 and ch >= 16:
                    cand = (cx, cy, cw, ch)
                    if cand not in candidates:
                        candidates.append(cand)
    else:
        located = _locate_barcode_bbox(luma, search_roi=None)
        if located is not None:
            candidates.append(located)
            lx, ly, lw, lh = located
            # Small ±2 px bloom refinement around auto-located box if first try fails.
            for dw in (2, 4, -2):
                for dx in (0, -1, 1):
                    cx = max(0, min(img_w - 1, lx + dx))
                    cw = min(lw + dw, img_w - cx)
                    if cw >= 20:
                        cand = (cx, ly, cw, lh)
                        if cand not in candidates:
                            candidates.append(cand)

    if not candidates:
        return BarcodeDecodeResult(
            ok=False,
            frame_id=None,
            crc_ok=False,
            crc_expected=None,
            crc_actual=None,
            bbox=None,
            contrast=0.0,
            reason="finder_not_found",
        )

    first_res: BarcodeDecodeResult | None = None
    for cand in candidates:
        res = _decode_barcode_at_bbox(luma, cand, min_contrast)
        if res.ok:
            return res
        if first_res is None:
            first_res = res

    assert first_res is not None
    return first_res


# ---------------------------------------------------------------------------
# Deterministic Synthetic Test Pattern Generator
# ---------------------------------------------------------------------------


def vernier_bar_center_x(frame_id: int, layout: FrameLayout) -> float:
    """Constant-speed wrapping position of the moving vernier bar center."""
    track = layout.track_rect
    usable_w = max(1, track.w - layout.bar_width - 16)
    phase = (frame_id % max(1, layout.sweep_period)) / max(1, layout.sweep_period - 1)
    return track.x + 8 + layout.bar_width / 2 + phase * usable_w


def _render_static_canvas(layout: FrameLayout) -> Image.Image:
    """Pre-render static dark editor background, vernier track ticks, and text sharpness ROI."""
    img = Image.new("RGB", (layout.width, layout.height), (17, 22, 29))
    draw = ImageDraw.Draw(img)
    scale = min(layout.width / DEFAULT_WIDTH, layout.height / DEFAULT_HEIGHT)

    # Top header divider
    header_bottom = layout.barcode_y + BARCODE_GRID_ROWS * layout.barcode_module + max(10, int(20 * scale))
    draw.line(
        [(layout.track_margin_x, header_bottom), (layout.width - layout.track_margin_x, header_bottom)],
        fill=(42, 52, 65),
        width=1,
    )

    # Vernier track card
    tr = layout.track_rect
    draw.rectangle([tr.x, tr.y, tr.x + tr.w - 1, tr.y + tr.h - 1], fill=(24, 32, 43), outline=(51, 65, 85), width=1)
    # Fine vertical reference ticks every 64px (scaled)
    tick_step = max(16, int(round(64 * scale)))
    for tx in range(tr.x + tick_step, tr.x + tr.w, tick_step):
        draw.line([(tx, tr.y + 4), (tx, tr.y + 18)], fill=(71, 85, 105), width=1)
        draw.line([(tx, tr.y + tr.h - 19), (tx, tr.y + tr.h - 5)], fill=(71, 85, 105), width=1)
    # Center baseline
    mid_y = tr.y + tr.h // 2
    draw.line([(tr.x + 1, mid_y), (tr.x + tr.w - 2, mid_y)], fill=(45, 55, 72), width=1)
    label_font = _load_font(max(10, int(round(12 * scale))))
    draw.text((tr.x + 10, tr.y - max(16, int(round(18 * scale)))), "VERNIER SWEEP TRACK (SLIT-SCAN SPECTROGRAM ROI)", fill=(148, 163, 184), font=label_font)

    # Text sharpness ROI card (bottom)
    txr = layout.text_rect
    draw.rectangle([txr.x, txr.y, txr.x + txr.w - 1, txr.y + txr.h - 1], fill=(13, 17, 23), outline=(42, 52, 65), width=1)
    tab_h = max(18, int(round(26 * scale)))
    draw.rectangle([txr.x + 1, txr.y + 1, txr.x + txr.w - 2, txr.y + tab_h], fill=(22, 27, 34))
    draw.line([(txr.x, txr.y + tab_h), (txr.x + txr.w - 1, txr.y + tab_h)], fill=(42, 52, 65), width=1)
    draw.text(
        (txr.x + 12, txr.y + max(2, (tab_h - int(round(12 * scale))) // 2 - 1)),
        "video_eval_sample.rs   UTF-8   1px/2px Sharpness & Chroma-Subsampling ROI",
        fill=(148, 163, 184),
        font=label_font,
    )

    # 1px stroke monospace code lines
    code_font_1px = _load_font(max(10, int(round(14 * scale))), bold=False)
    line_step = max(13, int(round(21 * scale)))
    cy = txr.y + tab_h + max(8, int(round(14 * scale)))
    code_right_limit = txr.x + int(txr.w * 0.72)
    for idx, (text, color) in enumerate(CODE_SAMPLE_LINES):
        if cy + line_step > txr.y + txr.h - max(32, int(round(48 * scale))):
            break
        draw.text((txr.x + 14, cy), f"{idx + 1:2d}", fill=(100, 116, 139), font=code_font_1px)
        draw.text((txr.x + max(36, int(round(46 * scale))), cy), text, fill=color, font=code_font_1px)
        cy += line_step

    # 2px bold UI / code contrast line near bottom of text ROI
    code_font_2px = _load_font(max(12, int(round(19 * scale))), bold=True)
    ui_y = txr.y + txr.h - max(28, int(round(40 * scale)))
    draw.text(
        (txr.x + 14, ui_y),
        "2px UI:  SSIM 0.99  |  4:2:0 CHROMA  |  0123456789  ABCDEF",
        fill=(248, 250, 252),
        font=code_font_2px,
    )

    # High-frequency 1px / 2px vertical & horizontal hairline grating on the right side
    gx0 = max(code_right_limit + 16, txr.x + int(txr.w * 0.76))
    gy0 = txr.y + tab_h + max(10, int(round(14 * scale)))
    gw = (txr.x + txr.w - 16) - gx0
    gh = (ui_y - 12) - gy0
    if gw >= 48 and gh >= 40:
        half_w = gw // 2 - 6
        # 1px vertical grating (left)
        for x in range(gx0, gx0 + half_w, 2):
            draw.line([(x, gy0), (x, gy0 + gh)], fill=(241, 245, 249), width=1)
        # 2px horizontal grating (right)
        hx0 = gx0 + half_w + 12
        for y in range(gy0, gy0 + gh, 4):
            draw.rectangle([hx0, y, hx0 + half_w - 1, min(gy0 + gh, y + 1)], fill=(226, 232, 240))
        draw.text((gx0, gy0 + gh + 2), "1px V / 2px H", fill=(148, 163, 184), font=label_font)

    return img


class SyntheticFrameRenderer:
    """Renders deterministic test-pattern RGB frames for a given FrameLayout."""

    def __init__(self, layout: FrameLayout, fps: float = DEFAULT_FPS) -> None:
        self.layout = layout
        self.fps = fps
        self._base_canvas = _render_static_canvas(layout)
        scale = min(layout.width / DEFAULT_WIDTH, layout.height / DEFAULT_HEIGHT)
        self._counter_font = _load_font(max(14, int(round(28 * scale))), bold=True)
        self._meta_font = _load_font(max(10, int(round(14 * scale))), bold=False)

    def render_frame(self, frame_id: int) -> np.ndarray:
        """Render frame RGB uint8 array (H, W, 3) for the given 16-bit frame_id."""
        img = self._base_canvas.copy()
        draw = ImageDraw.Draw(img)
        lay = self.layout
        scale = min(lay.width / DEFAULT_WIDTH, lay.height / DEFAULT_HEIGHT)

        # (a) Top-left 24-bit chroma-safe barcode + readable frame counter
        bc = render_barcode_rgb(frame_id, module_px=lay.barcode_module)
        bc_img = Image.fromarray(bc)
        img.paste(bc_img, (lay.barcode_x, lay.barcode_y))

        info_x = lay.barcode_x + BARCODE_GRID_COLS * lay.barcode_module + max(16, int(round(28 * scale)))
        t_s = frame_id / self.fps if self.fps > 0 else 0.0
        draw.text(
            (info_x, lay.barcode_y + int(round(6 * scale))),
            f"FRAME {frame_id:05d}   T = {t_s:07.3f} s",
            fill=(248, 250, 252),
            font=self._counter_font,
        )
        draw.text(
            (info_x, lay.barcode_y + int(round(48 * scale))),
            f"24-bit CRC-8 barcode   {lay.width}x{lay.height} @ {self.fps:.2f} fps   SWEEP {lay.sweep_period}f",
            fill=(148, 163, 184),
            font=self._meta_font,
        )
        crc_val = crc8(frame_id.to_bytes(2, "big"))
        draw.text(
            (info_x, lay.barcode_y + int(round(74 * scale))),
            f"ID=0x{frame_id:04X}  CRC8=0x{crc_val:02X}  PAYLOAD=0x{pack_frame_payload(frame_id):06X}",
            fill=(125, 211, 252),
            font=self._meta_font,
        )

        # (b) Middle horizontal smooth moving vernier bar
        tr = lay.track_rect
        cx = int(round(vernier_bar_center_x(frame_id, lay)))
        half_w = lay.bar_width // 2
        x0 = max(tr.x + 2, cx - half_w)
        x1 = min(tr.x + tr.w - 3, cx + half_w)
        by0 = tr.y + 22
        by1 = tr.y + tr.h - 23
        # Outer colored stripes (test 4:2:0 chroma edge acuity) + pure white core
        draw.rectangle([x0, by0, x1, by1], fill=(56, 189, 248))
        stripe_w = max(2, lay.bar_width // 5)
        draw.rectangle([x0, by0, min(x1, x0 + stripe_w), by1], fill=(245, 158, 11))
        core_pad = max(2, lay.bar_width // 4)
        if x1 - x0 > 2 * core_pad:
            draw.rectangle([x0 + core_pad, by0, x1 - core_pad, by1], fill=(255, 255, 255))
        # Fine 1px vernier needle tick centered beneath the bar
        draw.line([(cx, tr.y + 4), (cx, tr.y + 21)], fill=(255, 255, 255), width=2)
        draw.line([(cx, tr.y + tr.h - 22), (cx, tr.y + tr.h - 5)], fill=(255, 255, 255), width=2)

        return np.asarray(img, dtype=np.uint8)


# ---------------------------------------------------------------------------
# Image Quality & Sharpness Metrics (SSIM, PSNR, Laplacian Variance)
# ---------------------------------------------------------------------------


def _gaussian_kernel_1d(size: int = 11, sigma: float = 1.5) -> np.ndarray:
    coords = np.arange(size, dtype=np.float64) - size // 2
    kernel = np.exp(-0.5 * (coords / sigma) ** 2)
    return kernel / kernel.sum()


def _convolve_separable_2d(img: np.ndarray, kernel: np.ndarray) -> np.ndarray:
    """Fast separable 2D convolution (valid mode) using pure numpy."""
    k = kernel.size
    # Convolve along columns
    padded_h = np.pad(img, ((0, 0), (0, 0)), mode="edge")
    out_w = padded_h.shape[1] - k + 1
    tmp = np.zeros((padded_h.shape[0], out_w), dtype=np.float64)
    for i in range(k):
        tmp += kernel[i] * padded_h[:, i : i + out_w]
    # Convolve along rows
    out_h = tmp.shape[0] - k + 1
    out = np.zeros((out_h, out_w), dtype=np.float64)
    for i in range(k):
        out += kernel[i] * tmp[i : i + out_h, :]
    return out


def compute_ssim(ref_rgb: np.ndarray, test_rgb: np.ndarray, win_size: int = 11, sigma: float = 1.5) -> float:
    """Compute Wang et al. (2004) mean SSIM on BT.709 luminance (range [-1, 1])."""
    x = rgb_to_luma(ref_rgb) if ref_rgb.ndim == 3 else np.asarray(ref_rgb, dtype=np.float64)
    y = rgb_to_luma(test_rgb) if test_rgb.ndim == 3 else np.asarray(test_rgb, dtype=np.float64)
    if x.shape != y.shape:
        raise ValueError(f"SSIM shape mismatch: {x.shape} vs {y.shape}")
    k = min(win_size, x.shape[0], x.shape[1])
    if k % 2 == 0:
        k -= 1
    if k < 3:
        raise ValueError(f"SSIM ROI too small: {x.shape}")

    kernel = _gaussian_kernel_1d(k, sigma)
    mu_x = _convolve_separable_2d(x, kernel)
    mu_y = _convolve_separable_2d(y, kernel)
    mu_x2 = mu_x * mu_x
    mu_y2 = mu_y * mu_y
    mu_xy = mu_x * mu_y

    sigma_x2 = np.maximum(0.0, _convolve_separable_2d(x * x, kernel) - mu_x2)
    sigma_y2 = np.maximum(0.0, _convolve_separable_2d(y * y, kernel) - mu_y2)
    sigma_xy = _convolve_separable_2d(x * y, kernel) - mu_xy

    c1 = (0.01 * 255.0) ** 2
    c2 = (0.03 * 255.0) ** 2
    num = (2.0 * mu_xy + c1) * (2.0 * sigma_xy + c2)
    den = (mu_x2 + mu_y2 + c1) * (sigma_x2 + sigma_y2 + c2)
    return float(np.mean(num / den))


def compute_psnr(ref_rgb: np.ndarray, test_rgb: np.ndarray) -> float | None:
    """Compute PSNR (dB) on BT.709 luminance. Returns None for exact zero-MSE match."""
    x = rgb_to_luma(ref_rgb) if ref_rgb.ndim == 3 else np.asarray(ref_rgb, dtype=np.float64)
    y = rgb_to_luma(test_rgb) if test_rgb.ndim == 3 else np.asarray(test_rgb, dtype=np.float64)
    if x.shape != y.shape:
        raise ValueError(f"PSNR shape mismatch: {x.shape} vs {y.shape}")
    mse = float(np.mean((x - y) ** 2))
    if mse == 0.0:
        return None
    return float(10.0 * math.log10((255.0 * 255.0) / mse))


def compute_laplacian_sharpness(img_rgb: np.ndarray) -> float:
    """Compute variance of the 3x3 discrete Laplacian on BT.709 luminance."""
    luma = rgb_to_luma(img_rgb) if img_rgb.ndim == 3 else np.asarray(img_rgb, dtype=np.float64)
    if luma.shape[0] < 3 or luma.shape[1] < 3:
        raise ValueError(f"Laplacian ROI too small: {luma.shape}")
    lap = (
        luma[:-2, 1:-1]
        + luma[2:, 1:-1]
        + luma[1:-1, :-2]
        + luma[1:-1, 2:]
        - 4.0 * luma[1:-1, 1:-1]
    )
    return float(np.var(lap))


# ---------------------------------------------------------------------------
# Subprocess Helpers: ffmpeg & ffprobe
# ---------------------------------------------------------------------------


def _require_tool(name: str) -> str:
    path = shutil.which(name)
    if not path:
        raise RuntimeError(f"Required executable not found on PATH: {name}")
    return path


def _parse_rate(rate_str: str | None) -> float:
    if not rate_str or rate_str == "0/0":
        return 0.0
    if "/" in rate_str:
        num_s, den_s = rate_str.split("/", 1)
        num, den = float(num_s), float(den_s)
        return num / den if den != 0 else 0.0
    return float(rate_str)


def probe_video(video_path: Path, timeout_s: float = DEFAULT_TIMEOUT_S) -> VideoMetadata:
    """Probe video stream dimensions, fps, codec, pix_fmt, and per-frame PTS via ffprobe."""
    ffprobe = _require_tool("ffprobe")
    if not video_path.is_file():
        raise FileNotFoundError(f"Video file not found: {video_path}")
    cmd = [
        ffprobe,
        "-v",
        "error",
        "-select_streams",
        "v:0",
        "-show_entries",
        "stream=width,height,r_frame_rate,avg_frame_rate,codec_name,pix_fmt",
        "-show_entries",
        "frame=pts_time,best_effort_timestamp_time",
        "-of",
        "json",
        str(video_path),
    ]
    proc = subprocess.run(cmd, capture_output=True, text=True, timeout=timeout_s, check=False)
    if proc.returncode != 0:
        raise RuntimeError(f"ffprobe failed (exit {proc.returncode}) on {video_path}: {proc.stderr.strip()}")
    data = json.loads(proc.stdout)
    streams = data.get("streams") or []
    if not streams:
        raise RuntimeError(f"No video stream found in {video_path}")
    stream = streams[0]
    width = int(stream["width"])
    height = int(stream["height"])
    fps = _parse_rate(stream.get("avg_frame_rate")) or _parse_rate(stream.get("r_frame_rate"))
    pts_list: list[float] = []
    for frame in data.get("frames") or []:
        raw_pts = frame.get("pts_time") or frame.get("best_effort_timestamp_time")
        if raw_pts is not None:
            pts_list.append(float(raw_pts))
    return VideoMetadata(
        width=width,
        height=height,
        fps=fps,
        codec_name=str(stream.get("codec_name", "unknown")),
        pix_fmt=str(stream.get("pix_fmt", "unknown")),
        frame_pts_s=pts_list,
    )


def encode_frames_to_mp4(
    frames: Iterator[np.ndarray] | list[np.ndarray],
    out_path: Path,
    width: int,
    height: int,
    fps: float = DEFAULT_FPS,
    crf: int = 16,
    preset: str = "fast",
    timeout_s: float = DEFAULT_TIMEOUT_S,
) -> None:
    """Encode raw RGB24 frames into H.264 yuv420p MP4 via ffmpeg stdin pipe."""
    ffmpeg = _require_tool("ffmpeg")
    out_path.parent.mkdir(parents=True, exist_ok=True)
    cmd = [
        ffmpeg,
        "-y",
        "-v",
        "error",
        "-f",
        "rawvideo",
        "-pix_fmt",
        "rgb24",
        "-s",
        f"{width}x{height}",
        "-r",
        f"{fps:.6f}",
        "-i",
        "-",
        "-c:v",
        "libx264",
        "-pix_fmt",
        "yuv420p",
        "-crf",
        str(crf),
        "-preset",
        preset,
        "-movflags",
        "+faststart",
        str(out_path),
    ]
    proc = subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    expected_bytes = width * height * 3
    try:
        assert proc.stdin is not None
        count = 0
        for frame in frames:
            arr = np.ascontiguousarray(frame, dtype=np.uint8)
            if arr.shape != (height, width, 3):
                raise ValueError(f"Frame shape {arr.shape} != expected ({height}, {width}, 3)")
            raw = arr.tobytes()
            if len(raw) != expected_bytes:
                raise RuntimeError(f"Unexpected frame byte length {len(raw)} != {expected_bytes}")
            proc.stdin.write(raw)
            count += 1
        if count == 0:
            raise ValueError("Refusing to encode zero frames")
        proc.stdin.close()
        proc.stdin = None
        _, stderr = proc.communicate(timeout=timeout_s)
        if proc.returncode != 0:
            raise RuntimeError(
                f"ffmpeg encode failed (exit {proc.returncode}) for {out_path}: {stderr.decode('utf-8', 'replace').strip()}"
            )
    except Exception:
        if proc.poll() is None:
            proc.kill()
            proc.wait(timeout=5)
        raise
    finally:
        if proc.stdin and not proc.stdin.closed:
            proc.stdin.close()
        if proc.stdout and not proc.stdout.closed:
            proc.stdout.close()
        if proc.stderr and not proc.stderr.closed:
            proc.stderr.close()


def iter_video_frames(
    video_path: Path,
    meta: VideoMetadata,
    timeout_s: float = DEFAULT_TIMEOUT_S,
) -> Iterator[np.ndarray]:
    """Stream decoded RGB24 frames from video_path via ffmpeg stdout pipe."""
    ffmpeg = _require_tool("ffmpeg")
    if not video_path.is_file():
        raise FileNotFoundError(f"Video file not found: {video_path}")
    frame_bytes = meta.width * meta.height * 3
    cmd = [
        ffmpeg,
        "-v",
        "error",
        "-i",
        str(video_path),
        "-f",
        "rawvideo",
        "-pix_fmt",
        "rgb24",
        "-",
    ]
    proc = subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    completed = False
    try:
        assert proc.stdout is not None
        while True:
            buf = bytearray()
            while len(buf) < frame_bytes:
                chunk = proc.stdout.read(frame_bytes - len(buf))
                if not chunk:
                    break
                buf.extend(chunk)
            if not buf:
                break
            if len(buf) != frame_bytes:
                raise RuntimeError(
                    f"Truncated frame from ffmpeg decoding {video_path}: got {len(buf)} bytes, expected {frame_bytes}"
                )
            yield np.frombuffer(buf, dtype=np.uint8).reshape((meta.height, meta.width, 3)).copy()
        stderr = proc.stderr.read() if proc.stderr else b""
        ret = proc.wait(timeout=timeout_s)
        if ret != 0:
            raise RuntimeError(
                f"ffmpeg decode failed (exit {ret}) on {video_path}: {stderr.decode('utf-8', 'replace').strip()}"
            )
        completed = True
    finally:
        if not completed and proc.poll() is None:
            proc.kill()
            proc.wait(timeout=5)
        if proc.stdout and not proc.stdout.closed:
            proc.stdout.close()
        if proc.stderr and not proc.stderr.closed:
            proc.stderr.close()


# ---------------------------------------------------------------------------
# Sequence Analysis & Video Spectrogram Pipeline
# ---------------------------------------------------------------------------


def _percentiles_ms(values: list[float]) -> dict[str, Any] | None:
    if not values:
        return None
    arr = np.asarray(values, dtype=np.float64)
    return {
        "samples": int(arr.size),
        "p50_ms": round(float(np.percentile(arr, 50)), 3),
        "p95_ms": round(float(np.percentile(arr, 95)), 3),
        "p99_ms": round(float(np.percentile(arr, 99)), 3),
        "max_ms": round(float(np.max(arr)), 3),
        "mean_ms": round(float(np.mean(arr)), 3),
    }


def _safe_mean(values: list[float]) -> float | None:
    return round(float(np.mean(values)), 4) if values else None


def analyze_frame_sequence(records: list[dict[str, Any]], reference_fps: float) -> dict[str, Any]:
    """Analyze decoded barcode IDs and timestamps for drops, duplicates, reorder, and pacing."""
    total = len(records)
    valid = [r for r in records if r["barcode_ok"] and r["frame_id"] is not None]
    failed = [r for r in records if not r["barcode_ok"]]

    dropped_events: list[dict[str, Any]] = []
    duplicate_events: list[dict[str, Any]] = []
    out_of_order_events: list[dict[str, Any]] = []

    dropped_count = 0
    prev_valid: dict[str, Any] | None = None
    for r in valid:
        curr_id = int(r["frame_id"])
        if prev_valid is not None:
            prev_id = int(prev_valid["frame_id"])
            delta_id = curr_id - prev_id
            # Handle clean 16-bit wraparound only near 65535 -> 0
            if delta_id < -32768:
                delta_id += 65536
            if delta_id == 0:
                duplicate_events.append(
                    {
                        "video_index": r["video_index"],
                        "frame_id": curr_id,
                        "pts_s": r["pts_s"],
                    }
                )
            elif delta_id > 1:
                missing = delta_id - 1
                dropped_count += missing
                dropped_events.append(
                    {
                        "video_index": r["video_index"],
                        "from_id": prev_id,
                        "to_id": curr_id,
                        "missing_count": missing,
                        "pts_s": r["pts_s"],
                    }
                )
            elif delta_id < 0:
                out_of_order_events.append(
                    {
                        "video_index": r["video_index"],
                        "prev_id": prev_id,
                        "frame_id": curr_id,
                        "pts_s": r["pts_s"],
                    }
                )
        prev_valid = r

    # Container PTS intervals between every adjacent video frame
    pts_intervals_ms: list[float] = []
    for i in range(1, total):
        dt_ms = (records[i]["pts_s"] - records[i - 1]["pts_s"]) * 1000.0
        pts_intervals_ms.append(round(dt_ms, 4))

    # Effective content-update intervals between consecutive unique decoded frame IDs
    content_intervals_ms: list[float] = []
    content_interval_indices: list[int] = []
    last_unique: dict[str, Any] | None = None
    for r in valid:
        if last_unique is None:
            last_unique = r
            continue
        if r["frame_id"] != last_unique["frame_id"]:
            dt_ms = (r["pts_s"] - last_unique["pts_s"]) * 1000.0
            content_intervals_ms.append(round(dt_ms, 4))
            content_interval_indices.append(r["video_index"])
            last_unique = r

    stall_pts = sum(1 for v in pts_intervals_ms if v > STALL_THRESHOLD_MS)
    stall_content = sum(1 for v in content_intervals_ms if v > STALL_THRESHOLD_MS)

    return {
        "total_frames": total,
        "valid_crc_frames": len(valid),
        "failed_crc_frames": len(failed),
        "decode_success_rate": round(len(valid) / total, 6) if total else 0.0,
        "decode_failure_rate": round(len(failed) / total, 6) if total else 0.0,
        "failure_reasons": _count_by(failed, "decode_reason"),
        "dropped_count": dropped_count,
        "duplicate_count": len(duplicate_events),
        "out_of_order_count": len(out_of_order_events),
        "dropped_events": dropped_events,
        "duplicate_events": duplicate_events,
        "out_of_order_events": out_of_order_events,
        "reference_fps": reference_fps,
        "pts_interval_ms": _percentiles_ms(pts_intervals_ms),
        "content_interval_ms": _percentiles_ms(content_intervals_ms),
        "stall_spikes_gt_33_3ms_pts": stall_pts,
        "stall_spikes_gt_33_3ms_content": stall_content,
        "pts_intervals_series_ms": pts_intervals_ms,
        "content_intervals_series_ms": content_intervals_ms,
        "content_interval_indices": content_interval_indices,
    }


def _count_by(rows: list[dict[str, Any]], key: str) -> dict[str, int]:
    counts: dict[str, int] = {}
    for row in rows:
        val = str(row.get(key, "unknown"))
        counts[val] = counts.get(val, 0) + 1
    return counts


def _parse_roi_arg(raw: str | None) -> Rect | None:
    if not raw:
        return None
    parts = [p.strip() for p in raw.split(",")]
    if len(parts) != 4:
        raise ValueError(f"ROI must be x,y,w,h (got {raw!r})")
    x, y, w, h = (int(p) for p in parts)
    if w <= 0 or h <= 0 or x < 0 or y < 0:
        raise ValueError(f"ROI dimensions must be positive (got {raw!r})")
    return Rect(x, y, w, h)


def analyze_video(
    video_path: Path,
    *,
    reference_fps: float = DEFAULT_FPS,
    sweep_period: int = DEFAULT_SWEEP_PERIOD,
    barcode_roi: Rect | None = None,
    layout_override: FrameLayout | None = None,
    expected_blur_ids: tuple[int, int] | None = None,
) -> tuple[dict[str, Any], np.ndarray]:
    """Decode video via ffmpeg, evaluate barcode/pacing/SSIM/PSNR/sharpness, build slit-scan array."""
    meta = probe_video(video_path)
    layout = layout_override or FrameLayout.for_size(meta.width, meta.height, sweep_period=sweep_period)
    renderer = SyntheticFrameRenderer(layout, fps=reference_fps)
    text_slice = layout.text_rect.as_slice()
    track_x_slice = slice(layout.track_rect.x, layout.track_rect.x + layout.track_rect.w)
    slit_y_slice = layout.slit_y_slice

    ref_cache: dict[int, tuple[np.ndarray, float]] = {}
    records: list[dict[str, Any]] = []
    slit_columns: list[np.ndarray] = []

    effective_fps = meta.fps if meta.fps > 0 else reference_fps
    for idx, frame in enumerate(iter_video_frames(video_path, meta)):
        pts_s = meta.frame_pts_s[idx] if idx < len(meta.frame_pts_s) else idx / effective_fps
        bc = decode_barcode(frame, roi=barcode_roi)

        # Build 1D slit-scan column from vernier bar horizontal track (luma averaged over thin band)
        slit_band = rgb_to_luma(frame[slit_y_slice, track_x_slice, :])
        slit_col = slit_band.mean(axis=0).astype(np.float32)
        slit_columns.append(slit_col)

        rec: dict[str, Any] = {
            "video_index": idx,
            "pts_s": round(pts_s, 6),
            "barcode_ok": bc.ok,
            "frame_id": bc.frame_id,
            "crc_ok": bc.crc_ok,
            "contrast": round(bc.contrast, 2),
            "decode_reason": bc.reason,
            "ssim": None,
            "psnr_db": None,
            "sharpness_ref": None,
            "sharpness_dec": None,
            "sharpness_ratio": None,
        }
        if bc.ok and bc.frame_id is not None:
            fid = bc.frame_id
            if fid not in ref_cache:
                ref_frame = renderer.render_frame(fid)
                ref_patch = ref_frame[text_slice]
                ref_sharp = compute_laplacian_sharpness(ref_patch)
                ref_cache[fid] = (ref_patch, ref_sharp)
            ref_patch, ref_sharp = ref_cache[fid]
            dec_patch = frame[text_slice]
            ssim_val = compute_ssim(ref_patch, dec_patch)
            psnr_val = compute_psnr(ref_patch, dec_patch)
            dec_sharp = compute_laplacian_sharpness(dec_patch)
            ratio = dec_sharp / ref_sharp if ref_sharp > 0 else None
            rec.update(
                ssim=round(ssim_val, 5),
                psnr_db=round(psnr_val, 3) if psnr_val is not None else None,
                sharpness_ref=round(ref_sharp, 3),
                sharpness_dec=round(dec_sharp, 3),
                sharpness_ratio=round(ratio, 5) if ratio is not None else None,
            )
        records.append(rec)

    if not slit_columns:
        raise RuntimeError(f"Decoded zero frames from {video_path}")

    # Slit-scan image: rows = track horizontal position (px), cols = video frame index
    slit_scan = np.stack(slit_columns, axis=1)

    seq = analyze_frame_sequence(records, reference_fps=reference_fps)
    ssim_vals = [r["ssim"] for r in records if r["ssim"] is not None]
    psnr_vals = [r["psnr_db"] for r in records if r["psnr_db"] is not None]
    sharp_ratio_vals = [r["sharpness_ratio"] for r in records if r["sharpness_ratio"] is not None]

    quality: dict[str, Any] = {
        "mean_ssim": _safe_mean(ssim_vals),
        "min_ssim": round(float(min(ssim_vals)), 5) if ssim_vals else None,
        "mean_psnr_db": round(float(np.mean(psnr_vals)), 3) if psnr_vals else None,
        "min_psnr_db": round(float(min(psnr_vals)), 3) if psnr_vals else None,
        "mean_sharpness_ratio": _safe_mean(sharp_ratio_vals),
        "min_sharpness_ratio": round(float(min(sharp_ratio_vals)), 5) if sharp_ratio_vals else None,
    }
    if expected_blur_ids is not None:
        lo, hi = expected_blur_ids
        clean_ssim = [r["ssim"] for r in records if r["ssim"] is not None and not (lo <= r["frame_id"] <= hi)]
        blur_ssim = [r["ssim"] for r in records if r["ssim"] is not None and (lo <= r["frame_id"] <= hi)]
        clean_sr = [r["sharpness_ratio"] for r in records if r["sharpness_ratio"] is not None and not (lo <= r["frame_id"] <= hi)]
        blur_sr = [r["sharpness_ratio"] for r in records if r["sharpness_ratio"] is not None and (lo <= r["frame_id"] <= hi)]
        quality["blur_segment"] = {
            "frame_id_range": [lo, hi],
            "clean_mean_ssim": _safe_mean(clean_ssim),
            "blurred_mean_ssim": _safe_mean(blur_ssim),
            "clean_mean_sharpness_ratio": _safe_mean(clean_sr),
            "blurred_mean_sharpness_ratio": _safe_mean(blur_sr),
        }

    report: dict[str, Any] = {
        "schema": "video_spectrogram_eval.v1",
        "video_path": str(video_path),
        "video_metadata": {
            "width": meta.width,
            "height": meta.height,
            "fps": round(meta.fps, 4),
            "codec_name": meta.codec_name,
            "pix_fmt": meta.pix_fmt,
            "frame_count": len(records),
        },
        "layout": asdict(layout),
        "sequence": seq,
        "quality": quality,
        "frames": records,
    }
    return report, slit_scan


# ---------------------------------------------------------------------------
# Visual Report Rendering: Video Spectrogram (4 Stacked Panels)
# ---------------------------------------------------------------------------


def _style_axis(ax: plt.Axes) -> None:
    ax.set_facecolor(PALETTE["bg"])
    ax.spines["top"].set_visible(False)
    ax.spines["right"].set_visible(False)
    ax.spines["left"].set_color("#cbd5e1")
    ax.spines["bottom"].set_color("#cbd5e1")
    ax.tick_params(colors=PALETTE["muted"], labelsize=9)
    ax.grid(True, axis="y", color=PALETTE["grid"], linewidth=0.8, alpha=0.9)
    ax.set_axisbelow(True)


def render_spectrogram_report_png(
    report: dict[str, Any],
    slit_scan: np.ndarray,
    out_png: Path,
    *,
    title: str = "Video Spectrogram Evaluation",
) -> None:
    """Render clean white editorial 4-panel PNG report with zero overlapping labels."""
    out_png.parent.mkdir(parents=True, exist_ok=True)
    seq = report["sequence"]
    quality = report["quality"]
    frames = report["frames"]
    total = max(1, seq["total_frames"])
    meta = report["video_metadata"]

    fig = plt.figure(figsize=(13.2, 13.4), facecolor=PALETTE["bg"])
    outer = GridSpec(
        4,
        1,
        figure=fig,
        height_ratios=[1.35, 1.05, 1.15, 0.95],
        hspace=0.48,
        left=0.075,
        right=0.935,
        top=0.885,
        bottom=0.058,
    )

    subtitle = (
        f"{meta['width']}x{meta['height']}  |  {meta['codec_name']} ({meta['pix_fmt']})  |  "
        f"{meta['fps']:.2f} fps  |  {seq['total_frames']} frames  |  "
        f"CRC valid: {seq['valid_crc_frames']}/{seq['total_frames']}"
    )
    fig.text(0.075, 0.966, title, fontsize=15, fontweight="bold", color=PALETTE["ink"])
    fig.text(0.075, 0.941, subtitle, fontsize=9.5, color=PALETTE["muted"])

    # ---- Panel 1: Slit-scan vernier strip ("video spectrogram") ----
    ax1 = fig.add_subplot(outer[0])
    ax1.set_facecolor(PALETTE["surface"])
    # Display bright moving vernier bar as high-contrast dark ink band on crisp light paper
    disp = np.clip(slit_scan / 255.0, 0.0, 1.0)
    track_h_px = slit_scan.shape[0]
    ax1.imshow(
        disp,
        aspect="auto",
        origin="lower",
        extent=(-0.5, total - 0.5, 0, track_h_px),
        cmap="bone_r",
        vmin=0.05,
        vmax=1.0,
        interpolation="nearest",
    )
    for ev in seq["dropped_events"]:
        ax1.axvline(ev["video_index"] - 0.5, color=PALETTE["red"], linewidth=1.2, alpha=0.85, linestyle="--")
    for ev in seq["duplicate_events"]:
        ax1.axvline(ev["video_index"], color=PALETTE["amber"], linewidth=1.2, alpha=0.85, linestyle=":")
    blur_info = quality.get("blur_segment")
    if blur_info:
        lo, hi = blur_info["frame_id_range"]
        b_indices = [r["video_index"] for r in frames if r["frame_id"] is not None and lo <= r["frame_id"] <= hi]
        if b_indices:
            ax1.axvspan(min(b_indices) - 0.5, max(b_indices) + 0.5, color=PALETTE["teal"], alpha=0.12)
    ax1.set_title("1. Slit-Scan Vernier Strip (Video Spectrogram)", loc="left", fontsize=11, fontweight="bold", color=PALETTE["ink"], pad=18)
    ax1.set_ylabel("Track X position (px)", fontsize=9.5, color=PALETTE["muted"])
    ax1.set_xlabel("Decoded video frame index", fontsize=9.5, color=PALETTE["muted"])
    ax1.spines["top"].set_visible(False)
    ax1.spines["right"].set_visible(False)
    ax1.spines["left"].set_color("#cbd5e1")
    ax1.spines["bottom"].set_color("#cbd5e1")
    ax1.tick_params(colors=PALETTE["muted"], labelsize=9)
    p1_handles = [
        Line2D([0], [0], color=PALETTE["red"], lw=1.3, ls="--", label=f"Drop ({seq['dropped_count']})"),
        Line2D([0], [0], color=PALETTE["amber"], lw=1.3, ls=":", label=f"Duplicate ({seq['duplicate_count']})"),
    ]
    if blur_info:
        p1_handles.append(
            Line2D([0], [0], color=PALETTE["teal"], lw=6, alpha=0.25, label=f"Blurred IDs {blur_info['frame_id_range'][0]}–{blur_info['frame_id_range'][1]}")
        )
    ax1.legend(
        handles=p1_handles,
        loc="lower right",
        bbox_to_anchor=(1.0, 1.01),
        ncol=len(p1_handles),
        frameon=False,
        fontsize=8.5,
        handlelength=1.8,
    )

    # ---- Panel 2: Inter-frame interval & stall timeline ----
    ax2 = fig.add_subplot(outer[1])
    _style_axis(ax2)
    pts_series = seq["pts_intervals_series_ms"]
    content_series = seq["content_intervals_series_ms"]
    content_idx = seq["content_interval_indices"]
    if pts_series:
        ax2.plot(
            np.arange(1, len(pts_series) + 1),
            pts_series,
            color=PALETTE["slate"],
            linewidth=1.1,
            linestyle="--",
            alpha=0.85,
            label="Container PTS interval",
        )
    if content_series:
        ax2.plot(
            content_idx,
            content_series,
            color=PALETTE["blue"],
            linewidth=1.5,
            label="Unique-frame interval",
        )
        spike_x = [x for x, y in zip(content_idx, content_series) if y > STALL_THRESHOLD_MS]
        spike_y = [y for y in content_series if y > STALL_THRESHOLD_MS]
        if spike_x:
            ax2.scatter(spike_x, spike_y, color=PALETTE["red"], s=24, zorder=4, label="Stall (>33.3 ms)")
    ax2.axhline(FRAME_INTERVAL_60HZ_MS, color=PALETTE["teal"], linewidth=1.0, linestyle="--", alpha=0.85, label="16.7 ms (60 Hz)")
    ax2.axhline(STALL_THRESHOLD_MS, color=PALETTE["amber"], linewidth=1.0, linestyle="--", alpha=0.9, label="33.3 ms (30 Hz / stall)")
    # Mark drop locations on baseline
    drop_x = [ev["video_index"] for ev in seq["dropped_events"]]
    if drop_x:
        ax2.scatter(drop_x, [2.0] * len(drop_x), marker="^", color=PALETTE["red"], s=34, zorder=5, label="Dropped ID gap")

    y_candidates = [40.0] + pts_series + content_series
    ax2.set_ylim(0.0, max(y_candidates) * 1.18)
    ax2.set_xlim(-0.5, total - 0.5)
    ax2.set_title("2. Inter-Frame Interval & Stall Timeline", loc="left", fontsize=11, fontweight="bold", color=PALETTE["ink"], pad=24)
    ax2.set_ylabel("Interval (ms)", fontsize=9.5, color=PALETTE["muted"])
    ax2.set_xlabel("Decoded video frame index", fontsize=9.5, color=PALETTE["muted"])
    ax2.legend(
        loc="lower left",
        bbox_to_anchor=(0.0, 1.01),
        ncol=6,
        frameon=False,
        fontsize=7.8,
        columnspacing=1.15,
        handlelength=1.5,
    )

    # ---- Panel 3: SSIM & Laplacian Sharpness Ratio over time ----
    ax3 = fig.add_subplot(outer[2])
    _style_axis(ax3)
    ax3_r = ax3.twinx()
    ax3_r.spines["top"].set_visible(False)
    ax3_r.spines["left"].set_visible(False)
    ax3_r.spines["right"].set_color("#cbd5e1")
    ax3_r.tick_params(colors=PALETTE["teal"], labelsize=9)

    valid_idx = [r["video_index"] for r in frames if r["ssim"] is not None]
    ssim_vals = [r["ssim"] for r in frames if r["ssim"] is not None]
    sr_idx = [r["video_index"] for r in frames if r["sharpness_ratio"] is not None]
    sr_vals = [r["sharpness_ratio"] for r in frames if r["sharpness_ratio"] is not None]

    if valid_idx:
        l1 = ax3.plot(valid_idx, ssim_vals, color=PALETTE["blue"], linewidth=1.6, label="Text ROI SSIM")
    else:
        l1 = []
    if sr_idx:
        l2 = ax3_r.plot(sr_idx, sr_vals, color=PALETTE["teal"], linewidth=1.6, linestyle="-", label="Laplacian sharpness ratio")
        ax3_r.axhline(1.0, color=PALETTE["teal"], linewidth=0.8, linestyle=":", alpha=0.6)
    else:
        l2 = []

    if blur_info:
        lo, hi = blur_info["frame_id_range"]
        b_indices = [r["video_index"] for r in frames if r["frame_id"] is not None and lo <= r["frame_id"] <= hi]
        if b_indices:
            ax3.axvspan(min(b_indices) - 0.5, max(b_indices) + 0.5, color=PALETTE["teal"], alpha=0.10)

    ssim_min = min(ssim_vals) if ssim_vals else 0.0
    ax3.set_ylim(max(-0.02, min(0.75, ssim_min - 0.05)), 1.03)
    sr_max = max(sr_vals) if sr_vals else 1.15
    sr_min = min(sr_vals) if sr_vals else 0.0
    ax3_r.set_ylim(min(-0.04, sr_min - 0.04), max(1.15, sr_max * 1.1))
    ax3.set_xlim(-0.5, total - 0.5)
    ax3.set_title("3. Text ROI SSIM & Laplacian Sharpness Ratio", loc="left", fontsize=11, fontweight="bold", color=PALETTE["ink"], pad=18)
    ax3.set_ylabel("SSIM (0–1)", fontsize=9.5, color=PALETTE["blue"])
    ax3.tick_params(axis="y", colors=PALETTE["blue"])
    ax3_r.set_ylabel("Sharpness ratio (dec / ref)", fontsize=9.5, color=PALETTE["teal"])
    ax3.set_xlabel("Decoded video frame index", fontsize=9.5, color=PALETTE["muted"])
    handles3 = l1 + l2
    if handles3:
        ax3.legend(
            handles=handles3,
            labels=[h.get_label() for h in handles3],
            loc="lower right",
            bbox_to_anchor=(1.0, 1.01),
            ncol=2,
            frameon=False,
            fontsize=8.5,
        )

    # ---- Panel 4: Summary Metrics Bar Chart (3 honest-unit sub-panels) ----
    inner = outer[3].subgridspec(1, 3, wspace=0.30)

    # 4a: Reliability & Quality (0-100%)
    ax4a = fig.add_subplot(inner[0])
    _style_axis(ax4a)
    q_labels = ["CRC decode", "Mean SSIM", "Sharpness\nratio"]
    q_vals = [
        seq["decode_success_rate"] * 100.0,
        (quality["mean_ssim"] or 0.0) * 100.0,
        (quality["mean_sharpness_ratio"] or 0.0) * 100.0,
    ]
    q_colors = [PALETTE["navy"], PALETTE["blue"], PALETTE["teal"]]
    bars_a = ax4a.bar(q_labels, q_vals, color=q_colors, width=0.58)
    ax4a.set_ylim(0, max(116.0, max(q_vals) * 1.18))
    ax4a.set_ylabel("Percent (%)", fontsize=9, color=PALETTE["muted"])
    ax4a.set_title("4a. Quality & Decode (%)", loc="left", fontsize=10, fontweight="bold", color=PALETTE["ink"], pad=8)
    for bar, val in zip(bars_a, q_vals):
        ax4a.text(bar.get_x() + bar.get_width() / 2, val + 2.0, f"{val:.1f}%", ha="center", va="bottom", fontsize=8.5, fontweight="bold", color=PALETTE["ink"])

    # 4b: Content-update interval percentiles (ms)
    ax4b = fig.add_subplot(inner[1])
    _style_axis(ax4b)
    ci = seq["content_interval_ms"] or {"p50_ms": 0.0, "p95_ms": 0.0, "p99_ms": 0.0, "max_ms": 0.0}
    p_labels = ["p50", "p95", "p99", "max"]
    p_vals = [ci["p50_ms"], ci["p95_ms"], ci["p99_ms"], ci["max_ms"]]
    p_colors = [PALETTE["slate"], PALETTE["blue"], PALETTE["amber"], PALETTE["red"]]
    bars_b = ax4b.bar(p_labels, p_vals, color=p_colors, width=0.58)
    ax4b.axhline(FRAME_INTERVAL_60HZ_MS, color=PALETTE["teal"], lw=0.9, ls="--", alpha=0.8)
    p_top = max(40.0, max(p_vals) * 1.24)
    ax4b.set_ylim(0, p_top)
    ax4b.set_ylabel("Interval (ms)", fontsize=9, color=PALETTE["muted"])
    ax4b.set_title("4b. Content Pacing (ms)", loc="left", fontsize=10, fontweight="bold", color=PALETTE["ink"], pad=8)
    for bar, val in zip(bars_b, p_vals):
        ax4b.text(bar.get_x() + bar.get_width() / 2, val + p_top * 0.02, f"{val:.1f}", ha="center", va="bottom", fontsize=8.5, fontweight="bold", color=PALETTE["ink"])

    # 4c: Event counts
    ax4c = fig.add_subplot(inner[2])
    _style_axis(ax4c)
    e_labels = ["Drops", "Dupes", "Reorder", "CRC\nfail"]
    e_vals = [seq["dropped_count"], seq["duplicate_count"], seq["out_of_order_count"], seq["failed_crc_frames"]]
    e_colors = [PALETTE["red"], PALETTE["amber"], PALETTE["purple_free_accent"], PALETTE["ink"]]
    bars_c = ax4c.bar(e_labels, e_vals, color=e_colors, width=0.58)
    e_top = max(4.0, max(e_vals) * 1.28 + 0.5)
    ax4c.set_ylim(0, e_top)
    ax4c.set_ylabel("Frames (count)", fontsize=9, color=PALETTE["muted"])
    ax4c.set_title("4c. Sequence Events (count)", loc="left", fontsize=10, fontweight="bold", color=PALETTE["ink"], pad=8)
    for bar, val in zip(bars_c, e_vals):
        ax4c.text(bar.get_x() + bar.get_width() / 2, val + e_top * 0.025, f"{int(val)}", ha="center", va="bottom", fontsize=8.5, fontweight="bold", color=PALETTE["ink"])

    fig.savefig(out_png, dpi=150, facecolor=PALETTE["bg"])
    plt.close(fig)


# ---------------------------------------------------------------------------
# Benchmark Analysis (--analyze-benchmark) matching window_benchmark / window_stalls
# ---------------------------------------------------------------------------


def _extract_benchmark_summary(data: dict[str, Any]) -> dict[str, Any]:
    """Parse window_benchmark.py (visible_screen.v1) or raw window_stalls.py diagnostics JSON."""
    is_visible_screen = data.get("schema") == "visible_screen.v1" or ("phases" in data and "carrier" in data)
    diag = data.get("diagnostics") if is_visible_screen else (data if "frames" in data and "phases" in data else None)
    if not is_visible_screen and diag is None:
        raise ValueError("Unrecognized benchmark JSON schema: expected window_benchmark.py (visible_screen.v1) or window_stalls.py diagnostics output")

    frame_rows: list[dict[str, Any]] = []
    stage_buckets: dict[str, list[float]] = {
        "encode": [],
        "wire": [],
        "reassembly": [],
        "decode": [],
        "gpu_present": [],
    }
    gpu_gaps_ms: list[tuple[float, float, int]] = []  # (at_ms, gap_ms, to_id)
    stall_markers: list[dict[str, Any]] = []
    drop_events: list[dict[str, Any]] = []
    gap_threshold_ms = 50.0

    if diag is not None:
        gap_threshold_ms = float(diag.get("gap_threshold_us", 50_000)) / 1000.0
        drop_events = list(diag.get("drops") or [])
        frames = sorted(diag.get("frames") or [], key=lambda f: f.get("gpu_us", f.get("first_us", f.get("id", 0))))
        prev_gpu_us: float | None = None
        for f in frames:
            encode_ms = f["encode_us"] / 1000.0 if isinstance(f.get("encode_us"), (int, float)) else None
            wire_ms = (
                (f["reassembled_us"] - f["first_us"]) / 1000.0
                if isinstance(f.get("reassembled_us"), (int, float)) and isinstance(f.get("first_us"), (int, float))
                else None
            )
            reasm_ms = (
                (f["decode_submit_us"] - f["reassembled_us"]) / 1000.0
                if isinstance(f.get("decode_submit_us"), (int, float)) and isinstance(f.get("reassembled_us"), (int, float))
                else None
            )
            decode_ms = (
                (f["decoded_us"] - f["decode_submit_us"]) / 1000.0
                if isinstance(f.get("decoded_us"), (int, float)) and isinstance(f.get("decode_submit_us"), (int, float))
                else None
            )
            gpu_present_ms = (
                (f["gpu_us"] - f["surface_us"]) / 1000.0
                if isinstance(f.get("gpu_us"), (int, float)) and isinstance(f.get("surface_us"), (int, float))
                else None
            )
            post_dec_ms = (
                (f["surface_us"] - f["decoded_us"]) / 1000.0
                if isinstance(f.get("surface_us"), (int, float)) and isinstance(f.get("decoded_us"), (int, float))
                else None
            )

            for key, val in (
                ("encode", encode_ms),
                ("wire", wire_ms),
                ("reassembly", reasm_ms),
                ("decode", decode_ms),
                ("gpu_present", gpu_present_ms),
            ):
                if val is not None and val >= 0:
                    stage_buckets[key].append(val)

            t_us = f.get("gpu_us", f.get("surface_us", f.get("first_us")))
            if isinstance(f.get("gpu_us"), (int, float)):
                if prev_gpu_us is not None:
                    gpu_gaps_ms.append((f["gpu_us"] / 1000.0, (f["gpu_us"] - prev_gpu_us) / 1000.0, int(f["id"])))
                prev_gpu_us = float(f["gpu_us"])

            frame_rows.append(
                {
                    "id": int(f["id"]),
                    "t_ms": round(t_us / 1000.0, 3) if isinstance(t_us, (int, float)) else None,
                    "encode_ms": round(encode_ms, 3) if encode_ms is not None else None,
                    "wire_ms": round(wire_ms, 3) if wire_ms is not None else None,
                    "reassembly_ms": round(reasm_ms, 3) if reasm_ms is not None else None,
                    "decode_ms": round(decode_ms, 3) if decode_ms is not None else None,
                    "post_decode_to_surface_ms": round(post_dec_ms, 3) if post_dec_ms is not None else None,
                    "gpu_present_ms": round(gpu_present_ms, 3) if gpu_present_ms is not None else None,
                    "fec_recovered": bool(f.get("fec_recovered", False)),
                }
            )

        for phase_name, phase in (diag.get("phases") or {}).items():
            for gap in phase.get("gaps") or []:
                stall_markers.append(
                    {
                        "phase": phase_name,
                        "from_id": gap.get("from_id"),
                        "to_id": gap.get("to_id"),
                        "gpu_gap_ms": round((gap.get("spacing", {}).get("gpu_us", 0)) / 1000.0, 3),
                        "drops_during_gap": gap.get("drops_during_gap") or {},
                    }
                )

    phases_summary: dict[str, Any] = {}
    if is_visible_screen:
        for pname, p in (data.get("phases") or {}).items():
            if not isinstance(p, dict):
                continue
            phases_summary[pname] = {
                "gpu_fps": p.get("gpu_fps"),
                "longest_gap_ms": p.get("longest_gap_ms"),
                "gpu_gap": p.get("gpu_gap"),
                "stages": p.get("stages") or {},
                "viewer_gpu_frames": p.get("viewer_gpu_frames"),
            }

    return {
        "schema": "video_spectrogram_benchmark.v1",
        "source_schema": data.get("schema", "window_stalls.diagnostics"),
        "carrier": data.get("carrier"),
        "view": data.get("view"),
        "requested_hz": data.get("requested_hz"),
        "has_per_frame_trace": diag is not None,
        "gap_threshold_ms": gap_threshold_ms,
        "drop_count": len(drop_events),
        "drop_count_matches_callbacks": diag.get("drop_count_matches_callbacks") if diag else None,
        "stall_count": len(stall_markers),
        "stalls": stall_markers,
        "stage_stats_ms": {k: _percentiles_ms(v) for k, v in stage_buckets.items() if v},
        "gpu_gap_stats_ms": _percentiles_ms([g[1] for g in gpu_gaps_ms]) if gpu_gaps_ms else None,
        "phases": phases_summary,
        "frames": frame_rows,
        "gpu_gaps": [{"at_ms": round(a, 3), "gap_ms": round(g, 3), "to_id": fid} for a, g, fid in gpu_gaps_ms],
        "drops": drop_events,
    }


def render_benchmark_report_png(summary: dict[str, Any], out_png: Path) -> None:
    """Render per-stage latency timeline + stall markers PNG from window_benchmark / window_stalls."""
    out_png.parent.mkdir(parents=True, exist_ok=True)
    fig = plt.figure(figsize=(13.2, 10.2), facecolor=PALETTE["bg"])
    gs = GridSpec(
        3,
        1,
        figure=fig,
        height_ratios=[1.35, 1.0, 0.95],
        hspace=0.48,
        left=0.075,
        right=0.955,
        top=0.865,
        bottom=0.07,
    )

    carrier_str = summary.get("carrier") or "unknown carrier"
    subtitle = (
        f"Source: {summary['source_schema']}  |  Carrier: {carrier_str}  |  "
        f"Stalls (>={summary['gap_threshold_ms']:.0f} ms): {summary['stall_count']}  |  "
        f"Drops: {summary['drop_count']}"
    )
    fig.text(0.075, 0.956, "Somewhere Screen-Share Stage Latency & Stall Report", fontsize=15, fontweight="bold", color=PALETTE["ink"])
    fig.text(0.075, 0.928, subtitle, fontsize=9.5, color=PALETTE["muted"])

    stage_specs = (
        ("encode_ms", "Encode (host)", PALETTE["navy"]),
        ("wire_ms", "Wire", PALETTE["blue"]),
        ("reassembly_ms", "Reassembly", PALETTE["teal"]),
        ("decode_ms", "Decode", PALETTE["amber"]),
        ("gpu_present_ms", "GPU present", PALETTE["slate"]),
    )

    ax1 = fig.add_subplot(gs[0])
    _style_axis(ax1)
    frames = [f for f in summary["frames"] if any(f.get(k) is not None for k, _, _ in stage_specs)]

    if frames:
        xs = np.arange(len(frames))
        bottoms = np.zeros(len(frames), dtype=np.float64)
        for key, label, color in stage_specs:
            vals = np.array([max(0.0, float(f[key])) if f.get(key) is not None else 0.0 for f in frames], dtype=np.float64)
            if np.any(vals > 0):
                ax1.bar(xs, vals, bottom=bottoms, width=0.82, color=color, label=label, edgecolor="none")
                bottoms += vals

        id_to_x = {f["id"]: i for i, f in enumerate(frames)}
        for stall in summary["stalls"]:
            tx = id_to_x.get(stall["to_id"])
            if tx is not None:
                ax1.axvline(tx, color=PALETTE["red"], linewidth=1.3, linestyle="--", alpha=0.9)
        ax1.set_title("1. Per-Frame Stage Latency Timeline", loc="left", fontsize=11, fontweight="bold", color=PALETTE["ink"], pad=20)
        ax1.set_xlabel("Ordered frame index", fontsize=9.5, color=PALETTE["muted"])
        ax1.set_ylabel("Stage duration sum (ms)", fontsize=9.5, color=PALETTE["muted"])
        ax1.set_ylim(0, max(18.0, float(np.max(bottoms)) * 1.22))
        ax1.legend(loc="lower right", bbox_to_anchor=(1.0, 1.02), ncol=5, frameon=False, fontsize=8.5)
    else:
        ax1.text(
            0.5,
            0.5,
            "No per-frame trace present.\nRun window_benchmark.py --diagnose to include per-frame stage timelines.",
            ha="center",
            va="center",
            transform=ax1.transAxes,
            fontsize=10.5,
            color=PALETTE["muted"],
        )
        ax1.set_title("1. Per-Frame Stage Latency Timeline", loc="left", fontsize=11, fontweight="bold", color=PALETTE["ink"], pad=10)

    # Panel 2: GPU inter-frame gap timeline
    ax2 = fig.add_subplot(gs[1])
    _style_axis(ax2)
    gaps = summary["gpu_gaps"]
    if gaps:
        gx = [g["at_ms"] for g in gaps]
        gy = [g["gap_ms"] for g in gaps]
        ax2.plot(gx, gy, color=PALETTE["blue"], linewidth=1.4, marker="o", markersize=3.5, label="GPU present gap")
        for drop in summary["drops"]:
            ax2.axvline(drop["at_us"] / 1000.0, color=PALETTE["red"], linewidth=1.0, linestyle=":", alpha=0.75)
        ax2.axhline(FRAME_INTERVAL_60HZ_MS, color=PALETTE["teal"], lw=1.0, ls="--", label="16.7 ms (60 Hz)")
        ax2.axhline(STALL_THRESHOLD_MS, color=PALETTE["amber"], lw=1.0, ls="--", label="33.3 ms (30 Hz)")
        ax2.axhline(summary["gap_threshold_ms"], color=PALETTE["red"], lw=1.0, ls="--", label=f"{summary['gap_threshold_ms']:.0f} ms (stall)")
        ax2.set_ylim(0, max(60.0, max(gy) * 1.18))
        ax2.set_xlabel("Viewer clock (ms from phase origin)", fontsize=9.5, color=PALETTE["muted"])
        ax2.set_ylabel("GPU gap (ms)", fontsize=9.5, color=PALETTE["muted"])
        ax2.legend(loc="lower right", bbox_to_anchor=(1.0, 1.01), ncol=4, frameon=False, fontsize=8.5)
    elif summary["phases"]:
        pnames = list(summary["phases"].keys())
        longest = [float(summary["phases"][p].get("longest_gap_ms") or 0.0) for p in pnames]
        bars = ax2.bar(pnames, longest, color=PALETTE["red"], width=0.45)
        ax2.axhline(summary["gap_threshold_ms"], color=PALETTE["amber"], lw=1.0, ls="--")
        top = max(60.0, max(longest) * 1.25)
        ax2.set_ylim(0, top)
        ax2.set_ylabel("Longest GPU gap (ms)", fontsize=9.5, color=PALETTE["muted"])
        for b, v in zip(bars, longest):
            ax2.text(b.get_x() + b.get_width() / 2, v + top * 0.02, f"{v:.1f} ms", ha="center", va="bottom", fontsize=8.5)
    ax2.set_title("2. Viewer GPU Present Gaps & Drop Markers", loc="left", fontsize=11, fontweight="bold", color=PALETTE["ink"], pad=18)

    # Panel 3: Stage p50 / p95 / p99 comparison
    ax3 = fig.add_subplot(gs[2])
    _style_axis(ax3)
    stats = summary["stage_stats_ms"]
    if not stats and summary["phases"]:
        # Fall back to first phase's aggregate stages
        merged: dict[str, dict[str, float]] = {}
        key_map = {
            "encode": "encode",
            "wire_first_to_last_slice": "wire",
            "reasm_to_dec_in": "reassembly",
            "decode": "decode",
            "surface_to_gpu": "gpu_present",
        }
        for p in summary["phases"].values():
            for raw_k, std_k in key_map.items():
                if raw_k in (p.get("stages") or {}) and p["stages"][raw_k]:
                    merged.setdefault(std_k, p["stages"][raw_k])
        stats = merged

    if stats:
        labels = list(stats.keys())
        x = np.arange(len(labels))
        w = 0.25
        p50 = [float(stats[k].get("p50_ms") or 0.0) for k in labels]
        p95 = [float(stats[k].get("p95_ms") or 0.0) for k in labels]
        p99 = [float(stats[k].get("p99_ms") or 0.0) for k in labels]
        ax3.bar(x - w, p50, width=w, color=PALETTE["teal"], label="p50")
        ax3.bar(x, p95, width=w, color=PALETTE["blue"], label="p95")
        ax3.bar(x + w, p99, width=w, color=PALETTE["navy"], label="p99")
        top = max(5.0, max(p50 + p95 + p99) * 1.25)
        ax3.set_ylim(0, top)
        ax3.set_xticks(x)
        ax3.set_xticklabels(labels)
        ax3.set_ylabel("Duration (ms)", fontsize=9.5, color=PALETTE["muted"])
        ax3.legend(loc="lower right", bbox_to_anchor=(1.0, 1.01), ncol=3, frameon=False, fontsize=8.5)
    ax3.set_title("3. Per-Stage Latency Percentiles (ms)", loc="left", fontsize=11, fontweight="bold", color=PALETTE["ink"], pad=18)

    fig.savefig(out_png, dpi=150, facecolor=PALETTE["bg"])
    plt.close(fig)


# ---------------------------------------------------------------------------
# Self-Test Mode
# ---------------------------------------------------------------------------


def run_self_test(out_dir: Path) -> dict[str, Any]:
    """Generate 120-frame reference & degraded 60 fps MP4s via ffmpeg, decode & assert all metrics."""
    out_dir.mkdir(parents=True, exist_ok=True)
    num_frames = 120
    fps = DEFAULT_FPS
    layout = FrameLayout.for_size(DEFAULT_WIDTH, DEFAULT_HEIGHT, sweep_period=num_frames)
    renderer = SyntheticFrameRenderer(layout, fps=fps)

    logger.info(f"Rendering {num_frames} synthetic {layout.width}x{layout.height} @ {fps:.0f} fps frames")
    raw_frames = [renderer.render_frame(i) for i in range(num_frames)]

    ref_mp4 = out_dir / "reference.mp4"
    deg_mp4 = out_dir / "degraded.mp4"
    encode_frames_to_mp4(raw_frames, ref_mp4, layout.width, layout.height, fps=fps, crf=14, preset="fast")

    # Build degraded sequence: 2 frame drops (IDs 25, 75), 2 duplicate/frozen frames (IDs 45, 90),
    # mild Gaussian blur on segment [55..69]. Total length remains 120 frames.
    blur_range = (55, 69)
    drop_ids = {25, 75}
    dup_ids = {45, 90}
    degraded_frames: list[np.ndarray] = []
    for fid, frame in enumerate(raw_frames):
        if fid in drop_ids:
            continue
        cur = frame
        if blur_range[0] <= fid <= blur_range[1]:
            cur = np.asarray(Image.fromarray(cur).filter(ImageFilter.GaussianBlur(radius=1.8)), dtype=np.uint8)
        degraded_frames.append(cur)
        if fid in dup_ids:
            degraded_frames.append(cur)

    encode_frames_to_mp4(degraded_frames, deg_mp4, layout.width, layout.height, fps=fps, crf=20, preset="fast")

    logger.info("Decoding and evaluating reference.mp4 via ffmpeg")
    ref_report, ref_slit = analyze_video(ref_mp4, reference_fps=fps, sweep_period=num_frames)
    logger.info("Decoding and evaluating degraded.mp4 via ffmpeg")
    deg_report, deg_slit = analyze_video(
        deg_mp4,
        reference_fps=fps,
        sweep_period=num_frames,
        expected_blur_ids=blur_range,
    )

    ref_png = out_dir / "video_spectrogram_reference.png"
    ref_json = out_dir / "video_spectrogram_reference.json"
    deg_png = out_dir / "video_spectrogram_report.png"
    deg_json = out_dir / "video_spectrogram_report.json"

    render_spectrogram_report_png(ref_report, ref_slit, ref_png, title="Video Spectrogram — Self-Test Reference (Clean)")
    ref_json.write_text(json.dumps(ref_report, indent=2, allow_nan=False) + "\n")
    render_spectrogram_report_png(
        deg_report,
        deg_slit,
        deg_png,
        title="Video Spectrogram — Self-Test Degraded (2 Drops, 2 Dupes, Blur 55–69)",
    )
    deg_json.write_text(json.dumps(deg_report, indent=2, allow_nan=False) + "\n")

    # Assertions
    rseq = ref_report["sequence"]
    dseq = deg_report["sequence"]
    rqual = ref_report["quality"]
    dblur = deg_report["quality"]["blur_segment"]
    checks: dict[str, bool] = {
        "ref_total_120": rseq["total_frames"] == num_frames,
        "ref_100pct_crc_valid": rseq["decode_failure_rate"] == 0.0 and rseq["valid_crc_frames"] == num_frames,
        "ref_zero_drops_dupes_reorder": (
            rseq["dropped_count"] == 0 and rseq["duplicate_count"] == 0 and rseq["out_of_order_count"] == 0
        ),
        "ref_high_ssim": (rqual["mean_ssim"] or 0.0) > 0.94,
        "deg_total_120": dseq["total_frames"] == num_frames,
        "deg_100pct_crc_valid": dseq["decode_failure_rate"] == 0.0 and dseq["valid_crc_frames"] == num_frames,
        "deg_exact_2_drops": dseq["dropped_count"] == 2,
        "deg_exact_2_duplicates": dseq["duplicate_count"] == 2,
        "deg_zero_reorder": dseq["out_of_order_count"] == 0,
        "ssim_clean_gt_blurred": (
            dblur["clean_mean_ssim"] is not None
            and dblur["blurred_mean_ssim"] is not None
            and dblur["clean_mean_ssim"] > dblur["blurred_mean_ssim"] + 0.02
        ),
        "sharpness_clean_gt_blurred": (
            dblur["clean_mean_sharpness_ratio"] is not None
            and dblur["blurred_mean_sharpness_ratio"] is not None
            and dblur["clean_mean_sharpness_ratio"] > dblur["blurred_mean_sharpness_ratio"] * 1.4
        ),
        "png_exists_gt_20kb": deg_png.is_file() and deg_png.stat().st_size > 20_000,
    }
    passed = all(checks.values())
    summary = {
        "schema": "video_spectrogram_selftest.v1",
        "passed": passed,
        "checks": checks,
        "artifacts": {
            "reference_mp4": str(ref_mp4),
            "degraded_mp4": str(deg_mp4),
            "reference_png": str(ref_png),
            "reference_json": str(ref_json),
            "degraded_png": str(deg_png),
            "degraded_png_bytes": deg_png.stat().st_size if deg_png.is_file() else 0,
            "degraded_json": str(deg_json),
        },
        "reference": {
            "decode_success_rate": rseq["decode_success_rate"],
            "dropped_count": rseq["dropped_count"],
            "duplicate_count": rseq["duplicate_count"],
            "mean_ssim": rqual["mean_ssim"],
            "mean_psnr_db": rqual["mean_psnr_db"],
            "mean_sharpness_ratio": rqual["mean_sharpness_ratio"],
        },
        "degraded": {
            "decode_success_rate": dseq["decode_success_rate"],
            "dropped_count": dseq["dropped_count"],
            "duplicate_count": dseq["duplicate_count"],
            "out_of_order_count": dseq["out_of_order_count"],
            "content_interval_ms": dseq["content_interval_ms"],
            "stall_spikes_gt_33_3ms_content": dseq["stall_spikes_gt_33_3ms_content"],
            "mean_ssim": deg_report["quality"]["mean_ssim"],
            "mean_psnr_db": deg_report["quality"]["mean_psnr_db"],
            "mean_sharpness_ratio": deg_report["quality"]["mean_sharpness_ratio"],
            "blur_segment": dblur,
        },
    }
    summary_path = out_dir / "selftest_summary.json"
    summary_path.write_text(json.dumps(summary, indent=2, allow_nan=False) + "\n")
    if not passed:
        failed = [k for k, ok in checks.items() if not ok]
        raise AssertionError(f"Self-test failed checks: {failed}. See {summary_path}")
    return summary


# ---------------------------------------------------------------------------
# CLI
# ---------------------------------------------------------------------------


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description="Video Spectrogram evaluation harness (24-bit barcode, slit-scan, SSIM, Laplacian sharpness)."
    )
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--self-test", action="store_true", help="Run full synthetic encode/decode/degrade self-test")
    mode.add_argument("--generate-video", type=Path, metavar="OUT_MP4", help="Generate deterministic test-pattern MP4")
    mode.add_argument("--analyze-video", type=Path, metavar="VIDEO", help="Analyze captured MP4/MOV recording")
    mode.add_argument(
        "--analyze-benchmark",
        type=Path,
        metavar="BENCHMARK_JSON",
        help="Render stage-latency & stall report from window_benchmark.py / window_stalls.py JSON",
    )
    parser.add_argument("--out-dir", type=Path, default=None, help="Output directory for PNG and JSON reports")
    parser.add_argument("--reference-fps", type=float, default=DEFAULT_FPS, help="Reference frame rate (default: 60)")
    parser.add_argument("--fps", type=float, default=DEFAULT_FPS, help="FPS for --generate-video (default: 60)")
    parser.add_argument("--frames", type=int, default=120, help="Frame count for --generate-video (default: 120)")
    parser.add_argument("--width", type=int, default=DEFAULT_WIDTH, help="Width for --generate-video (default: 1280)")
    parser.add_argument("--height", type=int, default=DEFAULT_HEIGHT, help="Height for --generate-video (default: 720)")
    parser.add_argument("--crf", type=int, default=14, help="x264 CRF for --generate-video (default: 14)")
    parser.add_argument(
        "--sweep-period",
        type=int,
        default=DEFAULT_SWEEP_PERIOD,
        help="Frames per vernier bar sweep (default: 120)",
    )
    parser.add_argument(
        "--barcode-roi",
        type=str,
        default=None,
        help="Optional barcode search ROI as x,y,w,h (auto-locates if omitted)",
    )
    return parser


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)

    if args.self_test:
        out_dir = args.out_dir or Path(tempfile.mkdtemp(prefix="video-spec-selftest-"))
        summary = run_self_test(out_dir)
        print(json.dumps(summary, indent=2, allow_nan=False))
        return 0

    if args.generate_video:
        layout = FrameLayout.for_size(args.width, args.height, sweep_period=args.sweep_period)
        renderer = SyntheticFrameRenderer(layout, fps=args.fps)
        logger.info(f"Generating {args.frames} frames ({args.width}x{args.height} @ {args.fps:.2f} fps) -> {args.generate_video}")
        encode_frames_to_mp4(
            (renderer.render_frame(i) for i in range(args.frames)),
            args.generate_video,
            layout.width,
            layout.height,
            fps=args.fps,
            crf=args.crf,
        )
        print(json.dumps({"generated": str(args.generate_video), "frames": args.frames, "fps": args.fps}))
        return 0

    if args.analyze_video:
        out_dir = args.out_dir or args.analyze_video.parent
        out_dir.mkdir(parents=True, exist_ok=True)
        roi = _parse_roi_arg(args.barcode_roi)
        report, slit_scan = analyze_video(
            args.analyze_video,
            reference_fps=args.reference_fps,
            sweep_period=args.sweep_period,
            barcode_roi=roi,
        )
        stem = args.analyze_video.stem
        out_png = out_dir / f"{stem}_spectrogram.png"
        out_json = out_dir / f"{stem}_spectrogram.json"
        render_spectrogram_report_png(report, slit_scan, out_png, title=f"Video Spectrogram — {args.analyze_video.name}")
        out_json.write_text(json.dumps(report, indent=2, allow_nan=False) + "\n")
        print(json.dumps({"report_json": str(out_json), "report_png": str(out_png), "sequence": report["sequence"], "quality": report["quality"]}, indent=2, allow_nan=False))
        return 0

    if args.analyze_benchmark:
        out_dir = args.out_dir or args.analyze_benchmark.parent
        out_dir.mkdir(parents=True, exist_ok=True)
        data = json.loads(args.analyze_benchmark.read_text())
        summary = _extract_benchmark_summary(data)
        out_png = out_dir / "benchmark_latency_report.png"
        out_json = out_dir / "benchmark_latency_summary.json"
        render_benchmark_report_png(summary, out_png)
        out_json.write_text(json.dumps(summary, indent=2, allow_nan=False) + "\n")
        print(
            json.dumps(
                {
                    "summary_json": str(out_json),
                    "report_png": str(out_png),
                    "stall_count": summary["stall_count"],
                    "drop_count": summary["drop_count"],
                    "stage_stats_ms": summary["stage_stats_ms"],
                },
                indent=2,
                allow_nan=False,
            )
        )
        return 0

    parser.error("No mode selected")
    return 2


if __name__ == "__main__":
    raise SystemExit(main())
