//! The Updates section: this desktop's release and self-update flow, the host's (`swd`)
//! release with "Update Host" and "Update Host & Desktop", and below them Fleet Convergence
//! ([`super::updates_fleet`]).

use rune::{El, Icon, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, Callout};

use crate::state::{AppState, ConfirmAction};
use crate::theme::{METRICS, Paint};
use crate::ui::icons;
use crate::ui::shared::{card, copy_button, kv_row, neutral_badge, status_pill, warning_banner};
use crate::ui::updates_components;
use crate::ui::updates_fleet;
use crate::updater::InstallMethod;
use crate::updates::{Presence, current_desktop_version, host_target_key};

/// The whole Updates section.
#[must_use]
pub(crate) fn view(state: &AppState, p: Paint) -> El {
    let mut out = col().w_full().min_w(0.0).gap(METRICS.gap_md);
    if !state.updates.loaded {
        out = out.child(
            card(p).key("updates-unavailable").child(
                text("The host daemon (swd) hasn't reported update status yet. Check again after it is updated or reconnected.")
                    .font(p.k.ty.ui)
                    .color(p.muted())
                    .wrap()
                    .w_full(),
            ),
        );
    }
    let tabs = rune_kit::SegmentedControl::new(
        &["This desktop & host", "Fleet convergence"],
        Some(usize::from(state.fleet.show_fleet)),
    )
    .label("Updates view")
    .width(None)
    .on_pick(|s: &mut AppState, idx: usize, _tx: &mut Tx| s.fleet.show_fleet = idx == 1)
    .build(p.k)
    .key("updates-tab");
    out = out.child(tabs);
    if state.fleet.show_fleet {
        out.child(updates_fleet::view(state, p))
    } else {
        out = out.child(desktop_card(state, p)).child(host_card(state, p));
        if !state.updates.components.is_empty() {
            out = out.child(updates_components::components_card(
                &state.updates.components,
                state.updates.component_warning_count(),
                p,
            ));
        }
        out
    }
}

fn card_header(title: &str, badge: Option<El>, p: Paint) -> El {
    let mut r = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(METRICS.gap_md)
        .flex_wrap()
        .child(
            text(title)
                .font(p.card_title())
                .color(p.text())
                .role("heading")
                .level(2)
                .grow(1.0),
        );
    if let Some(b) = badge {
        r = r.child(b);
    }
    r
}

fn button(
    label: &str,
    variant: ButtonVariant,
    disabled: bool,
    key: &str,
    p: Paint,
    icon: Option<&'static Icon>,
    f: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    let mut b = Button::new(label)
        .variant(variant)
        .disabled(disabled)
        .on_press(f);
    if let Some(ic) = icon {
        b = b.icon(ic);
    }
    b.build(p.k).key(key.to_owned())
}

