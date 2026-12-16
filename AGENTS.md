# Agent Guidelines for `somewhere-desktop`

## Unified Pin Hygiene
- Keep all `fairly-certain/plugged-in` pins in `Cargo.toml` at one exact 40-char SHA, and keep `plugged-in-desktop-surface` pointed at a `plugged-in-desktop` commit that resolves the **exact same** `plugged-in` SHA so `Cargo.lock` never splits into two copies of `plugged-in-media`/`plugged-in-wgpu`.
- Run `make pins tokens path-deps codesign fmt` after any manifest, lockfile, or packaging change (`make pins` validates both `check-rune-pins.py` and `check-plugged-in-pins.py`).

## Screen-Share & 120 Hz Viewer Invariants
- Never strip or clamp `max_fps` below the negotiated receiver ceiling on live screen-share paths.
- Run `cargo clippy --all-targets -- -D warnings` and `cargo test` before pushing to `main` (and verify `--features plugged-in-live` builds cleanly).

## Local Rust Builds (Ohm)
- Use `cargo +ohm` (or `CARGO="cargo +ohm" make check` / `RUSTUP_TOOLCHAIN=ohm make check`) for local development `check`, `clippy`, `fmt`, and `test` loops (`kache` has been removed globally; `CARGO_BUILD_BUILD_DIR=~/.cache/ohm-build-dir` is shared across checkouts).
- Use stock `cargo` (`1.100.0`) for release installs (`./scripts/install-linux.sh`, `./scripts/install-macos.sh`) and CI.

## Platform Installs & Signing
- **Linux:** Always install via `./scripts/install-linux.sh`. Never overwrite `~/.local/bin/somewhere-desktop` directly with `install` or `mv` because it is a managed symlink into `~/.local/share/somewhere-desktop/current/somewhere-desktop`.
- **macOS:** Install `/Applications/Somewhere.app` via `./scripts/install-macos.sh --profile release --dir /Applications` with `CODESIGN_IDENTITY="Apple Development: ratmreilly@gmail.com (9769Q2AJ9M)"` (Team `T28GRFP54C`), then verify with `codesign --verify --deep --strict --verbose=2 /Applications/Somewhere.app` and `../plugged-in/scripts/check-macos-codesign-contract.py --verify-installed`.
