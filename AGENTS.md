# Agent Guidelines for `somewhere-desktop`

## Orientation
- Run `git rev-parse --show-toplevel && git status -sb` before editing. Stage ONLY explicit paths you touched; never `git add -A`, `git stash`, or revert another agent's dirty files.
- Prefix plain-Cargo commands with `env -u RUSTUP_TOOLCHAIN -u RUSTFLAGS -u CARGO_BUILD_BUILD_DIR` (matching `DIST_CARGO_ENV`), and give parallel agents distinct `CARGO_TARGET_DIR` paths. Use `RUSTUP_TOOLCHAIN=ohm make check` for the local loop.

## Canonical Owners
Import from the owner; never fork a local copy of these modules.

| Concern | Canonical owner |
| --- | --- |
| `keymap`, `push_errors`, `rune_trace`, `presentation` | `plugged-in-desktop-surface` (`crates/plugged-in-desktop-surface/src/`) |
| Backend worker threads | `IdleWorker<Q, W>` (`src/backend/idle_worker.rs`) |
| Coalesced frame/state slots | `CoalescedSlot<T>` (`src/screen_viewer_host.rs`) |
| Daemon view cursors | `LiveCursor` (`src/backend/views.rs`) |
| Clocks, files, processes, spawns | boundary ports; root `clippy.toml` bans the std/tokio paths |
| Update staging and install | `sw-desktop-updater` (no Rune, no Plugged-In) |

## Pin Hygiene
- Keep every `fairly-certain/plugged-in` pin at one exact 40-char SHA, and keep `plugged-in-desktop-surface` on a `plugged-in-desktop` commit resolving the **same** `plugged-in` SHA, so `Cargo.lock` never splits into two copies of `plugged-in-media`/`plugged-in-wgpu`.
- Run `make pins tokens path-deps codesign fmt` after any manifest, lockfile, or packaging change.

## Structural Guards
`make ast-grep` (in `make check`) scans `lint/ast-grep/*.yml` with `--error=unused-suppression`. Each rule needs planted cases in `lint/ast-grep-tests/<id>-test.yml` and a `files:` glob that matches real files (`make lint-scopes` proves both). Active rules: `no-forbidden-local-module`, `no-uncoalesced-frame-slot`, `no-rune-in-updater`, `no-bare-thread-spawn-backend`, `no-cursor-parse-u64`, `no-unconditional-ui-update`. Read the rule file for its owner and the fix.

## Screen-Share & 120 Hz Viewer
- Never strip or clamp `max_fps` below the negotiated receiver ceiling on live screen-share paths.
- `--rune-trace-out <path.json>` (zero cost when omitted) dumps Rune UI/GPU/`PresentWorker` spans; measure fresh GPU and present latency with `python3 scripts/window_benchmark.py --viewer <ssh-alias> --viewer-dir <abs-path> --diagnose`.

## Check Contract
- `make check` = `pins tokens path-deps deny codesign mobile ast-grep ruff lint-scopes guard-parity test-scripts fmt clippy clippy-live lint-planted test`. Add a guard to both `Makefile` and `.github/workflows/check.yml`; `make guard-parity` fails otherwise.
- `make deny` runs `cargo deny check --deny unnecessary-skip` over `deny.toml` (warns locally when cargo-deny is missing, fails under `CI`). `.github/workflows/advisory-schedule.yml` sweeps advisories, bans and sources daily.
- `make test-scripts` discovers `scripts/test_*.py`, so a new suite cannot be skipped; `test_video_spectrogram_eval.py` stays in `test-video-scripts` (needs numpy/PIL/matplotlib).
- `bash lint/planted/check.sh` proves every `clippy.toml` disallowed path fires; annotate approved sites with `#[expect(clippy::disallowed_methods, reason = "home(<class>): ...")]`.
- Run `make hooks` to install `.githooks` (`core.hooksPath=.githooks`; refuses to overwrite a different path unless `FORCE=1`).

## Installs & Signing
- **Linux:** `make install` / `make install-dev` dispatch to `./scripts/install-linux.sh --no-deps`. Never overwrite `~/.local/bin/somewhere-desktop` directly; it is a managed symlink into `~/.local/share/somewhere-desktop/current/`.
- **macOS:** Install `/Applications/Somewhere.app` via `./scripts/install-macos.sh --profile release --dir /Applications`, then verify with `codesign --verify --deep --strict --verbose=2` and `../plugged-in/scripts/check-macos-codesign-contract.py --verify-installed`.

## Remote UI QA
- After non-trivial UI, modal, toast, theme, or daemon changes, run `make qa-remote` (isolated Xvfb + openbox + lavapipe + live `swd`) and treat `report.json` as the pass/fail oracle; screenshots are human evidence, not self-verification.

## Known Intentional Boundaries
- macOS `CVDisplayLink` phase imposes an irreducible cadence floor on `surface_to_gpu` present latency.
- Daemon view streaming shares one multiplexed `/v1/events` stream rather than one SSE connection per view.