fn desktop_card(state: &AppState, p: Paint) -> El {
    let u = &state.updates;
    let su = &u.self_update;
    let daemon_api = state.daemon_info.as_ref().and_then(|d| d.api_max);
    let desktop = u.available_desktop_download(daemon_api);
    let badge = match (&su.phase.staged_version(), &desktop) {
        (Some(v), _) => status_pill(&format!("{v} ready"), p.success_colors(), p),
        (None, Some(d)) if d.required => {
            status_pill(&format!("Required: {}", d.version), p.warning_colors(), p)
        }
        (None, Some(d)) => status_pill(&format!("{} available", d.version), p.info_colors(), p),
        (None, None) => status_pill("Up to date", p.success_colors(), p),
    };
    let mut c = card(p)
        .key("updates-desktop")
        .child(card_header("This desktop", Some(badge), p))
        .child(kv_row("Version", current_desktop_version(), p))
        .child(kv_row(
            "Platform",
            host_target_key().unwrap_or("unknown"),
            p,
        ))
        .child(kv_row("Install method", &su.install.label(), p));
    if let Some(line) = su.phase.status_line() {
        c = c.child(
            text(line)
                .key("updates-desktop-status")
                .font(p.k.ty.ui)
                .color(p.muted())
                .wrap()
                .w_full(),
        );
    }
    let mut actions = row()
        .w_full()
        .min_w(0.0)
        .gap(METRICS.gap_sm)
        .items_center()
        .flex_wrap();
    match &su.install {
        _ if su.restart_ready() => {
            actions = actions.child(button(
                "Restart to update",
                ButtonVariant::Submit,
                false,
                "updates-desktop-restart",
                p,
                Some(&icons::REFRESH),
                |s, _| s.restart_to_update(),
            ));
        }
        InstallMethod::Direct { .. } if desktop.is_some() => {
            let busy = su.phase.is_busy();
            let label = if busy {
                "Downloading…"
            } else {
                "Download & stage"
            };
            actions = actions.child(button(
                label,
                ButtonVariant::Submit,
                busy || !state.is_live(),
                "updates-desktop-stage",
                p,
                Some(&icons::UPDATES),
                |s, _| s.stage_desktop_update(),
            ));
        }
        InstallMethod::Package {
            upgrade_command,
            manager,
        } => {
            c = c.child(kv_row(
                &format!("Update with {}", manager.label()),
                upgrade_command,
                p,
            ));
            actions = actions.child(copy_button(
                state,
                "updates-desktop-package-cmd",
                upgrade_command.clone(),
                p,
            ));
        }
        InstallMethod::DownloadOnly { reason } => {
            c = c.child(warning_banner("updates-desktop-download-only", reason, p));
            if let Some(d) = &desktop {
                actions = actions.child(copy_button(
                    state,
                    "updates-desktop-download-url",
                    d.download.url.clone(),
                    p,
                ));
            }
        }
        InstallMethod::Source if desktop.is_some() => {
            c = c.child(neutral_badge(
                "Source build: pull and rebuild from your checkout",
                p,
            ));
        }
        _ => {}
    }
    if let Some(url) = desktop
        .as_ref()
        .and_then(|d| d.notes_url.clone())
        .filter(|u| crate::updater::download::is_https_url(u))
    {
        actions = actions.child(button(
            "Release notes",
            ButtonVariant::Outline,
            false,
            "updates-desktop-notes",
            p,
            None,
            move |s, tx| {
                let _opened = crate::ingress::open_validated_url(s, tx, &url);
            },
        ));
    }
    if !u.loaded {
        return c.child(actions);
    }
    let waiting = state.restart_request_waiting();
    let notice = match &u.presence {
        _ if waiting => "A restart notice request is waiting for approval in Activity.",
        Presence::Submitting | Presence::Pending(_) => "Requesting restart notices…",
        Presence::Registered => "Restart notices are on for this session.",
        Presence::Unregistered => {
            "Share this desktop’s version and platform so the host can suggest a restart after updates. Applies until the host or desktop restarts."
        }
        Presence::Failed(message) => message.as_str(),
        Presence::Unsupported => return c.child(actions),
    };
    c = c.child(
        text(notice.to_owned())
            .font(p.k.ty.ui)
            .color(p.muted())
            .wrap()
            .w_full(),
    );
    if !waiting && matches!(u.presence, Presence::Unregistered | Presence::Failed(_)) {
        actions = actions.child(button(
            "Enable restart notices",
            ButtonVariant::Outline,
            !state.is_live() || u.my_client_id.is_empty(),
            "updates-register",
            p,
            None,
            |s, _| s.enable_restart_notices(),
        ));
    }
    c.child(actions)
}

fn short_digest(d: &str) -> String {
    let hex = d.strip_prefix("sha256:").unwrap_or(d);
    match hex.get(..12) {
        Some(short) if hex.len() > 12 => format!("sha256:{short}…"),
        _ => d.to_owned(),
    }
}

