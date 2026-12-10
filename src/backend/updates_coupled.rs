//! The coupled "Update Host & Desktop" flow on the self-update thread.
//!
//! `host.upgrade.v1` → wait for its Operation (surfacing `pending_privileged` from its output)
//! → require live evidence that `swd` now runs the target → stage the desktop release that
//! confirmed host row offers this client.
//!
//! Live evidence is a fresh (not cached) `updates` View page whose host row reports
//! `current_version` equal to the target, and the pinned `manifest_digest` and channel when
//! the request named them. A reload request left on the old host's row is never evidence.
//! When the Operation can't be read because `swd` restarted mid-upgrade, the flow reconciles
//! from that same evidence. The whole flow, host wait and desktop download together, runs
//! against one monotonic deadline: a late confirmation is refused, and the download gets
//! only what is left of it.
//!
//! Every event is tagged with the `request_id` the UI reserved, so a superseded request's late
//! events are dropped ([`crate::updater::SelfUpdater::coupled_event`]).

use std::sync::mpsc;
use std::time::Duration;

use rune::AppHandle;
use sw_client_core::{Core, HostUpgradeRequest, Outcome, ViewPage};

use super::views;
use super::worker::now_monotonic;
use crate::state::AppState;
use crate::updater::{CoupledEvent, InstallMethod};
use crate::updates::{DesktopUpdate, Presence, UPDATES_VIEW, UpdatesState, client_id_path};

/// The whole coupled flow, from submit to a confirmed host release, must finish within this.
const BUDGET: Duration = Duration::from_secs(10 * 60);
const POLL: Duration = Duration::from_secs(1);

/// One reserved coupled request.
pub(super) struct Coupled {
    pub(super) request: HostUpgradeRequest,
    pub(super) request_id: u64,
}

/// What a host row must report before the desktop update is staged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct HostExpectation {
    pub(super) target: String,
    pub(super) manifest_digest: Option<String>,
    pub(super) channel: Option<String>,
}

impl HostExpectation {
    fn of(request: &HostUpgradeRequest) -> Self {
        Self {
            target: request.target_version.trim().to_owned(),
            manifest_digest: request.manifest_digest.clone(),
            channel: request.channel.clone(),
        }
    }
}

/// `Some(desktop update the row offers)` when the fresh `page`'s host row is the expected
/// release; `None` otherwise (including a cached page and any reload request on an old host).
pub(super) fn confirm_host_release(
    page: &ViewPage,
    expect: &HostExpectation,
    client_id: &str,
    daemon_api: Option<u32>,
) -> Option<Option<DesktopUpdate>> {
    if page.cached {
        return None;
    }
    let mut state = UpdatesState::default();
    state.my_client_id = client_id.to_owned();
    state.presence = Presence::Registered;
    state.apply_page(page).ok()?;
    let host = state.snapshot.host.as_ref()?;
    let plain = |v: &str| v.trim().trim_start_matches('v').to_owned();
    let on_target =
        !expect.target.is_empty() && plain(&host.current_version) == plain(&expect.target);
    let digest_ok = expect
        .manifest_digest
        .as_deref()
        .is_none_or(|d| host.manifest_digest.as_deref() == Some(d));
    let channel_ok = expect
        .channel
        .as_deref()
        .is_none_or(|c| host.channel.as_str() == c);
    (on_target && digest_ok && channel_ok).then(|| state.available_desktop_download(daemon_api))
}

/// Reads the live daemon's `updates` View and confirms the expected host release.
fn live_host_release(
    core: &Core,
    expect: &HostExpectation,
    client_id: &str,
) -> Option<Option<DesktopUpdate>> {
    let api = core.probe().ok()?.api_max;
    let page = views::read_full_view(core, UPDATES_VIEW, None).ok()?;
    confirm_host_release(&page, expect, client_id, api)
}

/// Waits `POLL`; `true` when the worker is shutting down.
fn stopped(stop: &mpsc::Receiver<()>) -> bool {
    !matches!(
        stop.recv_timeout(POLL),
        Err(mpsc::RecvTimeoutError::Timeout)
    )
}

