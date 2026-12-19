# Agent Hints: `somewhere-desktop`

- **Local Rust builds (Ohm):** Use `CARGO="cargo +ohm" make check` (or `RUSTUP_TOOLCHAIN=ohm make check`) for dev loops; keep stock `cargo` (`1.100.0`) for release installs and CI.
- **Checks:** `make check` runs `pins`, `tokens`, `path-deps`, `codesign`, `mobile`, `fmt`, `clippy`, `clippy-live` (`--features plugged-in-live --all-targets -- -D warnings`), and `test`.
- **Pin hygiene:** Run `make pins tokens path-deps codesign` after manifest, lockfile, or packaging changes. Keep all `fairly-certain/plugged-in` pins at one exact 40-char SHA matching `plugged-in-desktop-surface`.
- **Screen-share invariant:** Never strip or clamp `max_fps` below the negotiated receiver ceiling on live screen-share paths.
- **Remote UI QA:** Run `make qa-remote` (override with `QA_INSTANCE=<provider> QA_OUT=/tmp/sw-qa make qa-remote`; check `sw provider list`). Inspect screenshots in `QA_OUT` alongside `report.json`.
- **Linux install:** Always use `./scripts/install-linux.sh --no-deps` (never overwrite `~/.local/bin/somewhere-desktop` directly; it is a managed symlink).
- **macOS signing:** Use `./scripts/install-macos.sh --profile release --dir /Applications` and verify with `../plugged-in/scripts/check-macos-codesign-contract.py --verify-installed`.
- **Pre-commit hooks:** Run `make hooks` once to activate `.githooks` (`core.hooksPath=.githooks`).
