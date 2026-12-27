//! The coupled "Update Host & Desktop" flow on the self-update thread.
//!
//! `host.upgrade.v1` (under a per-request Intent key; a lost answer is reconciled by that key
//! and the live host, never aborted outright) → wait for its Operation (surfacing `pending_privileged` from its output)
//! → require live evidence that `swd` now runs the target → stage the desktop release that
//! confirmed host row offers this client.
//!
//! Live evidence is a fresh (not cached) `updates` View page whose host row reports
//! `current_version` equal to the target, and the pinned `manifest_digest` and channel when
//! the request named them. A reload request left on the old host's row is never evidence.
//! When the Operation can't be read because `swd` restarted mid-upgrade, the flow reconciles
//! from that same evidence. While it waits, it asks `swd` to re-check its release channel
//! when the daemon restarts (and, throttled, while a settled upgrade's row still lags), so the
//! row refreshes even with periodic update checks off. The whole flow, host wait and desktop download together, runs
//! against one monotonic deadline: a late confirmation is refused, and the download gets
//! only what is left of it.
//!
//! Every event is tagged with the `request_id` the UI reserved, so a superseded request's late
//! events are dropped ([`crate::updater::SelfUpdater::coupled_event`]).

use std::sync::{Arc, mpsc};
use std::time::Duration;

use rune::AppHandle;
use sw_client_core::{Core, HostUpgradeRequest, IntentRecord, IntentState, Outcome, ViewPage};

use super::views;
use super::worker::now_monotonic;
use crate::state::AppState;
use crate::updater::{CoupledEvent, InstallMethod};
use crate::updates::{DesktopUpdate, Presence, UPDATES_VIEW, UpdatesState, client_id_path};

/// The whole coupled flow, from submit to a confirmed host release, must finish within this.
const BUDGET: Duration = Duration::from_secs(10 * 60);
const POLL: Duration = Duration::from_secs(1);
/// How often a settled upgrade whose host row still lags asks `swd` to re-check.
const CHECK_EVERY: Duration = Duration::from_secs(15);

/// One reserved coupled request.
pub(super) struct Coupled {
    pub(super) request: HostUpgradeRequest,
    pub(super) request_id: u64,
    pub(super) expect_clear_dev_override: bool,
}

/// What a host row must report before the desktop update is staged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct HostExpectation {
    pub(super) target: String,
    pub(super) manifest_digest: Option<String>,
    pub(super) channel: Option<String>,
    /// The daemon ID the upgrade Intent was submitted to. Live evidence from a different
    /// daemon (or when no authority is known) is never accepted.
    pub(super) authority: Option<String>,
    /// When `true`, confirmation also requires `state.dev_override.is_none()`.
    pub(super) expect_clear_dev_override: bool,
}

impl HostExpectation {
    fn of(
        request: &HostUpgradeRequest,
        authority: Option<String>,
        expect_clear_dev_override: bool,
    ) -> Self {
        Self {
            target: request.target_version.trim().to_owned(),
            manifest_digest: request.manifest_digest.clone(),
            channel: request.channel.clone(),
            authority: authority.filter(|a| !a.trim().is_empty()),
            expect_clear_dev_override,
        }
    }
}

/// Whether `actual` (from `core.probe().id`) matches the upgrade Intent's `expected` authority.
/// Fails closed when no authority was recorded or when a replacement daemon answers the socket.
pub(super) fn authority_matches(expected: Option<&str>, actual: &str) -> bool {
    expected.is_some_and(|exp| !exp.is_empty() && exp == actual)
}

