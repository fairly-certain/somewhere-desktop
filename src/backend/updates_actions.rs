//! Update and fleet-convergence commands: the [`UpdateCommand`] group the UI sends, and the
//! typed submits for `host.upgrade.v1`, `fleet.converge.v1`, `release.quarantine.v1` and
//! `updates.decision.snooze.v1` (built with `sw-client-core`'s request types so their shape
//! always matches the daemon's input schemas).
//!
//! Staging, applying and the coupled host + desktop flow run on the owned
//! [`super::updates_worker::UpdateWorker`] thread so a download never blocks the main worker.

use std::sync::{Arc, mpsc};

use rune::AppHandle;
use sw_client_core::{
    Core, FleetConvergeRequest, HostUpgradeRequest, Outcome, ReleaseQuarantineRequest,
    SnoozeDecisionRequest, Subscription,
};

use super::listeners::OpListener;
use super::{BackendCommand, push_notice};
use crate::model::{MAX_OPERATIONS, OperationItem};
use crate::state::AppState;
use crate::updater::StagedRelease;
use crate::updates::DesktopUpdate;

/// Commands for desktop updates, host upgrades and fleet convergence.
#[derive(Debug, Clone)]
pub(crate) enum UpdateCommand {
    /// Ask `swd` to check its release channel (`updates.check.v1`), then re-read `updates`.
    CheckUpdates,
    /// Register this desktop's presence (`updates.client.register.v1`) on connect/reconnect.
    RegisterUpdateClient,
    /// Download, verify and stage a catalogue desktop release in the background.
    StageDesktopUpdate(DesktopUpdate),
    /// Swap in the staged release, start the relaunch helper and quit.
    RestartToApplyDesktopUpdate(StagedRelease),
    SubmitHostUpgrade {
        target_version: String,
        host: Option<String>,
        channel: Option<String>,
        manifest_digest: Option<String>,
        dry_run: bool,
    },
    /// `host.upgrade.v1`, wait for `swd` on the new release, then stage the matching desktop.
    StartCoupledHostAndDesktopUpdate {
        target_version: String,
        channel: Option<String>,
        manifest_digest: Option<String>,
    },
    SubmitFleetConverge {
        request: FleetConvergeRequest,
        dry_run: bool,
    },
    QuarantineRelease {
        version: String,
        reason: String,
        manifest_digest: Option<String>,
        clear: bool,
    },
    SnoozeDecision {
        operation: String,
        duration_seconds: u64,
        reason: Option<String>,
    },
}

impl From<UpdateCommand> for BackendCommand {
    fn from(cmd: UpdateCommand) -> Self {
        Self::Update(cmd)
    }
}

/// What the typed submits need from the main worker.
pub(super) struct SubmitCx<'a> {
    pub(super) core: &'a Arc<Core>,
    pub(super) app: &'a AppHandle<AppState>,
    pub(super) worker_tx: &'a mpsc::Sender<BackendCommand>,
    pub(super) op_subs: &'a mut Vec<Arc<Subscription>>,
}

