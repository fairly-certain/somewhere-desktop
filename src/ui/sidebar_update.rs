//! The quiet sidebar update control (after Hex's `sidebar_update.rs`): one compact footer
//! button, shown only when there is something to do. A staged desktop release restarts into
//! it; a reload request restarts this build; a required or optional desktop or host release,
//! or a pending privileged host step, opens the Updates section. Up to date shows nothing.

use rune::{El, LiveRegion, Tx, icon, row, text};

use crate::state::{AppState, Section};
use crate::theme::{METRICS, Paint};
use crate::ui::icons;

/// What the control offers, most urgent first.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum UpdateCta {
    /// A verified desktop release is staged.
    RestartToUpdate(String),
    /// `swd` asked this desktop to reload.
    RestartToReload,
    /// The catalogue marks a newer desktop release required.
    Required(String),
    /// A host update left one privileged step.
    FinishHostUpdate,
    /// A newer desktop or host release is available.
    Available,
}

impl UpdateCta {
    #[must_use]
    pub(crate) fn label(&self) -> String {
        match self {
            Self::RestartToUpdate(_) => "Restart to update".into(),
            Self::RestartToReload => "Restart to reload".into(),
            Self::Required(_) => "Update required".into(),
            Self::FinishHostUpdate => "Finish host update".into(),
            Self::Available => "Update available".into(),
        }
    }

    fn description(&self) -> String {
        match self {
            Self::RestartToUpdate(v) => {
                format!("Somewhere Desktop {v} is downloaded and verified.")
            }
            Self::RestartToReload => "The host asked this desktop to reload.".into(),
            Self::Required(v) => format!("Somewhere Desktop {v} is required by this host."),
            Self::FinishHostUpdate => "The host update needs one privileged step.".into(),
            Self::Available => "A newer release is available. Opens Updates.".into(),
        }
    }

    const fn primary(&self) -> bool {
        matches!(self, Self::RestartToUpdate(_) | Self::RestartToReload)
    }
}

/// The control's call to action, or `None` when everything is up to date.
#[must_use]
pub(crate) fn cta(state: &AppState) -> Option<UpdateCta> {
    let u = &state.updates;
    if u.self_update.restart_ready() {
        let v = u.self_update.phase.staged_version().unwrap_or_default();
        return Some(UpdateCta::RestartToUpdate(v.to_owned()));
    }
    if u.reload.is_some() {
        return Some(UpdateCta::RestartToReload);
    }
    let desktop = u.available_desktop_download(state.daemon_info.as_ref().and_then(|d| d.api_max));
    if let Some(d) = desktop.as_ref().filter(|d| d.required) {
        return Some(UpdateCta::Required(d.version.clone()));
    }
    if u.pending_privileged.is_some() {
        return Some(UpdateCta::FinishHostUpdate);
    }
    (desktop.is_some() || u.host_update_available().is_some()).then_some(UpdateCta::Available)
}

/// A short trailing badge for the Updates nav row: `(label, urgent)`.
#[must_use]
pub(crate) fn nav_badge(state: &AppState) -> Option<(&'static str, bool)> {
    Some(match cta(state)? {
        UpdateCta::RestartToUpdate(_) | UpdateCta::RestartToReload => ("Ready", false),
        UpdateCta::Required(_) => ("Required", true),
        UpdateCta::FinishHostUpdate => ("Action", true),
        UpdateCta::Available => ("New", false),
    })
}

fn press(state: &mut AppState, tx: &mut Tx, cta: &UpdateCta) {
    match cta {
        UpdateCta::RestartToUpdate(_) => state.restart_to_update(),
        UpdateCta::RestartToReload if state.backend.is_some() => tx.relaunch(),
        _ => state.set_section(Section::Updates, tx),
    }
}

/// Renders the footer control directly from a precomputed [`UpdateCta`], so callers can
/// include `cta` in a `rune::region_with` key without redundant lookups.
#[must_use]
pub(crate) fn control_from_cta(cta: &UpdateCta, p: Paint) -> El {
    let colors = if cta.primary() {
        p.success_colors()
    } else if matches!(cta, UpdateCta::Required(_) | UpdateCta::FinishHostUpdate) {
        p.warning_colors()
    } else {
        p.info_colors()
    };
    let label = cta.label();
    let pressed = cta.clone();
    row()
        .key("sidebar-update")
        .role("button")
        .label(label.clone())
        .description(cta.description())
        .live_region(LiveRegion::Polite)
        .focusable(true)
        .focus_ring(2.0, 1.0, p.focus_ring())
        .w_full()
        .min_h(METRICS.nav_row_h)
        .px(METRICS.gap_sm)
        .gap(METRICS.gap_sm)
        .items_center()
        .radius(p.k.radius.sm)
        .fill(colors.bg)
        .border(1.0, colors.border)
        .on_press(move |s: &mut AppState, tx: &mut Tx| press(s, tx, &pressed))
        .child(icon(&icons::UPDATES, 14.0).color(colors.fg))
        .child(
            text(label)
                .font(p.k.ty.small_medium)
                .color(colors.fg)
                .grow(1.0)
                .min_w(0.0),
        )
}