/// Returns `true` when the local `updates` View page reports an unreadable/corrupt
/// `dev-override.json` — via a local `component:dev-override` error row or via `error`/`errors`
/// entries on the local host row mentioning `dev-override` / `dev_override`.
fn has_local_dev_override_error(page: &ViewPage, state: &UpdatesState) -> bool {
    if state.components.iter().any(|c| {
        c.host.is_none()
            && c.component == "dev-override"
            && matches!(&c.state, crate::updates_inventory::ComponentState::Other(s) if s.eq_ignore_ascii_case("error"))
    }) {
        return true;
    }
    let Ok(body) = serde_json::from_str::<serde_json::Value>(&page.body) else {
        return true;
    };
    let local_authority = page
        .cursor
        .as_deref()
        .and_then(crate::updates_inventory::parse_cursor_authority);
    let mentions_dev_override = |val: &serde_json::Value| {
        let lower = val.to_string().to_ascii_lowercase();
        lower.contains("dev-override") || lower.contains("dev_override")
    };
    if let Some(host) = crate::updates_inventory::local_host_row(&body, local_authority) {
        if host.get("error").is_some_and(mentions_dev_override) {
            return true;
        }
        if host
            .get("errors")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|errs| errs.iter().any(mentions_dev_override))
        {
            return true;
        }
    }
    if let Some(rows) = body.get("rows").and_then(serde_json::Value::as_array) {
        for row in rows {
            let cur = row.get("current").unwrap_or(row);
            if !crate::updates_inventory::is_local_row(row, cur, local_authority) {
                continue;
            }
            let key = cur.get("key").and_then(serde_json::Value::as_str);
            let comp = cur.get("component").and_then(serde_json::Value::as_str);
            if key == Some("component:dev-override") || comp == Some("dev-override") {
                let status_err = cur
                    .get("status")
                    .or_else(|| cur.get("state"))
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|s| s.eq_ignore_ascii_case("error"));
                let has_error_field = cur
                    .get("error")
                    .is_some_and(|v| !v.is_null() && v.as_str() != Some(""));
                if status_err || has_error_field {
                    return true;
                }
            }
        }
    }
    false
}

/// `Some(desktop update the row offers)` when the fresh `page`'s cursor authority matches
/// `expect.authority` and its host row is the expected release; `None` otherwise (including a
/// cached page, a page from another daemon authority, and any reload request on an old host).
pub(super) fn confirm_host_release(
    page: &ViewPage,
    expect: &HostExpectation,
    client_id: &str,
    daemon_api: Option<u32>,
) -> Option<Option<DesktopUpdate>> {
    if page.cached {
        return None;
    }
    let page_authority = page
        .cursor
        .as_deref()
        .and_then(|c| c.split(':').next())
        .unwrap_or_default();
    if !authority_matches(expect.authority.as_deref(), page_authority) {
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
    let override_cleared = !expect.expect_clear_dev_override
        || (state.dev_override.is_none() && !has_local_dev_override_error(page, &state));
    (on_target && digest_ok && channel_ok && override_cleared)
        .then(|| state.available_desktop_download(daemon_api))
}

/// A daemon's identity: its installation epoch and build. A restart into a new release
/// changes at least one of them.
type Identity = (Option<i64>, Option<String>);

/// When to ask `swd` to re-check its release channel (`updates.check.v1`) during the coupled
/// wait, so the `updates` View's host row refreshes even with periodic checks turned off:
/// once whenever the daemon's identity differs from the last one seen, and, throttled at most
/// every [`CHECK_EVERY`], once settled, after a restart (so a transient nudge failure while
/// acceptance or the operation is unreadable still recovers), or once [`CHECK_EVERY`] has
/// passed while reconciling.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CheckNudge {
    identity: Option<Identity>,
    restarted: bool,
    last: Option<Duration>,
}

impl CheckNudge {
    /// Starts from the daemon's identity before the upgrade (`None` when unknown: the first
    /// identity seen becomes the baseline).
    pub(super) fn new(initial: Option<Identity>) -> Self {
        Self {
            identity: initial,
            restarted: false,
            last: None,
        }
    }

    /// Whether to submit a check now, `elapsed` into the flow, having seen `seen`.
    pub(super) fn due(&mut self, seen: Identity, elapsed: Duration, settled: bool) -> bool {
        let restarted = self.identity.as_ref().is_some_and(|known| *known != seen);
        if restarted {
            self.restarted = true;
        }
        self.identity = Some(seen);
        let throttled = self
            .last
            .is_none_or(|at| elapsed.saturating_sub(at) >= CHECK_EVERY);
        let lagging = ((settled || self.restarted) && throttled)
            || (!settled && !self.restarted && self.last.is_none() && elapsed >= CHECK_EVERY)
            || (!settled && !self.restarted && self.last.is_some() && throttled);
        let due = restarted || lagging;
        if due {
            self.last = Some(elapsed);
        }
        due
    }
}

