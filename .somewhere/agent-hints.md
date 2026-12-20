# Agent Hints: `somewhere-desktop`

- **Shared tree:** Run `git status -sb` first; stage explicit paths only. Never use `git add -A` or `git stash`.
- **Checks & builds:** Use `RUSTUP_TOOLCHAIN=ohm make check` locally (see workspace `AGENTS.md` and `Makefile` for Ohm vs stock-cargo release/CI rules). `make check` runs `pins`, `tokens`, `path-deps`, `codesign`, `mobile`, `fmt`, `clippy`, `clippy-live` (`--features plugged-in-live`), and `test`.
- **Pin hygiene:** Keep all `fairly-certain/plugged-in` pins at one exact 40-char SHA matching `plugged-in-desktop-surface`.
- **Screen-share:** Never strip or clamp `max_fps` below the negotiated receiver ceiling.
- **Remote QA:** `make qa-remote` takes ~3–5 min cold (run in background; set `SOMEWHERE_DIR` from worktrees, `QA_INSTANCE=<provider>`, `QA_OUT=<dir>` optionally). Gate on `report.json` AT-SPI, geometry, and daemon checks; treat screenshots as human/independent review evidence.
- **Installs:** Linux `make install` runs `./scripts/install-linux.sh --no-deps` (never overwrite the `~/.local/bin/somewhere-desktop` symlink). macOS auto-detects `CODESIGN_IDENTITY` (`../somewhere/tools/scripts/detect-codesign-identity.sh`) and verifies via `../plugged-in/scripts/check-macos-codesign-contract.py --verify-installed`.
- **Hooks:** `make hooks` sets `.githooks` (checks staged snapshot + staged `.rs` rustfmt only; use `FORCE=1` to override another `core.hooksPath`).