#[cfg(test)]
mod tests {
    use rune::{Env, Runtime};

    use super::*;
    use crate::theme::METRICS;
    use crate::updater::{SelfUpdatePhase, StagedRelease, stage::Platform};
    use crate::updates::{Presence, ReloadRequest, UpdatesState};

    fn base() -> AppState {
        let mut s = AppState::scene_overview();
        s.updates = UpdatesState::default();
        s.updates.loaded = true;
        s.updates.presence = Presence::Registered;
        s
    }

    fn label_of(state: AppState) -> Option<String> {
        let mut rt = Runtime::new(
            state,
            crate::ui::view,
            (METRICS.window_w, METRICS.window_h),
            Env::new(true, 2.0),
        );
        rt.frame(0.0);
        rt.find("sidebar-update")?;
        let labels = [
            "Restart to update",
            "Restart to reload",
            "Update required",
            "Finish host update",
            "Update available",
        ];
        let tree = rt.accessibility_tree();
        tree.nodes.iter().find_map(|(_, n)| {
            (n.role() == rune::a11y::Role::Button)
                .then(|| n.label())
                .flatten()
                .filter(|l| labels.contains(l))
                .map(str::to_owned)
        })
    }

    fn staged(s: &mut AppState) {
        s.updates.self_update.phase = SelfUpdatePhase::Staged {
            version: "0.3.0".into(),
            staged_path: "/x".into(),
        };
        s.updates.self_update.staged = Some(StagedRelease {
            version: "0.3.0".into(),
            staged_path: "/x".into(),
            root: "/r".into(),
            platform: Platform::Linux,
            sha256: "a".repeat(64),
            channel: "stable".into(),
            min_daemon_api: None,
        });
    }

    #[test]
    fn hidden_when_up_to_date() {
        assert_eq!(cta(&base()), None);
        assert_eq!(nav_badge(&base()), None);
        assert_eq!(label_of(base()), None);
    }

    #[test]
    fn dev_override_alone_shows_no_sidebar_cta_or_badge() {
        let mut s = base();
        s.updates.dev_override = Some(crate::updates_inventory::DevOverrideInfo {
            active: true,
            version: Some("0.45.0-dev".into()),
            commit: "fdf718e7".into(),
            dirty: false,
            installed_at: "2026-12-27T12:15:00Z".into(),
            return_channel: Some("canary".into()),
        });
        s.updates.return_to_channel_available = true;
        assert_eq!(cta(&s), None);
        assert_eq!(nav_badge(&s), None);
        assert_eq!(label_of(s), None);
    }

    #[test]
    fn each_signal_shows_its_quiet_button() {
        let mut s = base();
        staged(&mut s);
        assert_eq!(cta(&s), Some(UpdateCta::RestartToUpdate("0.3.0".into())));
        assert_eq!(label_of(s).as_deref(), Some("Restart to update"));

        let mut s = base();
        s.updates.reload = Some(ReloadRequest {
            reason: "Host updated".into(),
            target_version: None,
        });
        assert_eq!(label_of(s).as_deref(), Some("Restart to reload"));

        let mut s = base();
        s.updates.pending_privileged = Some("sudo somewhere update finalize-privileged".into());
        assert_eq!(nav_badge(&s), Some(("Action", true)));
        assert_eq!(label_of(s).as_deref(), Some("Finish host update"));

        // The fixture offers a desktop and host release (and a reload and privileged step).
        let mut s = base();
        s.updates = UpdatesState::fixture();
        s.updates.reload = None;
        s.updates.pending_privileged = None;
        assert_eq!(cta(&s), Some(UpdateCta::Available));
        assert_eq!(label_of(s).as_deref(), Some("Update available"));
    }

    #[test]
    fn pressing_opens_updates_or_restarts_into_the_staged_release() {
        let mut s = base();
        s.updates.pending_privileged = Some("cmd".into());
        let mut rt = Runtime::new(
            s,
            crate::ui::view,
            (METRICS.window_w, METRICS.window_h),
            Env::new(true, 2.0),
        );
        rt.frame(0.0);
        let (x, y) = rt.find("sidebar-update").expect("control");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        assert_eq!(rt.state.section, Section::Updates);

        let mut s = base();
        staged(&mut s);
        let mut rt = Runtime::new(
            s,
            crate::ui::view,
            (METRICS.window_w, METRICS.window_h),
            Env::new(true, 2.0),
        );
        rt.frame(0.0);
        let (x, y) = rt.find("sidebar-update").expect("control");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
        // Preview fixtures have no daemon: the restart is recorded, never applied.
        assert!(
            rt.state
                .toast
                .as_deref()
                .is_some_and(|t| t.contains("live daemon"))
        );
    }
}
