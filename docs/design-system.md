# Somewhere Desktop Design System

Adapted from `anomalyco/hex`'s Rune design-system discipline and aligned with FairlyCertain's
utilitarian Swiss-timetable visual direction
([platform master plan](https://github.com/fairly-certain/somewhere/blob/v0.1.0/docs/proposals/forge/forge-platform-release-and-contexts-plan.md#2-fairlycertain-brand-system-honest-public-surface--12-verb-sw-cli)).

## Visual direction

- **Calm, utilitarian clarity:** Monochrome neutral surfaces, crisp monospace metadata for IDs,
  sockets, providers, and contract versions, and a single muted amber accent (`Paint::accent()`).
  No decorative gradients, sparkles, or marketing copy inside the app chrome.
- **Shell geometry:** Deep-background navigation rail (`bg_shell`) beside a raised, rounded content
  panel (`bg_panel`). Follows system appearance (`Light` / `Dark`) by default with an explicit
  override in Settings.
- **Kit tokens only:** Every colour, radius, elevation, motion curve, and type style flows through
  `Paint` (`src/theme.rs`) backed by `rune-kit` + `rune-theme-opencode`.

## Non-negotiable rules

1. **No raw colour literals outside `src/theme.rs`.** Views call semantic helpers (`p.text()`,
   `p.muted()`, `p.faint()`, `p.bg_panel()`, `p.accent()`, `p.success()`, `p.danger()`). Enforced
   statically by `scripts/check-design-tokens.py`.
2. **Compose `rune-kit` components first.** Use `Button`, `Badge`, `Divider`, `SegmentedControl`,
   `Switch`, `Select`, `Table`, and `Menu` from `rune-kit` before building custom controls.
3. **At most one primary contrast action per screen.** `ButtonVariant::Contrast` marks the single
   primary action of a pane or modal. Ongoing states (running, reconnecting, update staged) are
   status badges or dots, never primary buttons.
4. **Instant hover, sprung state transitions.** The window root sets
   `.hover_motion_within(Anim::INSTANT, Anim::INSTANT)` so hover feedback never lags behind the
   pointer. Use `rune::tok::motion` springs for structural state changes only.
5. **AccessKit labels on every interactive control.** Every button, navigation item, switch, and
   input must carry a clear `.label(...)` and `.role(...)` (or a `rune-kit` builder that sets
   them). Every new screen adds a fixture assertion in `accessibility` tests.
6. **Verify visually with `--snap`.** Any layout or visual change must render affected scenes in
   both dark and light themes via `make snap-all` and be inspected before
   landing.
7. **Keep source files under 600 non-test lines.** Split panes and reusable controls into focused
   modules under `src/ui/`; enforced by `scripts/check-design-tokens.py`.

## Spatial scale (4 pt base)

All layout metrics live in `METRICS` (`src/theme.rs`) on a 4 pt grid:

| Token | Value | Use |
| --- | ---: | --- |
| `gap_xs` | `4 pt` | Tight vertical label-to-subtitle spacing, sidebar item gaps |
| `gap_sm` | `8 pt` | Outer window inset, icon-to-label gaps, compact row padding |
| `gap_md` | `16 pt` | Card padding, section gaps, column gaps |
| `nav_row_h` | `32 pt` | Sidebar navigation row height |
| `row_h` | `36 pt` | Key-value and list row height |
| `sidebar_w` | `224 pt` | Navigation rail width |

## Copy rules

- Use sentence case everywhere (`Daemon connection`, `Refresh inventory`, `Platform capabilities`).
- Prefer concrete operational nouns (`Machines`, `VPN`, `Operations`, `Context`, `Contract`).
- When an action is unavailable (wrong owner daemon, missing capability, unsupported OS), explain
  why in one plain sentence rather than silently hiding or disabling without context.