fn host_card(state: &AppState, p: Paint) -> El {
    let u = &state.updates;
    let host = u.snapshot.host.as_ref();
    let available = u.host_update_available();
    let dev_override = u.dev_override.as_ref().filter(|d| d.active);
    let badge = match (u.host_check_error(), available, dev_override) {
        (Some(_), _, _) => status_pill("Check failed", p.warning_colors(), p),
        (None, Some(v), _) => status_pill(&format!("{v} available"), p.info_colors(), p),
        (None, None, Some(ov)) => {
            let label = if ov.commit.is_empty() {
                "Dev override".to_owned()
            } else {
                format!("Dev override · {}", ov.commit)
            };
            neutral_badge(&label, p).key("updates-dev-override-badge")
        }
        (None, None, None) if host.is_some() => status_pill("Up to date", p.success_colors(), p),
        (None, None, None) => neutral_badge("Not reported", p),
    };
    let coupled = &u.self_update.coupled;
    let check = button(
        if u.checking {
            "Checking…"
        } else {
            "Check for updates"
        },
        ButtonVariant::Neutral,
        u.checking || !state.is_live(),
        "updates-check",
        p,
        Some(&icons::REFRESH),
        |s, _| {
            s.updates.checking = s.backend.is_some();
            s.send_update(crate::backend::UpdateCommand::CheckUpdates, "update check");
        },
    );
    let mut c = card(p)
        .key("updates-host")
        .child(card_header("Host (swd)", Some(badge), p))
        .child(kv_row(
            "Current version",
            u.host_version().unwrap_or("Not reported"),
            p,
        ))
        .child(kv_row(
            "Channel",
            host.map_or("—", |h| h.channel.as_str()),
            p,
        ))
        .child(kv_row(
            "Manifest digest",
            &host
                .and_then(|h| h.manifest_digest.as_deref())
                .map_or_else(|| "—".to_owned(), short_digest),
            p,
        ))
        .child(kv_row("Available version", available.unwrap_or("—"), p));
    if let Some(ov) = dev_override
        && (u.host_check_error().is_some() || available.is_some())
    {
        let label = if ov.commit.is_empty() {
            "Dev override".to_owned()
        } else {
            format!("Dev override · {}", ov.commit)
        };
        c = c.child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .child(neutral_badge(&label, p).key("updates-dev-override-badge")),
        );
    }
    if let Some(line) = coupled.status_line() {
        c = c.child(
            text(line)
                .key("updates-coupled-status")
                .font(p.k.ty.ui)
                .color(p.muted())
                .wrap()
                .w_full(),
        );
    }
    if let Some(err) = u.host_check_error() {
        c = c.child(warning_banner(
            "updates-check-error",
            &format!("Update check failed: {err}"),
            p,
        ));
    }
    if u.incompatible_with_daemon() {
        c = c.child(warning_banner(
            "updates-incompatible",
            "Urgent: this desktop and the host's swd speak different contract versions. Update whichever is older before relying on either.",
            p,
        ));
    }
    if let Some(reload) = &u.reload {
        let why = if reload.reason.is_empty() {
            String::new()
        } else {
            format!(": {}", reload.reason)
        };
        c = c.child(
            Callout::info()
                .description(format!("The host asked this desktop to reload{why}."))
                .role("status")
                .build(p.k)
                .key("updates-reload")
                .min_w(0.0),
        );
    }
    if let Some(cmd) = &u.pending_privileged {
        c = c.child(
            Callout::warning()
                .description(format!(
                    "The host update needs one privileged step. Run: {cmd}"
                ))
                .role("status")
                .action(copy_button(state, "updates-privileged-cmd", cmd.clone(), p))
                .build(p.k)
                .key("updates-privileged")
                .min_w(0.0),
        );
    }
    let mut actions = row()
        .w_full()
        .min_w(0.0)
        .gap(METRICS.gap_sm)
        .items_center()
        .flex_wrap()
        .child(check);
    if let Some(target) = u.return_channel_target() {
        let blocked = !state.is_live() || coupled.is_active();
        actions = actions.child(button(
            &format!("Return to {}", target.channel),
            ButtonVariant::Outline,
            blocked,
            "updates-return-to-channel",
            p,
            None,
            |s, _| s.return_to_channel(),
        ));
    }
    if let Some(target) = available {
        let blocked = !state.is_live() || coupled.is_active();
        let (t1, t2) = (target.to_owned(), target.to_owned());
        actions = actions
            .child(button(
                "Update Host",
                ButtonVariant::Outline,
                blocked,
                "updates-host-upgrade",
                p,
                None,
                move |s, _| {
                    s.confirm_action = Some(ConfirmAction::UpgradeHost {
                        target: t1.clone(),
                        coupled: false,
                    });
                },
            ))
            .child(button(
                "Update Host & Desktop",
                ButtonVariant::Submit,
                blocked,
                "updates-host-coupled",
                p,
                Some(&icons::UPDATES),
                move |s, _| {
                    s.confirm_action = Some(ConfirmAction::UpgradeHost {
                        target: t2.clone(),
                        coupled: true,
                    });
                },
            ));
    }
    c.child(actions)
}