/// Runs the coupled flow for `job`, reporting each step tagged with its `request_id`.
pub(super) fn run(
    app: &AppHandle<AppState>,
    install: &InstallMethod,
    core: &Core,
    job: &Coupled,
    stop: &mpsc::Receiver<()>,
    store: &std::path::Path,
) {
    let started = now_monotonic();
    let id = job.request_id;
    let advance = |event: CoupledEvent| {
        app.update(move |s, _tx| {
            s.updates.self_update.coupled_event(id, event);
        });
    };
    // What is left of the deadline; the host wait and the desktop download share it.
    let remaining = || BUDGET.saturating_sub(now_monotonic().saturating_duration_since(started));
    let expired = || remaining().is_zero();
    let expect = HostExpectation::of(&job.request);
    let op_id = match core.submit_host_upgrade(&job.request, None) {
        Ok(sub) if sub.outcome == Outcome::Accepted => {
            sub.operation.map(|op| op.id).unwrap_or_default()
        }
        Ok(sub) => {
            let msg = sub
                .refusal
                .map_or_else(|| format!("ended with {:?}", sub.outcome), |r| r.message);
            return advance(CoupledEvent::Abort(format!(
                "The host refused the upgrade: {msg}"
            )));
        }
        Err(err) => return advance(CoupledEvent::Abort(format!("Host upgrade failed: {err}"))),
    };
    advance(CoupledEvent::HostSubmitted {
        target_version: expect.target.clone(),
        op_id: op_id.clone(),
    });
    let client_id =
        crate::updates::load_or_create_client_id(&client_id_path(store)).unwrap_or_default();
    let timed_out = || {
        CoupledEvent::Abort(format!(
            "The host did not report {} within {} minutes.",
            expect.target,
            BUDGET.as_secs() / 60
        ))
    };

    // Wait for the Operation. When it can't be read (swd restarting mid-upgrade), reconcile
    // from the live daemon's own report of its release.
    let mut confirmed = None;
    if op_id.is_empty() {
        advance(CoupledEvent::HostSettled {
            succeeded: true,
            error: None,
        });
    }
    while !op_id.is_empty() {
        match core.operation(op_id.clone()) {
            Ok(op) if op.terminal => {
                let privileged = crate::updates::decode_operation_pending_privileged(&op);
                app.update(move |s, _tx| {
                    s.updates.apply_operation_pending_privileged(privileged);
                });
                let ok = op.state.eq_ignore_ascii_case("succeeded");
                let (error, _, _) = super::decode::decode_operation_details(&op);
                advance(CoupledEvent::HostSettled {
                    succeeded: ok,
                    error: error.map(|(m, _)| m),
                });
                if !ok {
                    return;
                }
                break;
            }
            Ok(_) => {}
            Err(_) => {
                if let Some(found) = live_host_release(core, &expect, &client_id) {
                    // A result that arrives after the deadline is not accepted.
                    if expired() {
                        return advance(timed_out());
                    }
                    advance(CoupledEvent::HostSettled {
                        succeeded: true,
                        error: None,
                    });
                    confirmed = Some(found);
                    break;
                }
            }
        }
        if expired() || stopped(stop) {
            return advance(timed_out());
        }
    }

    // Require live evidence that swd runs the target before touching the desktop.
    let desktop = loop {
        if let Some(found) = confirmed
            .take()
            .or_else(|| live_host_release(core, &expect, &client_id))
        {
            if expired() {
                return advance(timed_out());
            }
            break found;
        }
        if expired() || stopped(stop) {
            return advance(timed_out());
        }
    };
    super::updates::refresh(core, app);
    advance(CoupledEvent::HostReloaded {
        desktop_version: desktop.as_ref().map(|d| d.version.clone()),
    });
    if let Some(update) = desktop {
        // The download gets only what is left of the same deadline.
        let budget = Some(remaining());
        match super::updates_worker::stage_desktop(app, install, &update, budget) {
            Ok(()) => advance(CoupledEvent::DesktopStaged),
            Err(e) => advance(CoupledEvent::DesktopFailed(e)),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::updates::{CLIENT_KIND, current_desktop_version, host_target_key};

    const ME: &str = "desk_00000000000000000000000000000009";

    fn page(host: Value, my_reload: bool, cached: bool) -> ViewPage {
        let hex = |c: char| c.to_string().repeat(64);
        let target = host_target_key().unwrap_or("linux-x64");
        let mut targets = serde_json::Map::new();
        targets.insert(
            target.into(),
            json!({ "url": format!("https://dl.example.invalid/{target}"), "sha256": hex('b') }),
        );
        targets.insert(
            format!("{target}-sig"),
            json!({ "url": format!("https://dl.example.invalid/{target}.sig"), "sha256": hex('c') }),
        );
        let mut row = json!({
            "key": "host", "kind": "release", "channel": "stable",
            "current_version": "0.44.0", "available_version": "0.45.0",
            "update_available": true, "state": "available",
            "clients": { CLIENT_KIND: {
                "version": "9.0.0", "archive": "d.tar.zst", "archive_sha256": hex('a'),
                "targets": targets
            } }
        });
        if let (Some(obj), Some(more)) = (row.as_object_mut(), host.as_object()) {
            obj.extend(more.clone());
        }
        let client = json!({
            "key": format!("client:{ME}"), "kind": "client", "client_id": ME,
            "client_kind": CLIENT_KIND, "version": current_desktop_version(),
            "platform": "linux-amd64", "update_driver": "self", "compatible": true,
            "reload_requested": my_reload,
            "reload_reason": if my_reload { json!("Host updated") } else { Value::Null },
            "reload_target_version": if my_reload { json!("0.45.0") } else { Value::Null },
            "last_seen": "2026-12-10T12:00:00Z"
        });
        ViewPage {
            name: UPDATES_VIEW.into(),
            cursor: Some("dmn_test:1:7".into()),
            fold: None,
            continuation: None,
            cached,
            age_ms: 0,
            body: json!({ "rows": [row, client] }).to_string(),
        }
    }

    fn expect(digest: Option<&str>) -> HostExpectation {
        HostExpectation {
            target: "0.45.0".into(),
            manifest_digest: digest.map(str::to_owned),
            channel: Some("stable".into()),
        }
    }

    #[test]
    fn a_stale_reload_on_the_old_host_never_advances_the_coupled_flow() {
        // The old host (0.44.0) still asks this desktop to reload: not evidence.
        let old = page(json!({}), true, false);
        assert_eq!(confirm_host_release(&old, &expect(None), ME, Some(9)), None);
    }

    #[test]
    fn only_a_fresh_row_on_the_target_and_pinned_digest_confirms() {
        let digest = format!("sha256:{}", "d".repeat(64));
        let on_target = json!({ "current_version": "v0.45.0", "manifest_digest": digest });
        let confirmed = confirm_host_release(
            &page(on_target.clone(), false, false),
            &expect(Some(&digest)),
            ME,
            Some(9),
        );
        let desktop = confirmed.expect("the target host is confirmed");
        if host_target_key().is_some() {
            assert_eq!(desktop.map(|d| d.version).as_deref(), Some("9.0.0"));
        }
        // A cached page (daemon down) is not live evidence.
        assert_eq!(
            confirm_host_release(
                &page(on_target.clone(), false, true),
                &expect(Some(&digest)),
                ME,
                Some(9)
            ),
            None
        );
        // The target version with a different manifest digest is not the pinned release.
        let other = format!("sha256:{}", "e".repeat(64));
        assert_eq!(
            confirm_host_release(
                &page(on_target.clone(), false, false),
                &expect(Some(&other)),
                ME,
                Some(9)
            ),
            None
        );
        // Another channel than requested is refused too.
        let mut beta = expect(None);
        beta.channel = Some("beta".into());
        assert_eq!(
            confirm_host_release(&page(on_target, false, false), &beta, ME, Some(9)),
            None
        );
    }
}