/// Runs one of the typed submits; returns `false` for commands this module does not own.
pub(super) fn submit(cmd: &UpdateCommand, cx: &mut SubmitCx<'_>) -> bool {
    let (capability, summary, result) = match cmd {
        UpdateCommand::SubmitHostUpgrade {
            target_version,
            host,
            channel,
            manifest_digest,
            dry_run,
        } => {
            let req = HostUpgradeRequest {
                host: host.clone(),
                channel: channel.clone(),
                manifest_digest: manifest_digest.clone(),
                dry_run: *dry_run,
                ..HostUpgradeRequest::new(target_version.clone())
            };
            let what = if *dry_run {
                "Host upgrade dry run"
            } else {
                "Host upgrade"
            };
            (
                HostUpgradeRequest::CAPABILITY,
                format!("{what} to {target_version}"),
                cx.core.submit_host_upgrade(&req, None),
            )
        }
        UpdateCommand::SubmitFleetConverge { request, dry_run } => {
            // `fleet.converge.v1` has no dry-run member: a dry run is a host upgrade dry run of
            // the same target, which validates the release and manifest without moving anything.
            if *dry_run {
                let req = HostUpgradeRequest {
                    channel: request.channel.clone(),
                    manifest_digest: request.manifest_digest.clone(),
                    dry_run: true,
                    ..HostUpgradeRequest::new(request.target_version.clone())
                };
                (
                    HostUpgradeRequest::CAPABILITY,
                    format!("Fleet dry run for {}", request.target_version),
                    cx.core.submit_host_upgrade(&req, None),
                )
            } else {
                (
                    FleetConvergeRequest::CAPABILITY,
                    format!("Fleet convergence to {}", request.target_version),
                    cx.core.submit_fleet_converge(request, None),
                )
            }
        }
        UpdateCommand::QuarantineRelease {
            version,
            reason,
            manifest_digest,
            clear,
        } => {
            let req = ReleaseQuarantineRequest {
                manifest_digest: manifest_digest.clone(),
                clear: *clear,
                ..ReleaseQuarantineRequest::new(version.clone(), reason.clone())
            };
            let what = if *clear {
                "Clear quarantine of"
            } else {
                "Quarantine"
            };
            (
                ReleaseQuarantineRequest::CAPABILITY,
                format!("{what} {version}"),
                cx.core.quarantine_release(&req, None),
            )
        }
        UpdateCommand::SnoozeDecision {
            operation,
            duration_seconds,
            reason,
        } => {
            let req = SnoozeDecisionRequest {
                operation: operation.clone(),
                duration_seconds: Some(*duration_seconds),
                reason: reason.clone(),
            };
            (
                SnoozeDecisionRequest::CAPABILITY,
                format!("Snooze {operation}"),
                cx.core.snooze_decision(&req, None),
            )
        }
        _ => return false,
    };
    let dry_run_done = matches!(
        cmd,
        UpdateCommand::SubmitFleetConverge { dry_run: true, .. }
    );
    if dry_run_done {
        cx.app.update(|s, _tx| s.fleet.form.dry_run_pending = false);
    }
    match result {
        Ok(sub) if sub.outcome == Outcome::Accepted => {
            if let Some(op) = sub.operation {
                track(cx, capability, summary, op);
            } else {
                push_notice(cx.app, format!("Submitted {summary}"), false);
            }
        }
        Ok(sub) => {
            let detail = sub.refusal.map_or_else(
                || format!("{summary} ended with {:?}", sub.outcome),
                |r| crate::errors::format_human_error(&r.message, r.reason.as_deref()),
            );
            push_notice(cx.app, detail, true);
        }
        Err(err) => push_notice(
            cx.app,
            crate::errors::format_human_error(&format!("{summary} failed: {err}"), None),
            true,
        ),
    }
    true
}