/// Copy for the two-step confirmation of a host upgrade or a fleet convergence.
pub(crate) fn confirm_copy(
    state: &AppState,
    action: &ConfirmAction,
) -> (
    String,
    String,
    &'static str,
    ButtonVariant,
    Option<&'static Icon>,
    bool,
) {
    match action {
        ConfirmAction::UpgradeHost { target, coupled: true } => (
            format!("Update host and desktop to {target}?"),
            "swd stages, verifies and applies the host release, then restarts. Somewhere Desktop then downloads and verifies the matching desktop release and asks you to restart it. Running machines keep running.".to_owned(),
            "Update both",
            ButtonVariant::Submit,
            Some(&icons::UPDATES),
            false,
        ),
        ConfirmAction::UpgradeHost { target, .. } => (
            format!("Update the host to {target}?"),
            "swd stages, verifies and applies the release, then restarts. This desktop reconnects on its own; running machines keep running.".to_owned(),
            "Update host",
            ButtonVariant::Submit,
            Some(&icons::UPDATES),
            false,
        ),
        ConfirmAction::ConvergeFleet(plan) => {
            let target = plan.target();
            let request = plan.to_request();
            let w = plan.wave_counts();
            let canary = request.canary_host.as_deref().map_or_else(
                || "no canary (Wave 1 skipped)".to_owned(),
                |c| {
                    let name = state.fleet.peers.iter().find(|p| p.daemon == c);
                    format!("canary {}", name.map_or(c, |p| p.name.as_str()))
                },
            );
            (
                format!("Converge the fleet to {target}?"),
                format!(
                    "Rolls {target} out in five waves: {canary}; {} gateway(s); {} host(s) and bundle(s); {} sandbox(es); then {} connected client(s) reload. A failed health gate halts the rollout and quarantines the release.",
                    w.gateways, w.hosts, w.sandboxes, w.clients
                ),
                "Converge fleet",
                ButtonVariant::Danger,
                None,
                false,
            )
        }
        _ => (String::new(), String::new(), "Confirm", ButtonVariant::Neutral, None, true),
    }
}

#[cfg(test)]
mod tests {
    use rune::{Env, Key, KeyEvent, Mods, Runtime};

    use super::*;
    use crate::state::Section;
    use crate::updater::CoupledUpdatePhase;
    use crate::updater::install::PackageManager;

    /// Tall enough that every Fleet card is on screen without scrolling.
    const TALL: (f32, f32) = (METRICS.window_w, 2600.0);

    fn rt(state: AppState) -> Runtime<AppState> {
        let mut rt = Runtime::new(state, crate::ui::view, TALL, Env::new(true, 2.0));
        rt.frame(0.0);
        rt
    }