/// Reads the live daemon's `updates` View and confirms the expected host release, only after
/// verifying the probed daemon matches the upgrade Intent's authority. When it does not
/// confirm, nudges `updates.check.v1` on the requested channel as [`CheckNudge`] decides.
fn live_host_release(
    core: &Core,
    expect: &HostExpectation,
    client_id: &str,
    nudge: &mut CheckNudge,
    (elapsed, settled): (Duration, bool),
) -> Option<Option<DesktopUpdate>> {
    let info = core.probe().ok()?;
    if !authority_matches(expect.authority.as_deref(), &info.id) {
        return None;
    }
    let found = views::read_full_view(core, UPDATES_VIEW, None)
        .ok()
        .and_then(|page| confirm_host_release(&page, expect, client_id, info.api_max));
    if found.is_none() && nudge.due((info.epoch, info.build), elapsed, settled) {
        // Best effort: an older swd without the capability still converges on its own.
        drop(super::updates::check_channel(
            core,
            expect.channel.as_deref(),
        ));
    }
    found
}

/// The Intent key for coupled request `request_id` to `target`: the same for every retry of
/// this request, so a lost answer is looked up by key instead of upgrading twice. A per-launch
/// token keeps a later launch's request (whose IDs restart at 1) from reusing an old Intent.
pub(super) fn coupled_key(target: &str, request_id: u64) -> String {
    static LAUNCH: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let launch = LAUNCH.get_or_init(crate::updater::fsops::random_suffix);
    let target: String = target
        .trim()
        .bytes()
        .take(64)
        .map(|b| {
            if b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-') {
                char::from(b)
            } else {
                '_'
            }
        })
        .collect();
    format!("desktop-coupled-{target}-{launch}-{request_id}")
}

/// Where a `host.upgrade.v1` submit whose answer was lost stands after reconciling.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Reconciled {
    /// The authority accepted the Intent: follow this Operation.
    Operation(String),
    /// The live host already runs the target release (with the desktop update it offers).
    HostConfirmed(Option<Box<DesktopUpdate>>),
    /// The authority refused it: nothing ran.
    Refused(String),
    /// Nothing settled before the deadline, or the worker is stopping.
    TimedOut,
}

