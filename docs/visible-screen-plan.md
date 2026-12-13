# Visible screen benchmark plan

The desktop viewer maintainer owns this proof. Measure the installed host agent and a feature-gated release build of the actual Somewhere viewer using the normal seat grant and renderer. GPU completion is the software boundary. Physical panel latency stays open until the optical test.

## Phase 1. Observe one window

Require an explicit benchmark build and command, a single peer and a view-only display grant. Exercise normal and Focus View. Match the attempt, actual media path, host witness and exact Stop. Reject missing GPU callbacks or a stale session. Never export pixels, input, cursor coordinates or raw identifiers.

## Phase 2. Repeat a controlled workload

Drive code scrolling, typing, cursor movement, move/resize and full-window video inside the test workspace. Compare 60 and 120 requested workload updates per second separately from host refresh and delivered cadence. Keep missed updates and partial attempts. Report capture, encode, transport, decode and GPU measurements only where actually recorded.

## What's Next

Interleave matched runs on both machines. Repeat under occlusion and after a physical route change. Keep the current policy if the comparison lacks coverage or quality evidence.

## Reproduce one run

Use an enrolled GNOME Wayland Linux host with one display, the user service
`plugged-in-agent.service`, saved display consent, FFmpeg and a trusted
Plugged-In Desktop build supporting `--host-frame-timings`. The latter reads
the exact session's retained timings after Stop. The existing seat access
rules apply. Install the real app in its normal trusted location. Keep the
agent and everyday viewer running.

On the Mac, in a dedicated Somewhere Desktop checkout, build once with
`cargo build --release --locked --features screen-benchmark`. The controller
uses that checkout's scripts and release binary over SSH. It creates a
temporary store for the test window. The Mac needs Python 3.10 or later.
Both machines need an unlocked graphical session. Use a test desktop with
no sensitive windows or notifications. The entire Linux display is visible
to the Mac while the connection is live. Get the operator's agreement first.

From the Linux graphical session in this repository, substitute the actual
SSH alias, remote checkout and trusted client path.

```sh
umask 077
QT_QPA_PLATFORM=wayland uv run --no-project --python 3.14 --with PySide6-Essentials \
  python -B scripts/window_benchmark.py --viewer tail-mac \
  --viewer-dir /absolute/path/to/somewhere-desktop \
  --host-client "$HOME/.local/bin/plugged-in-desktop" \
  --view normal --rate 60 --seconds 2 > normal-60.json
```

Launch from a third terminal or delay the command so both keyboards and
pointers have been idle for at least 30 seconds. A busy seat or unavailable
idle signal blocks startup. Escape in the Linux workspace stops the run.
Don't retry an interrupted run until both seats are clear. A nonzero exit
preserves the error and any partial evidence. Check Stop and release before
another attempt. The driver saves no images or video. Keep the JSON private
as the peer and session hashes can link runs.

## Interpret the results

* Use separate output files for normal/60, focus/120, focus/60 and normal/120.
  Reverse order on a repeat. Compare like builds, routes, dimensions, host
  load and actual change counts. A single pass is a diagnostic.
* The five workloads scroll generated code, send key events only to the
  test editor, move a drawn pointer, move and resize a Qt child window and
  play an in-memory FFmpeg test pattern. They do not measure real pointer
  transport, OS window dragging, remote typing or input-to-photon timing.
* Rate means requested changes per second. It changes neither the stream
  policy nor the monitor refresh rate. Each phase lasts 2 to 6 seconds.
  The viewer timestamps phase markers on receipt over SSH. Discard the
  first 250 ms of each window. Marker delay and frames in transit can still
  blur boundaries.
* Match host send, viewer decode and GPU completion by frame ID within
  one exact grant. Count submissions separately. Report GPU cadence, gap
  percentiles and the longest gap including both window edges. Reject a
  phase with fewer than two matched frames or missing encode/decode timing.
  Inspect coverage and gaps before interpreting latency on surviving frames.
* Host stages include capture queueing, encode and send. Viewer stages
  include first-to-last slice arrival, decode and render completion. The
  slice span is not one-way network latency. Source-to-GPU uses the minimum
  RTT clock exchange and reports half that RTT as the potential asymmetry
  error, excluding clock drift. The source timestamp can fall back to
  capture time. Without a usable exchange omit that estimate. Flag impossible
  clock order and early GPU callbacks. The optical rig remains necessary.
* An app can be uncovered but inactive. This test requires continuous native
  focus after the first GPU frame, a stricter condition than visibility.
  It cannot certify scanout or panel response.

Offline checks run without opening either display.

```sh
cd scripts
uv run --no-project --python 3.14 python -B -m unittest test_window_benchmark test_federated_screen_probe
```
