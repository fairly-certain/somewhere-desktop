# Agent Guidelines for `somewhere-desktop`

## Shared Working Tree & Orientation
- Run `git rev-parse --show-toplevel && git status -sb` before editing. Stage ONLY explicit paths you touched; never run `git add -A`, `git stash`, or revert another agent's dirty files.
- Prefix plain-Cargo commands with `env -u RUSTUP_TOOLCHAIN -u RUSTFLAGS -u CARGO_BUILD_BUILD_DIR` (matching `DIST_CARGO_ENV` in `Makefile`), and give parallel agents distinct `CARGO_TARGET_DIR` paths to avoid shared target-dir lock stalls.

## Unified Pin Hygiene
- Keep all `fairly-certain/plugged-in` pins in `Cargo.toml` at one exact 40-char SHA, and keep `plugged-in-desktop-surface` pointed at a `plugged-in-desktop` commit that resolves the **exact same** `plugged-in` SHA so `Cargo.lock` never splits into two copies of `plugged-in-media`/`plugged-in-wgpu`.
- Run `make pins tokens path-deps codesign fmt` after any manifest, lockfile, or packaging change (`make pins` validates both `check-rune-pins.py` and `check-plugged-in-pins.py`).

## Screen-Share & 120 Hz Viewer Invariants
- Never strip or clamp `max_fps` below the negotiated receiver ceiling on live screen-share paths.
- Pass `--rune-trace-out <path.json>` (zero cost when omitted) to dump live Rune UI/GPU/`PresentWorker` spans on exit for `plugged-in-bench analyze-trace --perfetto-out <merged.json> --rune-trace <path.json>`.
- Measure fresh GPU and present latency with `python3 scripts/window_benchmark.py --viewer <ssh-alias> --viewer-dir <abs-path> --diagnose --rune-trace-out <path.json>` (the script invokes `somewhere-desktop --screen-benchmark <view>` on the viewer).
- Run `make ast-grep` (included in `make check`) to verify the structural rules in `lint/ast-grep/`:
  - `no-bare-thread-spawn-backend`: use `IdleWorker<Q, W>` (`src/backend/idle_worker.rs`) for backend workers (lazy spawn, idle exit, non-blocking `Drop`), and reserve bare thread spawns for documented long-lived homes.
  - `no-cursor-parse-u64`: parse daemon cursors with `LiveCursor` (`authority:epoch:seq`), never `.parse::<u64>()`.
  - `no-unconditional-ui-update`: default to `.update_if(|s, tx| ...)` and guard async view reads with `snapshot_gen` / `ApplyGuard` fencing so stale or unchanged snapshots never rebuild the UI.
- Root `clippy.toml` enforces the 4-class boundary bans (`time`, `files`/`sqlite`, `process`, `spawn`, with `allow-unwrap/expect-in-tests = true`); `bash lint/planted/check.sh` proves every entry fires.
- Run `RUSTUP_TOOLCHAIN=ohm make check` for local dev loops (see `../AGENTS.md` and `Makefile` for Ohm build-dir and stock-cargo release/CI rules; `make check` runs `pins`, `tokens`, `path-deps`, `codesign`, `mobile`, `ast-grep`, `fmt`, `clippy`, `clippy-live`, and `test`).
- Run `make hooks` to install `.githooks` (`core.hooksPath=.githooks`; refuses to overwrite a different path unless `FORCE=1`) for fast pre-commit checks on the staged index snapshot (pins, tokens, path deps, codesign, `rustfmt --edition 2024 --check`, and `ast-grep scan --error=unused-suppression` on staged `.rs` files).

## Platform Installs & Signing
- **Linux:** `make install` / `make install-dev` dispatch to `./scripts/install-linux.sh --no-deps`. Never overwrite `~/.local/bin/somewhere-desktop` directly with `install` or `mv` because it is a managed symlink into `~/.local/share/somewhere-desktop/current/somewhere-desktop`.
- **macOS:** Install `/Applications/Somewhere.app` via `./scripts/install-macos.sh --profile release --dir /Applications` (`CODESIGN_IDENTITY` is auto-detected; override with `CODESIGN_IDENTITY="$(../somewhere/tools/scripts/detect-codesign-identity.sh)"` or `CODESIGN_IDENTITY="Apple Development: <your-signing-identity>"`), then verify with `codesign --verify --deep --strict --verbose=2 /Applications/Somewhere.app` and `../plugged-in/scripts/check-macos-codesign-contract.py --verify-installed`.

## Remote Desktop UI QA (Any `sw` Provider)
- After non-trivial UI, modal, toast, theme, or daemon-interaction changes, verify in an isolated Linux sandbox (Xvfb + openbox + lavapipe + live `swd --foreground` + MIT `cua-driver`) without touching the host display or daemon:
  - `make qa-remote` takes ~3–5 min cold; run it asynchronously / in background (defaults to `boat` `included_pool`; `daytona` with a 15m TTL is pre-approved as `payg` with credits when `boat` is full; ask before `modal` or other paid extras; set `SOMEWHERE_DIR=/path/to/somewhere` from linked worktrees; leave `QA_OUT` unset for a unique per-run temp dir; pass `--swd-bin` to `boat-desktop-qa.py` if testing an uninstalled local `swd` build).
  - Treat `report.json` (AT-SPI element assertions, geometry audits, and live daemon checks) as the executable pass/fail oracle; pulled screenshots serve as human or independent visual-review evidence rather than agent self-verification.
  - Keep physical hardware for GPU zero-copy / 120 Hz streaming, Wayland portals, and macOS `Somewhere.app` checks.

## Known Intentional Boundaries
- macOS `CVDisplayLink` phase imposes an irreducible cadence floor on `surface_to_gpu` present latency.
- Daemon view streaming shares a single multiplexed `/v1/events` stream rather than opening one SSE connection per view.
