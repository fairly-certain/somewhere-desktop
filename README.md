# Somewhere Desktop

> [!NOTE]
> **Very early alpha software.** Somewhere Desktop is in active development and is heavily tailored to the author's own setup and workflows while being made more general. Expect rough edges, breaking changes, and parts that assume a specific environment. Feedback, questions, and issues are very welcome.

Native, GPU-rendered cross-platform desktop app for **Somewhere** (FairlyCertain) on **macOS,
Linux, and Windows**, built with [Rune](https://github.com/anomalyco/rune) (`rune`, `rune-kit`,
`rune-theme-opencode`).

This directory is the new desktop client basis (`somewhere-desktop`, bundle ID
`dev.fairlycertain.somewhere`). The legacy SwiftUI app in `clients/macos/` was removed on 27
November 2026.

> **Status:** Phase 1 wired onto [`clients/core`](https://github.com/fairly-certain/somewhere/blob/d693574ca9d0dca63acd3b2e4bf5850e908a5bbd/clients/core/README.md). Interactive launches connect
> to the live daemon socket (`SW_SOCKET` / `SOMEWHERE_SOCKET`, defaulting to
> `~/.local/state/somewhere/sw-api.sock` with fallback to `~/.local/state/somewhere/sw-api.sock`)
> on a background worker thread and drive **Machines** (lifecycle, URLs/web proxy, loopback port
> forwards, raw-output log streaming, host readiness), **VPN** (tunnel controls, one-shot MFA code
> entry, hostname rules/exceptions, resolver guard, setup & gateway readiness), **Decisions**, and
> **Operations** (journal stages, cancel, undo). Headless `--snap` scenes and tests never touch user
> state or the live daemon.

## Getting started

### Prerequisites

- **Rust toolchain:** `1.100.0` (selected automatically by the repository's
  [`rust-toolchain.toml`](rust-toolchain.toml)).
- **macOS:** Xcode Command Line Tools (`xcode-select --install`); renders on Metal via `wgpu`.
- **Linux:** Wayland or X11 development libraries, PipeWire development headers (`libpipewire-0.3-dev`
  and `pkg-config` for native remote cursor shapes), plus Vulkan/Mesa (`libxkbcommon`, `libwayland`
  or `libx11`, and Vulkan ICD; `scripts/install-linux.sh` checks and installs missing dev packages
  automatically when building from source; on GPU-less Linux CI set
  `VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/lvp_icd.json` for headless `--snap`).
- **Windows:** MSVC toolchain (`x86_64-pc-windows-msvc` or `aarch64-pc-windows-msvc`) with Visual
  Studio C++ Build Tools; renders on DX12 via `wgpu`.

### Run the app

```sh
make run
```

Or directly with Cargo:

```sh
cargo run --manifest-path Cargo.toml
```

### Connect two computers over Tailscale

Sign in to the same Tailscale network on both computers. Run a current Somewhere daemon with
`--tailnet` on each. In **Devices**, choose **Review** beside the computer you recognise.
You can also start from **Settings → General → Connect a device**. Dismissing the Overview
offer only hides that reminder for the current Tailscale identity.

1. On the computer where you want to see the other machine's fleet, choose **Connect**.
2. On the computer sharing its fleet, select the first computer and choose **Allow fleet access**.
3. Review each approval. Both roles let a peer request private previews and tunnels subject to
   access checks. Viewing a screen and controlling input require separate permission.

**Connected** means the daemon received a recent authenticated response. Check the preview or
screen separately. If a network rule is missing, **Copy access request** copies a proposed grant
for an administrator to review. It does not change policy. An older daemon can still show existing
peers, but needs an update to offer this setup flow.

### Try computer sound from Linux to Mac

Use the live desktop builds and a direct Quinn connection. Install the
matching Linux agent and Plugged-In Desktop in `~/.local/bin`. Install
Homebrew Opus before building the Mac app to bundle the decoder.

1. On Mac, open **Devices**, select **Physical Display** and choose
   **View Screen** on the Linux peer. View-only mode works. Sidecar has
   no audio.
2. On Linux, open **Devices → Share sound**. Check the named output and
   choose **Allow once**. The current viewer can hear all apps and
   notifications on that output. The microphone stays off.
3. Within 90 seconds choose **Play sound** on Mac. Updated viewers can
   also ask before Linux approval. Cancel a pending request with
   **Cancel sound** or use **Retry sound** after a timeout.
4. **Mute** silences local playback only. On Linux, **Stop sound** ends
   audio without stopping video. After Stop, reconnect for a new grant.

An idle Linux host can still approve the next share before connecting.
A prompt opened during a share cannot authorise its replacement.

### Install & update on macOS (`/Applications/Somewhere.app`)

Build, bundle, ad-hoc sign, and install `Somewhere.app` into `/Applications` (and open or relaunch
it automatically):

```sh
# Optimized release build (recommended for daily use)
make install

# Fast incremental dev rebuild (~1-2s after code edits)
make install-dev

# Re-open the installed app later (or launch from Spotlight / Dock)
make open
```

To install into `~/Applications` instead of `/Applications`, pass
`INSTALL_DIR=~/Applications`. Re-running `make install` (or `install-dev`) after
any code change cleanly quits the running app, replaces the bundle in place, and relaunches it.

### Render headless scenes (no daemon or live OS services required)

Debug and release builds support the same fixture commands. On macOS, run
`/Applications/Somewhere.app/Contents/MacOS/somewhere-desktop --list-scenes`
with a build that includes release tooling. Pair `--scene` with an output
such as `--tree /tmp/somewhere-tree.json`. A scene alone exits with status 2.

Every screen is driven by pure fixture state so both humans and agents can verify layout, dark/light
themes, and OS capability states headlessly:

```sh
# List registered fixture scenes
cargo run --manifest-path Cargo.toml -- --list-scenes

# While Studio Mac views us, inspect the separate view-only action for that peer
cargo run -- --scene devices-host --tree /tmp/somewhere-host.json

# Render one scene to PNG
make snap SCENE=overview THEME=dark
make snap SCENE=windows-settings THEME=light

# Render every registered scene in both dark and light modes to /tmp/somewhere-desktop-snaps/
make snap-all
```

### Run checks and tests

```sh
make check
```

`check` runs:

1. `scripts/check-rune-pins.py` — confirms every `anomalyco/rune` dependency and
   `[patch.crates-io]` fork in `Cargo.toml` matches the same URL and commit SHA.
2. `scripts/check-design-tokens.py` — forbids raw colour literals outside `src/theme.rs` and
   enforces the 600-line non-test file-size cap.
3. `cargo fmt --all -- --check`
4. `cargo clippy --all-targets -- -D warnings`
5. `cargo test` — headless `rune::Runtime` interaction tests, AccessKit accessibility checks, and
   cross-OS capability parity tests.

## Documentation map

| Document | Covers |
| --- | --- |
| [`docs/architecture.md`](docs/architecture.md) | Workspace boundary, thin-client contract (`clients/core`), OS capability matrix, and phased wiring plan |
| [`docs/design-system.md`](docs/design-system.md) | Visual language (Swiss-timetable aesthetic on `rune-kit` tokens), 4 pt scale, AccessKit rules, and headless `--snap` verification |
| [`clients/core/README.md`](https://github.com/fairly-certain/somewhere/blob/d693574ca9d0dca63acd3b2e4bf5850e908a5bbd/clients/core/README.md) | Shared Rust client-runtime contract (`clients/core`) |

## Workspace isolation and Rune pin bumps

The desktop has its own Cargo workspace and lockfile. That isolates Rune's pre-release git revision and its 8 required
`[patch.crates-io]` vendor forks from the daemon workspace's `deny.toml` (`allow-git = []`) and
headless server CI.

When bumping Rune to a newer `anomalyco/rune` `dev` revision:

1. Check Rune's root `Cargo.toml` for any added or removed `[patch.crates-io]` entries and review
   Rune's `CHANGELOG.md`.
2. Update every `anomalyco/rune.git` `rev` in `Cargo.toml` to the same commit SHA.
3. Run `make check` and inspect rendered `--snap` PNGs before committing.

## Updating the core pin

Private staging uses an exact commit from `fairly-certain/somewhere`. Building
Desktop requires read access to that repository. When updating core, set the
same approved revision for `sw-client-core` (including its dev dependency) and
`sw-names` in `Cargo.toml`, then run `cargo check` to refresh `Cargo.lock`.
Check that each core package in the lockfile points to the official GitHub URL
and the approved commit. Run the locked Clippy, test and build checks before
committing the manifest and lockfile together.

### Measure the visible screen viewer

See the [visible screen benchmark](docs/visible-screen-plan.md) for a view-only Linux-to-Mac run, required consent, and limits of GPU timing.

### Diagnose a screen attempt

To see an existing Linux monitor from the Mac, open **Devices**, select
**Monitor**, turn off **Request mouse and keyboard control** and choose **View Screen** on
the Linux peer. Sidecar creates a virtual display. If GNOME asks on Linux,
select the monitor and choose **Share** promptly. The host waits up to 30
seconds for approval and the viewer can time out sooner. A saved permission
means the host can try to restore access. GNOME may ask again. If the attempt
ends before approval, retry while you can see both screens.

For the other direction, choose **View Screen** on the Mac peer from Linux.
If the Mac is already viewing Linux, the sharing banner also offers
**View Screen (View-Only)**. Stop Viewing closes the return view. Stop Sharing
Screen closes the stream you host. If the picture repeats inside itself, move
one viewer to a display outside the share.

On x86-64 Linux, a vendor AMD library can shadow the system Mesa driver.
If the host sends frames but Linux shows none, check `gst-inspect-1.0 vah265dec`.
With AMD's stack installed under `/opt/amdgpu`, the installer probes both
library paths using fresh GStreamer registries. If only the system path can
load the decoder, it selects that path and a separate registry for the app
menu launcher. Quit and reopen Somewhere from the menu to use the change.
This leaves the desktop binary, shell environment and system drivers alone.

In a build with `plugged-in-live`, set `SW_SCREEN_TRACE=1` before launching.
The device worker writes one `screen_attempt.v1` JSON record to stderr on
failure, replacement, timeout, Stop or shutdown. The flight recorder also
includes a live `screen_attempt` snapshot. The attempt counter is process-local.
Match the SHA-256 of the session ID across machines. Times are microseconds
since the local start. A null stage means it was not observed.

While connecting, the **First frame** line in Devices shows those same milestones in milliseconds
from start. Once live, choose **Show Diagnostics** to see it again. A dash means the milestone is pending. Decoded marks the first real
decoder output (`first_decoded_us`). Submitted marks the start of the first
successful surface push (`first_submitted_us`). GPU render complete marks the
first matched Rune completion (`first_gpu_complete_us`). Rune can skip frames,
so the milestones may refer to different frames. Choose **Cancel** while
waiting or **Stop Viewing** once live.

The viewer HUD and `screen_attempt.receiver` share per-attempt counters.
`gpu_confirmed` counts matched Rune completions. `session_submitted` is the
last pinned session sample and can lag the live counter. Session FPS can fall
back to submissions. Drop counts are events, which may overlap for a frame.
FEC counts recovered frames. A dash or JSON null means unavailable.
Control RTT measures a clock ping. Reassembly to decode includes queue time.
Bridge GPU timing is optional. None measures end-to-end display latency.

The viewer waits for a non-warmup GPU completion before enabling remote
input, subject to permission and pause state. GPU completion does not prove
physical scanout. A simulated tier hides the live carrier in this record.
Stop acknowledgement describes the daemon response. Verify host release
independently. Only the attempt object has this reduced set of fields. Treat
the rest of the bundle and other application logs as private.

### Verify a synthetic session between enrolled machines

Use an idle test pair with no existing viewer on either machine. The daemon
can replace an existing locally owned view. The script only checks occupancy
visible in the seat descriptor. Both machines need a running agent, existing
authorisation and the standard local daemon socket. The viewer also needs
`plugged-in-bench` on PATH with pinned sessions and test-card readback.

Start the read-only witness on the host. Copy the `peer_sha256` value from
its readiness line and run the viewer on the other machine within 45 seconds.

```sh
# Host
uv run --no-project --python 3.14 scripts/federated_screen_probe.py --witness | tee witness.jsonl
# Viewer
uv run --no-project --python 3.14 scripts/federated_screen_probe.py --peer-sha256 HOST_DIGEST > viewer.json
# Once both files are on one machine
uv run --no-project --python 3.14 scripts/federated_screen_probe.py --compare witness.jsonl viewer.json
```

The offline comparison accepts one host result with an optional preceding
readiness line and one viewer result. It prints one `synthetic_pair.v1` JSON
object with `passed` and `reasons`. Failure reports the first reason and exits
nonzero. Use fresh files for each attempt. The check matches both daemon
digests and the session digest. It cannot detect replay of a complete pair.

The viewer requests a view-only synthetic card, passes the grant over stdin
and runs an idle workload. It requires matching decoded and presented frame
IDs, zero injected input, a valid barcode, finite PSNR ≥ 38 dB and SSIM ≥ 0.97,
and no readback error. To diagnose a failed image, the viewer also records
luma PSNR, text PSNR and SSIM, maximum colour bar error and mean chroma
delta when available. Missing diagnostics are null and cannot override a failure.
The `viewer_timing` field uses distinct matched frame IDs. It reports the
viewer-clock rate between the first and last headless presentation
calls, gaps between calls and time from first received slice to the call.
The rate and gaps are null if any matched frame lacks a call timestamp.
The host-clock capture gaps use only consecutive delivered frame IDs with
increasing timestamps. No measurement subtracts timestamps across machines.
These measurements exclude startup, one-way transit time and physical scanout.
Cleanup requires a clean Stop reply for the request
naming that session. A lost Start reply without an ID leaves cleanup unconfirmed.
The host independently checks the synthetic source, disabled input, sent
frames, live carrier and subsequent seat release. Its last sample may precede
the last decoded frame. The viewer's diagnostic route may differ.
A headless presentation says nothing about window visibility or real capture.

### Stress two simultaneous directions

Use the same idle pair. Start one `--witness` on each machine first and save
their outputs as `host-a.jsonl` and `host-b.jsonl`. Use the printed digests in
the commands below. A starts waiting before B opens its viewer.

```sh
# On A, while both machines are idle
uv run --no-project --python 3.14 scripts/federated_screen_probe.py --return-to-sha256 B_DIGEST > viewer-a.json
# On B within 20 seconds, in another shell
uv run --no-project --python 3.14 scripts/federated_screen_probe.py --peer-sha256 A_DIGEST > viewer-b.json
# Collect all four fresh outputs, then compare offline
uv run --no-project --python 3.14 scripts/federated_screen_probe.py --compare-reciprocal host-a.jsonl viewer-b.json host-b.jsonl viewer-a.json
```

A waits for an advancing view-only synthetic stream to B. It rechecks the
peer, session, source, permission and lockdown before requesting the return
view. Each viewer stops only its own session. The comparison checks both pairs,
opposite peer identities, distinct sessions and the first session observed at
return startup. It cannot prove simultaneous physical presentation. Reconcile
any missing Stop or host release before repeating the test.
