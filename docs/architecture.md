# Somewhere Desktop Architecture

## Core invariant: thin client over `clients/core`

`somewhere-desktop` follows the standing client rule in
[`docs/proposals/clients/README.md`](https://github.com/fairly-certain/somewhere/blob/v0.1.0/docs/proposals/clients/README.md):

- **Sends Intents and folds Views only.** The desktop app never embeds placement, retry policy,
  provider selection, or recovery logic.
- **One daemon boundary.** All daemon traffic goes through [`clients/core`](https://github.com/fairly-certain/somewhere/blob/v0.1.0/clients/core/README.md)
  over the daemon socket (`~/.local/state/somewhere/sw-api.sock` until Stage 5 flips to
  `~/.local/state/somewhere/sw-api.sock`, or authenticated remote transport on Windows/remote
  hosts). Never spawn CLI subprocesses or independent background pollers.
- **Additive wire tolerance.** Unknown capabilities, decision kinds, and daemon fields render as
  explicit unknown states and are never silently submitted or dropped.
- **Cache is read-only evidence offline.** When disconnected, cached View rows stay readable with
  their age clearly labelled; no destructive Intent queues silently for later.

## First two vertical slices: Machines & VPN

Because **Machines** and **VPN** already have the richest View and Intent coverage in the daemon,
they are the first two real slices wired onto `clients/core`:

| Area | Views folded (`core.subscribe`) | Intents & channels exposed from the Rune UI |
| --- | --- | --- |
| **Machines** | `machines`, `hosts`, `providers`, `readiness` (`subject=machine`), `operations`, `decisions` | Lifecycle (`machine.start.v1`, `stop`, `create`, `provision`, `refresh`, `delete`, `resize`, `adopt`), checkpoints (`machine.checkpoint.v1`, `revert`, `fork`, `retire`), URLs & ports (`machine.proxy.status.v1`, `machine.forward.v1`, local `*.localhost` & remote preview links), live logs (`core.output` on `GET /v1/output/{machine}`), interactive command/shell (`machine.exec.v1`), and host/provider setup (`readiness.check.machine.v1`, `host.setup.check/apply.v1`) |
| **VPN** | `vpn`, `rules`, `readiness` (`subject=vpn`), `decisions`, `notifications` | Tunnel control (`vpn.connect.v1`, `disconnect`, `on`, `off`), **one-shot MFA / code entry** via `decisions` (`kind = code_entry`, `secret_path = stdin_once`, answered via `core.answer` and never stored), hostname rules & direct exceptions (`vpn.rule.change.v1`, `vpn.client.guard.v1`), setup & placement (`vpn.setup.v1`, `vpn.use.v1`, `readiness.check.vpn.v1`), gateway ops (`vpn.gateway.{status,up,down,upgrade}.v1`, `vpn.install.v1`), and paired web/Boat devices (`vpn.web.{pair,devices,revoke,alerts}.v1`, `vpn.boat.*`) |

## Module layout

```text
clients/desktop/
├── Cargo.toml                  # Standalone Cargo workspace + pinned anomalyco/rune patches
├── Makefile                    # run, check, pins, tokens, snap, snap-all
├── README.md                   # Getting started & verification commands
├── docs/
│   ├── architecture.md         # This file
│   └── design-system.md        # Tokens, 4 pt scale, AccessKit & visual rules
├── scripts/
│   ├── check-rune-pins.py      # Verifies uniform Rune rev + required [patch.crates-io] entries
│   └── check-design-tokens.py  # Rejects raw colour literals outside src/theme.rs & >600-line files
└── src/
    ├── main.rs                 # App/AppSpec wiring, fonts, headless CLI detection, and worker spawn
    ├── model.rs                # Typed view-model structs folded from Views, Operations, and raw logs
    ├── state.rs                # Root AppState and Intent/Decision/Log dispatch helpers
    ├── fixtures.rs             # Deterministic headless --snap scenes matching contract samples
    ├── platform.rs             # HostOs, socket/store discovery, Capabilities, DIFFERENCES + parity tests
    ├── theme.rs                # Semantic Paint tokens + METRICS (only colour-token mapping site)
    ├── backend/
    │   ├── mod.rs              # Background forge-client-core worker + FakeDaemon integration test
    │   ├── listeners.rs        # StreamListener / OutputListener bridges via AppHandle::update
    │   └── decode.rs           # Tolerant JSON decoders + contract sample unit tests
    └── ui/
        ├── mod.rs              # Top-level Rune view + headless Runtime & AccessKit tests
        ├── shared.rs           # Shared card, kv_row, pill, banners, confirm bar, readiness card
        ├── sidebar.rs          # Left navigation rail + live counts/badges + connection footer
        ├── decisions.rs        # Urgent banner + one-shot code entry & policy approval cards
        ├── machines.rs         # Master-detail Machines view + create drawer + lifecycle controls
        ├── machine_tabs.rs     # Machine URLs/Web Proxy, port forwarding, and raw-output log viewer
        ├── vpn.rs              # Work VPN status, inline code entry, rules/exceptions, setup/gateway
        ├── operations.rs       # Pending Decisions + Operations journal with cancel & undo
        └── panes.rs            # Scrollable content panel chrome, Overview, and Settings panes
```

## Cross-platform host boundary

Inspired by `anomalyco/hex`, shared UI panes never scatter `#[cfg(target_os = ...)]` branches:

1. **`src/platform.rs`** owns `HostOs`, `Capabilities`, and the `DIFFERENCES` table.
2. Every capability disabled on an OS must have a matching, documented entry in `DIFFERENCES`,
   verified by `parity_*` unit tests.
3. Future OS-native host integrations (menu bar / system tray, launch-at-login, global shortcuts,
   OS notifications, packaged updater hooks) will live in dedicated leaf modules under
   `src/host/{macos,linux,windows}.rs` behind a single trait, keeping `src/ui/` 100% OS-agnostic.

## Headless verification & golden discipline

Rune apps run completely headlessly without touching user state or launching OS services:

- `rune::Runtime` unit tests drive real pointer/keyboard events, verify state transitions, and
  assert AccessKit trees (`src/ui/mod.rs`).
- `--snap <path> --scene <name> --theme <dark|light>` renders deterministic fixture scenes to PNG
  for visual review and future golden regression suites (`tests/golden/`).

## Phased delivery

| Phase | Scope | Exit gate |
| --- | --- | --- |
| **Phase 0 (landed)** | Standalone Rune workspace in `clients/desktop/`, placeholder shell, design-system guard, Rune pin check, capability parity matrix, headless `--snap` + AccessKit tests | `make check` and `snap-all` pass |
| **Phase 1 (landed)** | Linked `clients/core` (`forge-client-core`) on a background worker with `AppHandle::update`; live `daemon`, `machines`, `vpn`, `rules`, `decisions`, `providers`, and `readiness` Views; full Machines lifecycle, URLs/proxy, `machine.forward.v1`, raw log streaming (`GET /v1/output/{machine}`), Work VPN tunnel + one-shot MFA `code_entry` + hostname rules + setup/gateway controls, and Operations cancel/undo | `FakeDaemon` socket round-trip test, `Runtime` + AccessKit tests across 8 scenes, and visual `--snap` verification pass |
| **Phase 2** | Server-side provider preview URL resolution (`machine.url.v1` / `endpoints[]`), multi-context switcher, interactive terminal/exec drawer, and `updates` channel/staging controls | Parity with deprecated `clients/macos` core flows + remote sandbox URLs |
| **Phase 3** | Native tray / menu-bar host per OS (`macOS`, `Linux`, `Windows`), OS packaging/signing (DMG, `.deb`/`.rpm`/AppImage, Windows installer), and AccessKit-driven perf benchmarks | Cross-OS smoke and clean-install checks |
