# Agent Guidelines for `somewhere-desktop`

## Unified Pin Hygiene
- Keep all `fairly-certain/plugged-in` pins in `Cargo.toml` at one exact 40-char SHA, and keep `plugged-in-desktop-surface` pointed at a `plugged-in-desktop` commit that resolves the **exact same** `plugged-in` SHA so `Cargo.lock` never splits into two copies of `plugged-in-media`/`plugged-in-wgpu`.
- Run `make pins tokens path-deps codesign fmt` after any manifest, lockfile, or packaging change (`make pins` validates both `check-rune-pins.py` and `check-plugged-in-pins.py`).

## Screen-Share & 120 Hz Viewer Invariants
- Never strip or clamp `max_fps` below the negotiated receiver ceiling on live screen-share paths.
- Run `make check` before pushing to `main` (includes `clippy-live` with `--features plugged-in-live --all-targets -- -D warnings`, plus `pins`, `tokens`, `path-deps`, `codesign`, `mobile`, `fmt`, `clippy`, and `test`).
- Run `make hooks` to install `.githooks` (`core.hooksPath=.githooks`) for fast pre-commit checks on pins, tokens, path deps, codesign, and `rustfmt` when `.rs` files are staged.

## Local Rust Builds (Ohm)
- Use `cargo +ohm` (or `CARGO="cargo +ohm" make check` / `RUSTUP_TOOLCHAIN=ohm make check`) for local development `check`, `clippy`, `fmt`, and `test` loops (`kache` has been removed globally; `CARGO_BUILD_BUILD_DIR=~/.cache/ohm-build-dir` is shared across checkouts).
- Use stock `cargo` (`1.100.0`) for release installs (`./scripts/install-linux.sh`, `./scripts/install-macos.sh`) and CI.

## Platform Installs & Signing
- **Linux:** Always install via `./scripts/install-linux.sh`. Never overwrite `~/.local/bin/somewhere-desktop` directly with `install` or `mv` because it is a managed symlink into `~/.local/share/somewhere-desktop/current/somewhere-desktop`.
- **macOS:** Install `/Applications/Somewhere.app` via `./scripts/install-macos.sh --profile release --dir /Applications` with `CODESIGN_IDENTITY="Apple Development: ratmreilly@gmail.com (9769Q2AJ9M)"` (Team `T28GRFP54C`), then verify with `codesign --verify --deep --strict --verbose=2 /Applications/Somewhere.app` and `../plugged-in/scripts/check-macos-codesign-contract.py --verify-installed`.

## Remote Desktop UI QA (Any `sw` Provider)
- After non-trivial UI, modal, toast, theme, or daemon-interaction changes, verify visually in an isolated Linux sandbox (Xvfb + openbox + lavapipe + live `swd --foreground` + MIT `cua-driver`) without touching the host display or daemon:
  - One-shot smoke check (provisions, syncs local edits, runs `scripts/boat-qa-smoke.py`, pulls screenshots + `report.json` even on failure, and destroys the sandbox automatically):
    `make qa-remote` (override provider or output dir with `QA_INSTANCE=<provider> QA_OUT=/tmp/sw-qa make qa-remote`; check `sw provider list` for available Debian/Ubuntu providers such as `boat`, `daytona`, `modal`, or `local`).
  - Always inspect the pulled screenshots in `QA_OUT` alongside `report.json` to catch visual clipping, overlap, or contrast bugs that unit tests miss.
  - Keep physical hardware for GPU zero-copy / 120 Hz streaming, Wayland portals, and macOS `Somewhere.app` checks.
