"""Post-Stop frame diagnostics. No clock offset estimate or screen data required."""

import itertools
from collections import Counter

from federated_screen_probe import require

# Three 60 Hz refresh intervals. A diagnostic threshold, not a pass criterion.
GAP_US = 50_000


def view_frame(row, origin):
    event, stages = row["event"], row["stages_us"]
    first = event["viewer_first_slice_us"] - origin
    ready = first + stages["wire_first_to_last_slice"]
    submitted = ready + stages["reasm_to_dec_in"]
    return {
        "first_us": first,
        "reassembled_us": ready,
        "decode_submit_us": submitted,
        "decoded_us": submitted + stages["decode"],
        "surface_us": event["viewer_present_call_us"] - origin,
        "fec_recovered": event["fec_recovered"],
    }


def diagnose_stalls(windows, sent, decoded, gpu, drops, callback_count):
    """Use actual adjacent GPU completions, excluding window boundaries and transitions."""
    require(isinstance(drops, list), "missing_drop_trace")
    origin = min(start for start, _ in windows.values())
    host_origin = min(
        (
            row["event"]["source_pts_us"]
            for row in sent.values()
            if row["event"]["source_pts_us"] > 0
        ),
        default=0,
    )
    # Preserve missing observations. A sent frame need not reach decode or draw.
    frames = {}
    for fid in sorted(sent.keys() | decoded.keys()):
        frame = {"id": fid}
        if fid in sent:
            pts = sent[fid]["event"]["source_pts_us"]
            if pts > 0:
                frame["source_us"] = pts - host_origin
            frame["encode_us"] = sent[fid].get("stages_us", {}).get("encode")
        if fid in decoded:
            frame.update(view_frame(decoded[fid], origin))
        if fid in gpu:
            frame["gpu_us"] = gpu[fid]["event"]["present_ts_us"] - origin
        frames[fid] = frame
    events = [
        {"at_us": row["ts_us"] - origin, "id": row["frame_id"], "stage": row["stage"]}
        for row in sorted(drops, key=lambda x: x["ts_us"])
    ]
    phases = {}
    for name, (start, end) in windows.items():
        lo, hi = start - origin, end - origin
        drawn = sorted(
            (f for f in frames.values() if "gpu_us" in f and lo <= f["gpu_us"] < hi),
            key=lambda f: f["gpu_us"],
        )
        pauses = []
        for before, after in itertools.pairwise(drawn):
            a, b = before["gpu_us"], after["gpu_us"]
            if b - a < GAP_US:
                continue
            # Differences between the same two frame IDs at each stage. A negative
            # interval means the later presentation reached that stage earlier.
            spacing = {
                k: after[k] - before[k]
                for k in (
                    "source_us",
                    "first_us",
                    "reassembled_us",
                    "decode_submit_us",
                    "decoded_us",
                    "surface_us",
                    "gpu_us",
                )
                if k in before and k in after
            }
            pauses.append(
                {
                    "from_id": before["id"],
                    "to_id": after["id"],
                    "spacing": spacing,
                    "drops_during_gap": dict(
                        Counter(e["stage"] for e in events if a < e["at_us"] <= b)
                    ),
                    "other_submissions": sum(
                        a < f["surface_us"] <= b and f["id"] != after["id"]
                        for f in frames.values()
                        if "surface_us" in f
                    ),
                }
            )
        phases[name] = {
            "start_us": lo,
            "end_us": hi,
            "gaps": pauses,
            "slow_reassembly_ids": [
                f["id"] for f in drawn if f["reassembled_us"] - f["first_us"] >= GAP_US
            ],
        }
    return {
        "gap_threshold_us": GAP_US,
        "drop_count_matches_callbacks": len(events) == callback_count,
        "drops": events,
        "phases": phases,
        "frames": list(frames.values()),
    }