    fn click(rt: &mut Runtime<AppState>, key: &str) {
        let (x, y) = rt
            .find(key)
            .unwrap_or_else(|| panic!("expected element key {key:?}"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
    }

    fn last_capability(rt: &Runtime<AppState>) -> Option<&str> {
        rt.state.operations.first().map(|o| o.capability.as_str())
    }

    #[test]
    fn restart_notices_are_opt_in_from_updates() {
        let mut state = AppState::scene_updates();
        state.updates.presence = Presence::Unregistered;
        let before = state.operations.len();
        let mut rt = rt(state);
        assert_eq!(rt.state.operations.len(), before);
        click(&mut rt, "updates-register");
        assert_eq!(
            last_capability(&rt),
            Some(sw_names::UPDATES_CLIENT_REGISTER_V1)
        );
        assert!(rt.find("updates-register").is_none());
    }

    #[test]
    fn shortcut_nine_opens_updates_and_settings_links_here() {
        let mut rt = rt(AppState::scene_overview());
        // Focus a control inside the shell so `on_key_preview` receives the chord.
        click(&mut rt, "nav-overview");
        rt.key(KeyEvent {
            key: Key::Command('9'),
            mods: Mods {
                cmd: true,
                ..Mods::default()
            },
        });
        rt.frame(0.0);
        assert_eq!(rt.state.section, Section::Updates);
        assert!(rt.find("updates-desktop").is_some() && rt.find("updates-host").is_some());

        let mut s = AppState::scene_linux_settings();
        s.updates = crate::updates::UpdatesState::fixture();
        let mut rt2 = Runtime::new(s, crate::ui::view, TALL, Env::new(true, 2.0));
        rt2.frame(0.0);
        click(&mut rt2, "settings-updates-open");
        assert_eq!(rt2.state.section, Section::Updates);
    }

    #[test]
    fn fleet_plan_sandboxes_come_only_from_the_active_context() {
        let mut state = AppState::scene_fleet_convergence();
        let base = state
            .machines
            .iter()
            .find(|m| m.source == "local")
            .cloned()
            .unwrap();
        for (machine, context) in [
            ("apple/personal-1", Some("personal")),
            ("apple/untagged-1", None),
            ("apple/blank-1", Some(" ")),
        ] {
            state.machines.push(crate::model::MachineInfo {
                key: machine.into(),
                machine: machine.into(),
                context: context.map(str::to_owned),
                ..base.clone()
            });
        }
        let sandboxes = |s: &AppState| s.fleet_plan().unwrap().to_request().sandboxes;
        assert_eq!(state.context_name, "vsware");
        assert_eq!(state.fleet_plan().unwrap().context(), "vsware");
        assert_eq!(sandboxes(&state), ["apple/int-9313"]);
        state.context_name = "personal".into();
        assert_eq!(state.fleet_plan().unwrap().context(), "personal");
        assert_eq!(sandboxes(&state), ["apple/personal-1"]);
        // Untagged machines belong to `default`.
        state.context_name = "default".into();
        assert_eq!(state.fleet_plan().unwrap().context(), "default");
        assert_eq!(sandboxes(&state), ["apple/untagged-1", "apple/blank-1"]);
    }

    #[test]
    fn local_dry_run_submits_directly_but_live_convergence_needs_confirmation() {
        let mut rt = rt(AppState::scene_fleet_convergence());
        let before = rt.state.operations.len();
        click(&mut rt, "fleet-dry-run");
        assert_eq!(
            rt.state.confirm_action, None,
            "a dry run needs no confirmation"
        );
        assert_eq!(rt.state.operations.len(), before + 1);
        assert_eq!(last_capability(&rt), Some(sw_names::HOST_UPGRADE_V1));
        assert!(
            rt.state.operations[0]
                .summary
                .starts_with("Local host dry run to 0.45.0")
        );

        click(&mut rt, "fleet-converge");
        let plan = rt.state.fleet_plan().unwrap();
        assert_eq!(
            rt.state.confirm_action,
            Some(ConfirmAction::ConvergeFleet(Box::new(plan.clone())))
        );
        // The dialog previews exactly the plan it will submit.
        let (_, body, ..) = confirm_copy(&rt.state, rt.state.confirm_action.as_ref().unwrap());
        let w = plan.wave_counts();
        assert!(body.contains("canary edge-gw"), "{body}");
        assert!(body.contains(&format!("{} host(s)", w.hosts)), "{body}");
        assert!(
            body.contains(&format!("{} sandbox(es)", w.sandboxes)),
            "{body}"
        );
        assert_eq!(
            rt.state.operations.len(),
            before + 1,
            "nothing sent before confirming"
        );
        click(&mut rt, "confirm-cancel");
        assert_eq!(rt.state.confirm_action, None);
        assert_eq!(rt.state.operations.len(), before + 1);

        click(&mut rt, "fleet-converge");
        click(&mut rt, "confirm-execute");
        assert_eq!(last_capability(&rt), Some(sw_names::FLEET_CONVERGE_V1));
        assert_eq!(rt.state.operations.len(), before + 2);
    }

    #[test]
    fn local_canary_and_unacknowledged_skip_block_converge() {
        use crate::fleet::CanaryPick;
        let mut rt = rt(AppState::scene_fleet_convergence());
        assert!(rt.find("fleet-canary-local").is_none());
        rt.update(|s, _| s.fleet.form.canary = CanaryPick::Host("dmn_01studio".into()));
        rt.frame(0.0);
        assert!(rt.find("fleet-canary-local").is_some());
        click(&mut rt, "fleet-converge");
        assert_eq!(
            rt.state.confirm_action, None,
            "a local canary with later waves is blocked"
        );

        // The default picks the first remote peer, never a silent Wave 1 skip.
        rt.update(|s, _| s.fleet.form.canary = CanaryPick::Default);
        rt.frame(0.0);
        assert_eq!(rt.state.fleet.canary(), Some("dmn_01edge"));
        // Skipping Wave 1 needs the acknowledgement checkbox.
        rt.update(|s, _| s.fleet.form.canary = CanaryPick::Skip);
        rt.frame(0.0);
        click(&mut rt, "fleet-converge");
        assert_eq!(rt.state.confirm_action, None);
        click(&mut rt, "fleet-skip-canary-ack");
        click(&mut rt, "fleet-converge");
        assert!(
            matches!(&rt.state.confirm_action, Some(ConfirmAction::ConvergeFleet(plan)) if plan.to_request().canary_host.is_none())
        );
        rt.update(|s, _| s.confirm_action = None);

        rt.update(|s, _| s.fleet.form.batch_size.text = "0".into());
        rt.frame(0.0);
        click(&mut rt, "fleet-converge");
        assert_eq!(
            rt.state.confirm_action, None,
            "disabled while the request is invalid"
        );
    }

    #[test]
    fn quarantine_clear_and_snooze() {
        let mut rt = rt(AppState::scene_fleet_convergence());
        click(&mut rt, "fleet-quarantine-clear-0.44.1");
        assert_eq!(last_capability(&rt), Some(sw_names::RELEASE_QUARANTINE_V1));
        assert!(
            rt.state.operations[0]
                .summary
                .starts_with("Clear quarantine of 0.44.1")
        );

        // An empty form is refused with an error, not sent.
        let n = rt.state.operations.len();
        click(&mut rt, "fleet-quarantine-submit");
        assert_eq!(rt.state.operations.len(), n);
        assert!(rt.state.last_error.is_some());
        rt.update(|s, _| {
            s.last_error = None;
            s.fleet.form.quarantine_version.text = "0.45.0".into();
            s.fleet.form.quarantine_reason.text = "canary crashed".into();
        });
        rt.frame(0.0);
        click(&mut rt, "fleet-quarantine-submit");
        assert_eq!(rt.state.operations[0].summary, "Quarantine 0.45.0");
        assert!(rt.state.fleet.form.quarantine_version.text.is_empty());

        click(&mut rt, "fleet-snooze-op_fleet_1-1h");
        assert_eq!(
            last_capability(&rt),
            Some(sw_names::UPDATES_DECISION_SNOOZE_V1)
        );
    }

    #[test]
    fn package_command_and_privileged_command_copy() {
        let mut s = AppState::scene_updates();
        s.updates.self_update.install = InstallMethod::package(PackageManager::HomebrewCask);
        let mut rt = rt(s);
        assert!(
            rt.find("updates-desktop-stage").is_none(),
            "package installs never self-update"
        );
        click(&mut rt, "updates-desktop-package-cmd");
        assert!(rt.state.is_copied("updates-desktop-package-cmd"));
        click(&mut rt, "updates-privileged-cmd");
        assert!(rt.state.is_copied("updates-privileged-cmd"));
    }

    #[test]
    fn dev_override_shows_calm_badge_return_button_and_components() {
        use crate::updates_inventory::{ComponentState, DevOverrideInfo, InstalledComponentRow};

        let mut s = AppState::scene_updates();
        s.updates.pending_privileged = None;
        s.updates.reload = None;
        s.updates.dev_override = Some(DevOverrideInfo {
            active: true,
            version: Some("0.45.0-dev".into()),
            commit: "fdf718e7".into(),
            dirty: false,
            installed_at: "2026-12-27T12:15:00Z".into(),
            return_channel: Some("canary".into()),
        });
        s.updates.return_to_channel_available = true;
        s.updates.return_to_channel_version = Some("v0.2.0-canary.42.abcdef1".into());
        s.updates.return_to_channel_manifest_digest = Some("sha256:112233445566".into());
        s.updates.components = vec![
            InstalledComponentRow {
                host: None,
                component: "somewhere-desktop".into(),
                version: "0.2.0".into(),
                commit: "77c8f0f".into(),
                channel: "local".into(),
                dev_override: true,
                state: ComponentState::DevOverride,
                installed_path: "/Applications/Somewhere.app/Contents/MacOS/somewhere-desktop"
                    .into(),
                shadow_path: None,
                service_unit: None,
                detail: None,
            },
            InstalledComponentRow {
                host: None,
                component: "sw-artifact-cache".into(),
                version: "0.44.0".into(),
                commit: "aaaa1111".into(),
                channel: "canary".into(),
                dev_override: false,
                state: ComponentState::RestartPending,
                installed_path: "/home/me/.local/share/somewhere/current/sw-artifact-cache".into(),
                shadow_path: None,
                service_unit: Some("sw-artifact-cache.service".into()),
                detail: None,
            },
            InstalledComponentRow {
                host: None,
                component: "sw".into(),
                version: "0.45.0".into(),
                commit: "fdf718e7".into(),
                channel: "canary".into(),
                dev_override: false,
                state: ComponentState::PathShadow,
                installed_path: "/home/me/.local/bin/sw".into(),
                shadow_path: Some("/usr/local/bin/sw".into()),
                service_unit: None,
                detail: None,
            },
        ];
        let mut rt = rt(s);
        assert!(rt.find("updates-dev-override-badge").is_some());
        assert!(rt.find("updates-return-to-channel").is_some());
        assert!(rt.find("updates-components").is_some());
        assert!(rt.find("updates-components-warning-badge").is_some());
        assert!(rt.find("updates-component-somewhere-desktop").is_some());
        assert!(rt.find("updates-component-sw-artifact-cache").is_some());
        assert!(rt.find("updates-component-sw").is_some());
        let before = rt.state.operations.len();
        click(&mut rt, "updates-return-to-channel");
        assert_eq!(rt.state.operations.len(), before + 1);
        assert_eq!(last_capability(&rt), Some(sw_names::HOST_UPGRADE_V1));
        assert_eq!(rt.state.operations[0].summary, "Return to canary");

        // With only dev_override components, no warning badge appears.
        rt.update(|s, _| s.updates.components.truncate(1));
        rt.frame(0.0);
        assert_eq!(rt.state.updates.component_warning_count(), 0);
        assert!(rt.find("updates-components-warning-badge").is_none());

        // When return_to_channel_available is false, the Return button is not rendered.
        rt.update(|s, _| s.updates.return_to_channel_available = false);
        rt.frame(0.0);
        assert!(rt.find("updates-return-to-channel").is_none());
    }

    #[test]
    fn multi_host_components_render_in_updates_and_fleet_views() {
        use crate::updates_inventory::{ComponentState, InstalledComponentRow};

        let mut s = AppState::scene_fleet_convergence();
        s.fleet.show_fleet = false;
        s.updates.components = vec![
            InstalledComponentRow {
                host: None,
                component: "swd".into(),
                version: "0.45.0".into(),
                commit: "aaaa1111".into(),
                channel: "canary".into(),
                dev_override: false,
                state: ComponentState::Ok,
                installed_path: "/home/me/.local/share/somewhere/current/swd".into(),
                shadow_path: None,
                service_unit: Some("swd.service".into()),
                detail: None,
            },
            InstalledComponentRow {
                host: Some("peer-b".into()),
                component: "swd".into(),
                version: "0.44.0".into(),
                commit: "bbbb2222".into(),
                channel: "canary".into(),
                dev_override: false,
                state: ComponentState::RestartPending,
                installed_path: "/home/me/.local/share/somewhere/current/swd".into(),
                shadow_path: None,
                service_unit: Some("swd.service".into()),
                detail: None,
            },
        ];
        let mut rt = rt(s);
        assert_eq!(rt.state.updates.component_warning_count(), 1);
        assert!(rt.find("updates-components-warning-badge").is_some());
        assert!(rt.find("updates-component-swd").is_some());
        assert!(rt.find("updates-component-peer-b-swd").is_some());

        rt.update(|s, _| s.fleet.show_fleet = true);
        rt.frame(0.0);
        assert!(rt.find("fleet-components").is_some());
        assert!(rt.find("fleet-components-warning-badge").is_some());
        assert!(rt.find("fleet-component-swd").is_some());
        assert!(rt.find("fleet-component-peer-b-swd").is_some());
    }

    #[test]
    fn coupled_update_is_confirmed_then_tracked() {
        let mut rt = rt(AppState::scene_updates());
        assert!(rt.find("updates-desktop-stage").is_some());
        click(&mut rt, "updates-host-coupled");
        assert_eq!(
            rt.state.confirm_action,
            Some(ConfirmAction::UpgradeHost {
                target: "0.45.0".into(),
                coupled: true
            })
        );
        click(&mut rt, "confirm-execute");
        assert!(matches!(
            &rt.state.updates.self_update.coupled,
            CoupledUpdatePhase::UpgradingHost { target_version, .. } if target_version == "0.45.0"
        ));
        assert!(rt.find("updates-coupled-status").is_some());
        // While the coupled flow runs, both host buttons stay disabled.
        click(&mut rt, "updates-host-upgrade");
        assert_eq!(rt.state.confirm_action, None);
    }
}