/// Reconciles an `UnknownAcceptance` submit until the deadline: looks the Intent up by key at
/// its authority, and checks the live host for the target release (a restart mid-upgrade can
/// leave the key unanswerable). `wait` sleeps one poll and says whether to give up.
pub(super) fn reconcile_acceptance(
    mut lookup: impl FnMut() -> Option<IntentRecord>,
    mut live: impl FnMut() -> Option<Option<DesktopUpdate>>,
    expired: impl Fn() -> bool,
    mut wait: impl FnMut() -> bool,
) -> Reconciled {
    loop {
        if expired() {
            return Reconciled::TimedOut;
        }
        if let Some(intent) = lookup() {
            match (intent.state, intent.operation) {
                (IntentState::Accepted | IntentState::Settled, Some(op)) if !op.is_empty() => {
                    return Reconciled::Operation(op);
                }
                (IntentState::Refused, _) => {
                    let why = intent.detail.unwrap_or_else(|| "nothing ran".into());
                    return Reconciled::Refused(why);
                }
                _ => {}
            }
        }
        if let Some(found) = live() {
            // A confirmation that arrives after the deadline is not accepted.
            return if expired() {
                Reconciled::TimedOut
            } else {
                Reconciled::HostConfirmed(found.map(Box::new))
            };
        }
        if wait() {
            return Reconciled::TimedOut;
        }
    }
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
    view_cache: &Arc<super::views::ViewSnapshotCache>,
) {
    let started = now_monotonic();
    let deadline = started + BUDGET;
    let id = job.request_id;
    let advance = |event: CoupledEvent| {
        // ast-grep-ignore: no-unconditional-ui-update -- coupled update state machine transition
        app.update(move |s, _tx| {
            s.updates.self_update.coupled_event(id, event);
        });
    };
    // What is left of the deadline; the host wait and the desktop download share it.
    let elapsed = || now_monotonic().saturating_duration_since(started);
    let remaining = || deadline.saturating_duration_since(now_monotonic());
    let expired = || remaining().is_zero();
    let initial_probe = core.probe().ok();
    let initial_authority = initial_probe
        .as_ref()
        .map(|d| d.id.clone())
        .filter(|a| !a.trim().is_empty());
    let mut expect = HostExpectation::of(
        &job.request,
        initial_authority,
        job.expect_clear_dev_override,
    );
    let client_id =
        crate::updates::load_or_create_client_id(&client_id_path(store)).unwrap_or_default();
    let timed_out = || {
        CoupledEvent::Abort(format!(
            "The host did not report {} within {} minutes.",
            expect.target,
            BUDGET.as_secs() / 60
        ))
    };
    let refused = |msg: &str| CoupledEvent::Abort(format!("The host refused the upgrade: {msg}"));
    let key = coupled_key(&expect.target, id);
    // The daemon before the upgrade: a different epoch or build later means it restarted.
    let mut nudge = CheckNudge::new(initial_probe.map(|d| (d.epoch, d.build)));
    // When the host reconciles straight to the target release, it is already confirmed.
    let mut confirmed = None;
    let op_id = match core.submit_host_upgrade(&job.request, Some(key.clone())) {
        Ok(sub) if sub.outcome == Outcome::Accepted => {
            if !sub.intent.authority.trim().is_empty() {
                expect.authority = Some(sub.intent.authority.clone());
            }
            sub.operation.map(|op| op.id).unwrap_or_default()
        }
        Ok(sub) if sub.outcome == Outcome::UnknownAcceptance => {
            if !sub.intent.authority.trim().is_empty() {
                expect.authority = Some(sub.intent.authority.clone());
            }
            // The request may have arrived: never abort on a lost answer, reconcile it.
            match reconcile_acceptance(
                || core.lookup(key.clone()).ok().flatten(),
                || live_host_release(core, &expect, &client_id, &mut nudge, (elapsed(), false)),
                expired,
                || stopped(stop),
            ) {
                Reconciled::Operation(op) => op,
                Reconciled::HostConfirmed(found) => {
                    confirmed = Some(found.map(|d| *d));
                    String::new()
                }
                Reconciled::Refused(msg) => return advance(refused(&msg)),
                Reconciled::TimedOut => return advance(timed_out()),
            }
        }
        Ok(sub) => {
            let msg = sub
                .refusal
                .map_or_else(|| format!("ended with {:?}", sub.outcome), |r| r.message);
            return advance(refused(&msg));
        }
        Err(err) => return advance(CoupledEvent::Abort(format!("Host upgrade failed: {err}"))),
    };
    advance(CoupledEvent::HostSubmitted {
        target_version: expect.target.clone(),
        op_id: op_id.clone(),
    });

    // Wait for the Operation. When it can't be read (swd restarting mid-upgrade), reconcile
    // from the live daemon's own report of its release.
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
                if privileged.is_some() {
                    view_cache.invalidate_views(&["updates"]);
                }
                // ast-grep-ignore: no-unconditional-ui-update -- applies settled host upgrade privileged-action state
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
                let look = (elapsed(), false);
                if let Some(found) = live_host_release(core, &expect, &client_id, &mut nudge, look)
                {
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
            .or_else(|| live_host_release(core, &expect, &client_id, &mut nudge, (elapsed(), true)))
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
    super::updates::refresh(core, app, view_cache);
    advance(CoupledEvent::HostReloaded {
        desktop_version: desktop.as_ref().map(|d| d.version.clone()),
    });
    if let Some(update) = desktop {
        // Every download step (signature + artifact) shares the same absolute deadline.
        match super::updates_worker::stage_desktop(app, install, &update, Some(deadline)) {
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
            authority: Some("dmn_test".into()),
            expect_clear_dev_override: false,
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
            confirm_host_release(&page(on_target.clone(), false, false), &beta, ME, Some(9)),
            None
        );
        // A page whose cursor authority names a replacement daemon (or lacks a cursor) is
        // refused even when version, digest and channel all match.
        let mut foreign = page(on_target.clone(), false, false);
        foreign.cursor = Some("dmn_replacement:2:9".into());
        assert_eq!(
            confirm_host_release(&foreign, &expect(Some(&digest)), ME, Some(9)),
            None
        );
        let mut unattributed = page(on_target, false, false);
        unattributed.cursor = None;
        assert_eq!(
            confirm_host_release(&unattributed, &expect(Some(&digest)), ME, Some(9)),
            None
        );
    }

    fn intent(state: IntentState, operation: Option<&str>) -> IntentRecord {
        IntentRecord {
            key: coupled_key("0.45.0", 1),
            parent: None,
            capability: sw_names::HOST_UPGRADE_V1.into(),
            authority: "dmn_test".into(),
            epoch: Some(1),
            payload_digest: String::new(),
            schema: String::new(),
            arguments: "{}".into(),
            state,
            operation: operation.map(str::to_owned),
            created_ms: 0,
            sent_ms: Some(0),
            expires_ms: None,
            detail: Some("no such release".into()),
        }
    }

    /// Runs [`reconcile_acceptance`] over scripted lookups and live reads, one per poll.
    fn reconcile(
        lookups: Vec<Option<IntentRecord>>,
        lives: Vec<Option<Option<DesktopUpdate>>>,
        polls: usize,
    ) -> (Reconciled, usize) {
        let (mut lookups, mut lives) = (lookups.into_iter(), lives.into_iter());
        let waited = std::cell::Cell::new(0);
        let out = reconcile_acceptance(
            || lookups.next().flatten(),
            || lives.next().flatten(),
            || false,
            || {
                waited.set(waited.get() + 1);
                waited.get() >= polls
            },
        );
        (out, waited.get())
    }

    #[test]
    fn a_lost_answer_is_reconciled_by_key_or_live_evidence_not_aborted() {
        // The key still reads `Sent` (daemon restarting), then the authority names the
        // Operation: the flow follows it.
        let (out, waited) = reconcile(
            vec![
                Some(intent(IntentState::Sent, None)),
                None,
                Some(intent(IntentState::Accepted, Some("op_up"))),
            ],
            vec![None, None, None],
            10,
        );
        assert_eq!(out, Reconciled::Operation("op_up".into()));
        assert_eq!(waited, 2);

        // The epoch changed so the key can't be settled, but the live host reports the target.
        let (out, _) = reconcile(
            vec![Some(intent(IntentState::Unknown, None)); 2],
            vec![None, Some(None)],
            10,
        );
        assert_eq!(out, Reconciled::HostConfirmed(None));

        // The authority holds no such key: nothing ran.
        let (out, _) = reconcile(vec![Some(intent(IntentState::Refused, None))], vec![], 10);
        assert_eq!(out, Reconciled::Refused("no such release".into()));

        // Nothing settles: give up only when the wait says so.
        let (out, waited) = reconcile(vec![], vec![], 3);
        assert_eq!((out, waited), (Reconciled::TimedOut, 3));

        // Past the deadline, a late confirmation is not accepted.
        let calls = std::cell::Cell::new(0);
        let out = reconcile_acceptance(
            || None,
            || Some(None),
            || {
                calls.set(calls.get() + 1);
                calls.get() > 1
            },
            || false,
        );
        assert_eq!(out, Reconciled::TimedOut);
    }

    #[test]
    fn coupled_keys_are_valid_stable_per_request_and_distinct_across_requests() {
        let key = coupled_key("v0.45.0+build.7", 3);
        assert_eq!(
            key,
            coupled_key("v0.45.0+build.7", 3),
            "retries reuse the key"
        );
        assert_ne!(key, coupled_key("v0.45.0+build.7", 4));
        assert!(key.starts_with("desktop-coupled-v0.45.0_build.7-"));
        assert!(sw_client_core::core::valid_key(&key), "{key}");
        assert!(sw_client_core::core::valid_key(&coupled_key(
            &"9".repeat(500),
            u64::MAX
        )));
    }

    #[test]
    fn the_wait_nudges_an_update_check_on_restart_and_throttled_once_settled() {
        let secs = Duration::from_secs;
        let old = (Some(1), Some("0.44.0".to_owned()));
        let new = (Some(2), Some("0.45.0".to_owned()));
        let mut nudge = CheckNudge::new(Some(old.clone()));
        // The same daemon while the upgrade runs: nothing to refresh.
        assert!(!nudge.due(old.clone(), secs(1), false));
        assert!(!nudge.due(old, secs(2), false));
        // swd restarted into the new build: check once, not on every poll.
        assert!(nudge.due(new.clone(), secs(3), false));
        assert!(!nudge.due(new.clone(), secs(4), false));
        // Settled, but the row still lags: at most once per CHECK_EVERY.
        assert!(!nudge.due(new.clone(), secs(10), true));
        assert!(nudge.due(new.clone(), secs(18), true));
        assert!(!nudge.due(new.clone(), secs(30), true));
        assert!(nudge.due(new.clone(), secs(33), true));
        // A build change alone (same epoch) is a restart too.
        let rebuilt = (Some(2), Some("0.45.1".to_owned()));
        assert!(nudge.due(rebuilt, secs(34), false));
        // Without a known baseline, the first identity seen becomes it.
        let mut fresh = CheckNudge::new(None);
        assert!(!fresh.due(new.clone(), secs(1), false));
        assert!(fresh.due((Some(3), None), secs(2), false));

        // Even while unsettled (e.g. acceptance or operation unreadable after restart), a
        // transient first nudge failure still retries every CHECK_EVERY instead of timing out.
        let mut retry = CheckNudge::new(Some((Some(1), Some("0.44.0".into()))));
        assert!(retry.due(new.clone(), secs(3), false));
        assert!(!retry.due(new.clone(), secs(10), false));
        assert!(retry.due(new.clone(), secs(18), false));
        assert!(!retry.due(new.clone(), secs(25), false));
        assert!(retry.due(new.clone(), secs(33), false));
        // Even if no identity change was seen while reconciling, periodic checks kick in after CHECK_EVERY.
        let mut blind = CheckNudge::new(None);
        assert!(!blind.due(new.clone(), secs(1), false));
        assert!(!blind.due(new.clone(), secs(14), false));
        assert!(blind.due(new.clone(), secs(15), false));
        assert!(!blind.due(new.clone(), secs(29), false));
        assert!(blind.due(new, secs(30), false));
    }

    #[test]
    fn confirm_host_release_enforces_clear_dev_override_and_min_daemon_api() {
        let digest = format!("sha256:{}", "d".repeat(64));
        let mut req = expect(Some(&digest));
        req.channel = Some("canary".into());
        req.expect_clear_dev_override = true;

        let active_override = json!({
            "active": true,
            "version": "dev-20261227T010000Z-abcdef1",
            "commit": "abcdef1",
            "dirty": false,
            "installed_at": "2026-12-27T01:00:00Z",
            "return_channel": "canary"
        });
        let still_overridden = json!({
            "current_version": "v0.45.0",
            "channel": "canary",
            "manifest_digest": digest,
            "dev_override": active_override,
        });
        assert_eq!(
            confirm_host_release(&page(still_overridden, false, false), &req, ME, Some(12)),
            None,
            "must refuse confirmation while dev_override is still active"
        );

        let cleared_with_min_api = page(
            json!({
                "current_version": "v0.45.0",
                "channel": "canary",
                "manifest_digest": digest,
                "clients": {
                    CLIENT_KIND: {
                        "version": "9.0.0",
                        "archive": "d.tar.zst",
                        "archive_sha256": "a".repeat(64),
                        "min_daemon_api": 12,
                        "targets": {
                            (host_target_key().unwrap_or("linux-x64")): {
                                "url": "https://dl.example.invalid/desktop",
                                "sha256": "b".repeat(64)
                            }
                        }
                    }
                }
            }),
            false,
            false,
        );
        // Host cleared dev_override, but desktop catalog entry requires newer daemon API:
        // confirms the host release with NO desktop update staged (`Some(None)`).
        assert_eq!(
            confirm_host_release(&cleared_with_min_api, &req, ME, Some(9)),
            Some(None)
        );
        assert_eq!(
            confirm_host_release(&cleared_with_min_api, &req, ME, None),
            Some(None)
        );

        // Once dev_override is cleared AND daemon_api >= min_daemon_api, returns the desktop cut.
        let confirmed = confirm_host_release(&cleared_with_min_api, &req, ME, Some(12))
            .expect("host confirmed after dev_override cleared");
        if host_target_key().is_some() {
            let desktop = confirmed.expect("desktop update offered when daemon_api satisfies min");
            assert_eq!(desktop.version, "9.0.0");
            assert_eq!(desktop.min_daemon_api, Some(12));
        }

        // Omitted `dev_override` alongside a local `component:dev-override` error row (state or
        // status or error field) MUST refuse confirmation when expect_clear_dev_override is true.
        let make_page_with_rows = |rows: serde_json::Value| ViewPage {
            name: UPDATES_VIEW.into(),
            cursor: Some("dmn_test:1:10".into()),
            fold: None,
            continuation: None,
            cached: false,
            age_ms: 0,
            body: json!({ "rows": rows }).to_string(),
        };
        let host_base = json!({
            "key": "host",
            "kind": "release",
            "current_version": "v0.45.0",
            "channel": "canary",
            "manifest_digest": digest,
        });
        for err_row in [
            json!({
                "key": "component:dev-override",
                "kind": "component",
                "component": "dev-override",
                "state": "error",
                "detail": "dev-override.json does not read"
            }),
            json!({
                "key": "component:dev-override",
                "kind": "component",
                "component": "dev-override",
                "status": "error"
            }),
            json!({
                "key": "component:dev-override",
                "kind": "component",
                "component": "dev-override",
                "error": "corrupt lease"
            }),
        ] {
            let p = make_page_with_rows(json!([host_base, err_row]));
            assert_eq!(
                confirm_host_release(&p, &req, ME, Some(12)),
                None,
                "must refuse confirmation when component:dev-override error row is present"
            );
        }

        // Host row `errors` mentioning `dev-override` also refuses confirmation.
        let host_with_err = json!({
            "key": "host",
            "kind": "release",
            "current_version": "v0.45.0",
            "channel": "canary",
            "manifest_digest": digest,
            "errors": [{ "reason": "SW_UPDATES_STATE_UNREADABLE", "message": "dev-override.json corrupt" }]
        });
        assert_eq!(
            confirm_host_release(
                &make_page_with_rows(json!([host_with_err])),
                &req,
                ME,
                Some(12)
            ),
            None
        );

        // An unrelated remote peer's `component:dev-override` error row does not block local host,
        // even when `owner` is null and peer ownership is carried in `origin`.
        for peer_err in [
            json!({
                "owner": "dmn_other",
                "key": "component:dev-override",
                "kind": "component",
                "component": "dev-override",
                "state": "error",
                "detail": "peer dev-override.json corrupt"
            }),
            json!({
                "owner": null,
                "origin": "dmn_peer",
                "key": "component:dev-override",
                "kind": "component",
                "component": "dev-override",
                "state": "error",
                "detail": "peer dev-override.json corrupt"
            }),
        ] {
            assert_eq!(
                confirm_host_release(
                    &make_page_with_rows(json!([host_base.clone(), peer_err])),
                    &req,
                    ME,
                    Some(12)
                ),
                Some(None)
            );
        }
    }

    #[test]
    fn live_reconciliation_requires_the_submitted_intents_authority_and_requested_channel() {
        assert!(authority_matches(Some("dmn_orig"), "dmn_orig"));
        assert!(!authority_matches(Some("dmn_orig"), "dmn_replacement"));
        assert!(!authority_matches(None, "dmn_orig"));
        assert!(!authority_matches(Some(""), "dmn_orig"));
        assert_eq!(super::super::updates::check_arguments(None), "{}");
        assert_eq!(super::super::updates::check_arguments(Some("  ")), "{}");
        assert_eq!(
            super::super::updates::check_arguments(Some("beta")),
            r#"{"channel":"beta"}"#
        );
    }
}