/// Lists the admitted Operation in Activity and follows its events.
fn track(
    cx: &mut SubmitCx<'_>,
    capability: &str,
    summary: String,
    op: sw_client_core::OperationRecord,
) {
    let item = OperationItem {
        id: op.id.clone(),
        capability: capability.to_owned(),
        state: op.state.clone(),
        terminal: op.terminal,
        cancel_requested: op.cancel_requested,
        summary: summary.clone(),
        stages: vec![op.state.clone()],
        error: None,
        machine: None,
        context: None,
        owner_label: None,
        forward_port: None,
        forward_listen: None,
        open_when_ready: false,
    };
    cx.app.update(move |s, _tx| {
        s.triggered_operations.insert(item.id.clone());
        s.operations.insert(0, item);
        s.operations.truncate(MAX_OPERATIONS);
        s.set_toast(format!("Submitted {summary}"));
    });
    if op.terminal {
        super::update_operation_record(cx.app, &op);
    } else {
        let listener = Arc::new(OpListener::new(
            op.id.clone(),
            cx.app.clone(),
            cx.worker_tx.clone(),
        ));
        cx.op_subs.push(cx.core.events(op.id, op.cursor, listener));
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    /// An input schema declaring `props` (all optional strings/booleans/integers).
    fn schema(cap: &str, props: &[(&str, &str)]) -> Value {
        let properties: serde_json::Map<String, Value> = props
            .iter()
            .map(|(k, t)| {
                let ty = if *t == "array" {
                    json!({"type": "array", "items": {"type": "string"}})
                } else {
                    json!({"type": t})
                };
                ((*k).to_owned(), ty)
            })
            .collect();
        json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "$id": format!("sw:{cap}/in"), "type": "object", "additionalProperties": false,
            "properties": properties
        })
    }

    /// Every typed request the Updates & Fleet panel submits reaches the fake daemon as a root
    /// Intent of the right capability with the request's own arguments.
    #[test]
    fn fake_daemon_admits_host_upgrade_converge_quarantine_and_snooze() {
        let s = "string";
        let caps = [
            (
                sw_names::HOST_UPGRADE_V1,
                schema(
                    sw_names::HOST_UPGRADE_V1,
                    &[
                        ("target_version", s),
                        ("host", s),
                        ("channel", s),
                        ("manifest_digest", s),
                        ("allow_quarantined", "boolean"),
                        ("dry_run", "boolean"),
                    ],
                ),
            ),
            (
                sw_names::FLEET_CONVERGE_V1,
                schema(
                    sw_names::FLEET_CONVERGE_V1,
                    &[
                        ("target_version", s),
                        ("channel", s),
                        ("manifest_digest", s),
                        ("canary_host", s),
                        ("gateways", "array"),
                        ("hosts", "array"),
                        ("bundles", "array"),
                        ("sandboxes", "array"),
                        ("batch_size", "integer"),
                        ("defer_offline", "boolean"),
                        ("allow_quarantined", "boolean"),
                        ("max_retries", "integer"),
                    ],
                ),
            ),
            (
                sw_names::RELEASE_QUARANTINE_V1,
                schema(
                    sw_names::RELEASE_QUARANTINE_V1,
                    &[
                        ("version", s),
                        ("reason", s),
                        ("manifest_digest", s),
                        ("clear", "boolean"),
                    ],
                ),
            ),
            (
                sw_names::UPDATES_DECISION_SNOOZE_V1,
                schema(
                    sw_names::UPDATES_DECISION_SNOOZE_V1,
                    &[
                        ("operation", s),
                        ("duration_seconds", "integer"),
                        ("reason", s),
                    ],
                ),
            ),
        ];
        let h = crate::backend::updates::tests::start("sw-upd-act-", &caps);
        let (core, fake) = (h.core.as_ref(), h.fake.as_ref());

        let host = HostUpgradeRequest {
            channel: Some("beta".into()),
            dry_run: true,
            ..HostUpgradeRequest::new("0.45.0")
        };
        let converge = FleetConvergeRequest {
            canary_host: Some("dmn_canary".into()),
            hosts: vec!["dmn_a".into()],
            defer_offline: Some(true),
            ..FleetConvergeRequest::new("0.45.0")
        };
        let quarantine = ReleaseQuarantineRequest {
            clear: true,
            ..ReleaseQuarantineRequest::new("0.45.0", "canary failed")
        };
        let snooze = SnoozeDecisionRequest {
            operation: "op_9".into(),
            duration_seconds: Some(3600),
            reason: None,
        };
        for sub in [
            core.submit_host_upgrade(&host, None),
            core.submit_fleet_converge(&converge, None),
            core.quarantine_release(&quarantine, None),
            core.snooze_decision(&snooze, None),
        ] {
            assert_eq!(sub.unwrap().outcome, Outcome::Accepted);
        }
        assert_eq!(fake.counters().intents_posted, 4);
        let intents = core.intents().unwrap();
        let args = |cap: &str| -> Value {
            let i = intents.iter().find(|i| i.capability == cap).expect(cap);
            assert!(i.operation.is_some(), "{cap} admitted as an Operation");
            serde_json::from_str(&i.arguments).unwrap()
        };
        assert_eq!(args(sw_names::HOST_UPGRADE_V1), host.arguments());
        assert_eq!(
            args(sw_names::FLEET_CONVERGE_V1)["canary_host"],
            "dmn_canary"
        );
        assert_eq!(args(sw_names::FLEET_CONVERGE_V1)["defer_offline"], true);
        assert_eq!(args(sw_names::RELEASE_QUARANTINE_V1)["clear"], true);
        assert_eq!(
            args(sw_names::UPDATES_DECISION_SNOOZE_V1)["duration_seconds"],
            3600
        );

        // Shape errors are caught before the wire.
        assert!(
            core.submit_host_upgrade(&HostUpgradeRequest::new(" "), None)
                .is_err()
        );
        assert!(
            core.quarantine_release(&ReleaseQuarantineRequest::new("0.45.0", ""), None)
                .is_err()
        );
        assert_eq!(fake.counters().intents_posted, 4);
    }
}
