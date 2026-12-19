# Agent Guidelines for `somewhere-desktop`

## Shared Working Tree & Orientation
- Run `git rev-parse --show-toplevel && git status -sb` before editing. Stage ONLY explicit paths you touched; never run `git add -A`, `git stash`, or revert another agent's dirty files.

## Unified Pin Hygiene
- Keep all `fairly-certain/plugged-in` pins in `Cargo.toml` at one exact 40-char SHA, and keep `plugged-in-desktop-surface` pointed at a `plugged-in-desktop` commit that resolves the **exact same** `plugged-in` SHA so `Cargo.lock` never splits into two copies of `plugged-in-media`/`plugged-in-wgpu`.
- Run `make pins tokens path-deps codesign fmt` after any manifest, lockfile, or packaging change (`make pins` validates both `check-rune-pins.py` and `check-plugged-in-pins.py`).

## Screen-Share & 120 Hz Viewer Invariants
- Never strip or clamp `max_fps` below the negotiated receiver ceiling on live screen-share paths.
- Run `make check` before pushing to `main` (includes `clippy-live` with `--features plugged-in-live --all-targets -- -D warnings`, plus `pins`, `tokens`, `path-deps`, `codesign`, `mobile`, `fmt`, `clippy`, and `test`).
- Run `make hooks` to install `.githooks` (`core.hooksPath=.githooks`; refuses to overwrite a different path unless `FORCE=1`) for fast pre-commit checks on the staged index snapshot (pins, tokens, path deps, codesign, and `rustfmt --edition 2024 --check` on staged `.rs` files only).

## Local Rust Builds (Ohm)
- Use `RUSTUP_TOOLCHAIN=ohm make check` for local development `check`, `clippy`, `fmt`, and `test` loops (the `Makefile` exports `CARGO_BUILD_BUILD_DIR=~/.cache/ohm-build-dir` when `RUSTUP_TOOLCHAIN=ohm`), and plain `cargo +ohm <cmd>` for direct cargo calls.
- Use stock `cargo` (`1.100.0`) for release installs (`./scripts/install-linux.sh`, `./scripts/install-macos.sh`) and CI.

## Platform Installs & Signing
- **Linux:** `make install` / `make install-dev` dispatch to `./scripts/install-linux.sh --no-deps`. Never overwrite `~/.local/bin/somewhere-desktop` directly with `install` or `mv` because it is a managed symlink into `~/.local/share/somewhere-desktop/current/somewhere-desktop`.
- **macOS:** Install `/Applications/Somewhere.app` via `./scripts/install-macos.sh --profile release --dir /Applications` with `CODESIGN_IDENTITY="Apple Development: ratmreilly@gmail.com (9769Q2AJ9M)"` (Team `T28GRFP54C`), then verify with `codesign --verify --deep --strict --verbose=2 /Applications/Somewhere.app` and `../plugged-in/scripts/check-macos-codesign-contract.py --verify-installed`.

## Remote Desktop UI QA (Any `sw` Provider)
- After non-trivial UI, modal, toast, theme, or daemon-interaction changes, verify visually in an isolated Linux sandbox (Xvfb + openbox + lavapipe + live `swd --foreground` + MIT `cua-driver`) without touching the host display or daemon:
  - `make qa-remote` takes ~3–5 min cold; run it asynchronously / in background (defaults to `boat` `included_pool`; check `sw provider list` before overriding `QA_INSTANCE=<provider>` since `daytona` (15m TTL) and `modal` are `payg`; set `SOMEWHERE_DIR=/path/to/somewhere` from linked worktrees; leave `QA_OUT` unset for a unique per-run temp dir; pass `--swd-bin` to `boat-desktop-qa.py` if testing an uninstalled local `swd` build).
  - Always inspect the pulled screenshots in the output directory alongside `report.json` to catch visual clipping, overlap, or contrast bugs that unit tests miss.
  - Keep physical hardware for GPU zero-copy / 120 Hz streaming, Wayland portals, and macOS `Somewhere.app` checks.
