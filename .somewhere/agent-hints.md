# Agent Hints: `somewhere-desktop`

- **Ohm builds:** Use `RUSTUP_TOOLCHAIN=ohm make check` (`Makefile` exports `CARGO_BUILD_BUILD_DIR=~/.cache/ohm-build-dir`) or plain `cargo +ohm <cmd>`. Keep stock `cargo` (`1.100.0`) for release installs and CI.
- **Shared tree:** Run `git status -sb` first; stage explicit paths only. Never use `git add -A` or `git stash`.
- **Checks:** `make check` runs `pins`, `tokens`, `path-deps`, `codesign`, `mobile`, `fmt`, `clippy`, `clippy-live` (`--features plugged-in-live`), and `test`.
- **Pin hygiene:** Keep all `fairly-certain/plugged-in` pins at one exact 40-char SHA matching `plugged-in-desktop-surface`.
- **Screen-share:** Never strip or clamp `max_fps` below the negotiated receiver ceiling.
- **Remote QA:** `make qa-remote` takes ~3–5 min cold (run in background; set `SOMEWHERE_DIR` from worktrees, `QA_INSTANCE=<provider>`, `QA_OUT=<dir>` optionally). Inspect screenshots with `report.json`.
- **Installs:** Linux `make install` runs `./scripts/install-linux.sh --no-deps` (never overwrite `~/.local/bin/somewhere-desktop`, it is a symlink). macOS verifies via `../plugged-in/scripts/check-macos-codesign-contract.py --verify-installed`.
- **Hooks:** `make hooks` sets `.githooks` (checks staged snapshot + staged `.rs` rustfmt only; use `FORCE=1` to override another `core.hooksPath`).
