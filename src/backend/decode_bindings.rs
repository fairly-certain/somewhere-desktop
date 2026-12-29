//! Tolerant JSON decoders for the `bindings` View and `ingress.witness.v1` Operation results.

use serde_json::Value;
#[cfg(test)]
use sw_client_core::ViewPage;

use crate::bindings::{
    IncarnationTransitionRow, LocalListenerItem, ServiceBindingRow, ServiceWitnessView,
};

fn str_at<'a>(val: &'a Value, path: &[&str]) -> Option<&'a str> {
    let mut cur = val;
    for key in path {
        cur = cur.get(*key)?;
    }
    cur.as_str()
}

fn opt_trimmed_str(val: &Value, path: &[&str]) -> Option<String> {
    str_at(val, path)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn bool_at(val: &Value, path: &[&str]) -> Option<bool> {
    let mut cur = val;
    for key in path {
        cur = cur.get(*key)?;
    }
    cur.as_bool()
}

fn u64_at(val: &Value, path: &[&str]) -> Option<u64> {
    let mut cur = val;
    for key in path {
        cur = cur.get(*key)?;
    }
    cur.as_u64()
}

/// Decodes a `bindings` View page into sorted `ServiceBindingRow` items.
#[cfg(test)]
#[must_use]
pub(crate) fn decode_bindings(page: &ViewPage) -> Vec<ServiceBindingRow> {
    let Ok(root) = serde_json::from_str::<Value>(&page.body) else {
        return Vec::new();
    };
    decode_bindings_from_value(&root)
}

/// Decodes a `bindings` View from an already-parsed JSON document.
#[must_use]
pub(crate) fn decode_bindings_from_value(root: &Value) -> Vec<ServiceBindingRow> {
    let Some(rows) = root.get("rows").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let Some(cur) = row.get("current") else {
            continue;
        };
        let binding_id = str_at(cur, &["binding_id"])
            .unwrap_or_default()
            .trim()
            .to_owned();
        if binding_id.is_empty() {
            continue;
        }
        let authority = str_at(cur, &["authority"])
            .or_else(|| str_at(row, &["owner"]))
            .unwrap_or("local")
            .to_owned();
        let key = str_at(cur, &["key"])
            .or_else(|| str_at(row, &["key"]))
            .map(str::to_owned)
            .unwrap_or_else(|| format!("{authority}/{binding_id}"));
        let listen_port = u64_at(cur, &["listen_port"])
            .and_then(|p| u16::try_from(p).ok())
            .unwrap_or(0);
        let target_port = u64_at(cur, &["target_port"])
            .and_then(|p| u16::try_from(p).ok())
            .unwrap_or(0);
        let consumer_count = u64_at(cur, &["consumer_count"])
            .and_then(|c| usize::try_from(c).ok())
            .unwrap_or(0);
        let transitions = cur
            .get("transitions")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|t| {
                        let at = opt_trimmed_str(t, &["at"])?;
                        Some(IncarnationTransitionRow {
                            from: opt_trimmed_str(t, &["from"]),
                            to: opt_trimmed_str(t, &["to"]),
                            at,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();

        out.push(ServiceBindingRow {
            key,
            source: str_at(row, &["source"]).unwrap_or("local").to_owned(),
            authority,
            binding_id,
            consumer_scope: str_at(cur, &["consumer_scope"])
                .unwrap_or_default()
                .trim()
                .to_owned(),
            consumer_generation: opt_trimmed_str(cur, &["consumer_generation"]),
            listen_port,
            listen_url: str_at(cur, &["listen_url"])
                .filter(|s| !s.trim().is_empty())
                .map_or_else(|| format!("http://127.0.0.1:{listen_port}"), str::to_owned),
            provider_instance: str_at(cur, &["provider_instance"])
                .unwrap_or_default()
                .to_owned(),
            machine: str_at(cur, &["machine"])
                .unwrap_or_default()
                .trim()
                .to_owned(),
            machine_generation: opt_trimmed_str(cur, &["machine_generation"]),
            service: str_at(cur, &["service"])
                .unwrap_or_default()
                .trim()
                .to_owned(),
            target_port,
            host_rewrite: str_at(cur, &["host_rewrite"])
                .unwrap_or("preserve")
                .to_owned(),
            mode: str_at(cur, &["mode"]).unwrap_or("follow").to_owned(),
            pinned_incarnation: opt_trimmed_str(cur, &["pinned_incarnation"]),
            observed_incarnation: opt_trimmed_str(cur, &["observed_incarnation"]),
            status: str_at(cur, &["status"]).unwrap_or("active").to_owned(),
            last_error: opt_trimmed_str(cur, &["last_error"]),
            shared_target: bool_at(cur, &["shared_target"]).unwrap_or(false),
            consumer_count,
            tap_enabled: bool_at(cur, &["tap_enabled"]).unwrap_or(false),
            fixture_ref: opt_trimmed_str(cur, &["fixture_ref"]),
            created_at: str_at(cur, &["created_at"]).unwrap_or("-").to_owned(),
            expires_at: str_at(cur, &["expires_at"]).unwrap_or("-").to_owned(),
            transitions,
        });
    }
    out.sort_by(|a, b| {
        a.machine
            .cmp(&b.machine)
            .then_with(|| a.service.cmp(&b.service))
            .then_with(|| a.consumer_scope.cmp(&b.consumer_scope))
            .then_with(|| a.binding_id.cmp(&b.binding_id))
    });
    out
}

/// Decodes a `ServiceWitness` JSON result from `ingress.witness.v1`.
#[must_use]
pub(crate) fn decode_witness_result(res: &Value) -> Option<ServiceWitnessView> {
    let epistemic_status = opt_trimmed_str(res, &["epistemic_status"])?;
    Some(ServiceWitnessView {
        epistemic_status,
        reason: str_at(res, &["reason"]).unwrap_or_default().to_owned(),
        binding_id: opt_trimmed_str(res, &["binding_id"]),
        consumer_scope: opt_trimmed_str(res, &["consumer_scope"]),
        target_endpoint: opt_trimmed_str(res, &["target_endpoint"]),
        mode: opt_trimmed_str(res, &["mode"]),
        pinned_incarnation: opt_trimmed_str(res, &["pinned_incarnation"]),
        observed_incarnation: opt_trimmed_str(res, &["observed_incarnation"]),
        incarnation_match: bool_at(res, &["incarnation_match"]),
        shared_target: bool_at(res, &["shared_target"]).unwrap_or(false),
        consumer_count: u64_at(res, &["consumer_count"])
            .and_then(|c| usize::try_from(c).ok())
            .unwrap_or(0),
        request_nonce: str_at(res, &["request_nonce"])
            .unwrap_or_default()
            .to_owned(),
        probe_status: u64_at(res, &["probe_status"]).and_then(|p| u16::try_from(p).ok()),
        responding_revision: opt_trimmed_str(res, &["responding_revision"]),
        echoed_nonce: opt_trimmed_str(res, &["echoed_nonce"]),
        expected_revision: opt_trimmed_str(res, &["expected_revision"]),
        revision_match: bool_at(res, &["revision_match"]),
        fixture_ref: opt_trimmed_str(res, &["fixture_ref"]),
        responding_fixture_ref: opt_trimmed_str(res, &["responding_fixture_ref"]),
        fixture_match: bool_at(res, &["fixture_match"]),
        observed_at: str_at(res, &["observed_at"]).unwrap_or("-").to_owned(),
        source: str_at(res, &["source"]).unwrap_or("probe").to_owned(),
    })
}

/// Decodes `listeners` from an `ingress.listeners.observe.v1` Operation result.
///
/// Unattached ports are sorted before attached ones, then by `(port, pid)`.
#[must_use]
pub(crate) fn decode_local_listeners_result(res: &Value) -> Vec<LocalListenerItem> {
    let Some(arr) = res.get("listeners").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(port) = u64_at(item, &["port"])
            .and_then(|p| u16::try_from(p).ok())
            .filter(|p| *p >= 1024)
        else {
            continue;
        };
        let pid = u64_at(item, &["pid"])
            .and_then(|p| u32::try_from(p).ok())
            .unwrap_or(0);
        let process_name =
            opt_trimmed_str(item, &["process_name"]).unwrap_or_else(|| "unknown".into());
        out.push(LocalListenerItem {
            port,
            pid,
            process_name,
            cwd: opt_trimmed_str(item, &["cwd"]),
            incarnation: opt_trimmed_str(item, &["incarnation"]),
            attached: bool_at(item, &["attached"]).unwrap_or(false),
            attached_machine: opt_trimmed_str(item, &["attached_machine"]),
            attached_service: opt_trimmed_str(item, &["attached_service"]),
        });
    }
    out.sort_by_key(|item| (item.attached, item.port, item.pid));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_bindings_view_and_witness_result() {
        let page = ViewPage {
            name: "bindings".into(),
            body: serde_json::json!({
                "rows": [{
                    "key": "dmn_1/bnd_01",
                    "source": "ingress",
                    "owner": "dmn_1",
                    "current": {
                        "key": "dmn_1/bnd_01",
                        "binding_id": "bnd_01",
                        "authority": "dmn_1",
                        "consumer_scope": "fe-9758",
                        "consumer_generation": "gen_2",
                        "listen_port": 45935,
                        "listen_url": "http://127.0.0.1:45935",
                        "provider_instance": "hostdir",
                        "machine": "mis-host",
                        "machine_generation": "gen_1",
                        "service": "mis",
                        "target_port": 8080,
                        "host_rewrite": "preserve",
                        "mode": "pin",
                        "pinned_incarnation": "boot:pid:10:1",
                        "observed_incarnation": "boot:pid:11:2",
                        "status": "incarnation_mismatch",
                        "last_error": "restarted",
                        "shared_target": true,
                        "consumer_count": 3,
                        "tap_enabled": true,
                        "fixture_ref": "seed-v1",
                        "created_at": "2026-12-29T00:00:00Z",
                        "expires_at": "2026-12-29T04:00:00Z",
                        "transitions": [{
                            "from": "boot:pid:10:1",
                            "to": "boot:pid:11:2",
                            "at": "2026-12-29T00:10:00Z"
                        }]
                    }
                }]
            })
            .to_string(),
            cursor: None,
            fold: None,
            continuation: None,
            cached: false,
            age_ms: 0,
        };
        let rows = decode_bindings(&page);
        assert_eq!(rows.len(), 1);
        let b = &rows[0];
        assert_eq!(b.binding_id, "bnd_01");
        assert_eq!(b.listen_port, 45935);
        assert_eq!(b.consumer_count, 3);
        assert!(b.shared_target);
        assert!(b.is_pinned());
        assert!(b.is_broken());
        assert_eq!(b.transitions.len(), 1);
        assert_eq!(b.transitions[0].from.as_deref(), Some("boot:pid:10:1"));

        let witness_json = serde_json::json!({
            "epistemic_status": "independently_confirmed",
            "reason": "nonce and revision matched",
            "binding_id": "bnd_01",
            "consumer_scope": "fe-9758",
            "target_endpoint": "http://127.0.0.1:8080",
            "mode": "pin",
            "pinned_incarnation": "boot:pid:10:1",
            "observed_incarnation": "boot:pid:10:1",
            "incarnation_match": true,
            "shared_target": true,
            "consumer_count": 3,
            "request_nonce": "nonce-abc",
            "probe_status": 200,
            "responding_revision": "rev-1",
            "echoed_nonce": "nonce-abc",
            "expected_revision": "rev-1",
            "revision_match": true,
            "fixture_ref": "seed-v1",
            "responding_fixture_ref": "seed-v1",
            "fixture_match": true,
            "observed_at": "2026-12-29T00:12:00Z",
            "source": "probe"
        });
        let w = decode_witness_result(&witness_json).expect("witness");
        assert_eq!(w.epistemic_status, "independently_confirmed");
        assert_eq!(w.probe_status, Some(200));
        assert_eq!(w.incarnation_match, Some(true));
        assert_eq!(w.revision_match, Some(true));
        assert_eq!(w.fixture_match, Some(true));
    }

    #[test]
    fn binding_status_and_witness_labels_match_plan_tables() {
        use crate::bindings::{binding_status_display, witness_status_label};

        let sample_witness = |status: &str, probe_status: Option<u16>| ServiceWitnessView {
            epistemic_status: status.into(),
            reason: "reason".into(),
            binding_id: Some("bnd_1".into()),
            consumer_scope: Some("fe-9758".into()),
            target_endpoint: Some("http://127.0.0.1:8080".into()),
            mode: Some("pin".into()),
            pinned_incarnation: Some("boot:pid:10:1".into()),
            observed_incarnation: Some("boot:pid:10:1".into()),
            incarnation_match: Some(true),
            shared_target: false,
            consumer_count: 1,
            request_nonce: "nonce-1".into(),
            probe_status,
            responding_revision: None,
            echoed_nonce: None,
            expected_revision: None,
            revision_match: None,
            fixture_ref: None,
            responding_fixture_ref: None,
            fixture_match: None,
            observed_at: "2026-12-29T00:05:00Z".into(),
            source: "probe".into(),
        };

        assert_eq!(binding_status_display("active"), None);
        assert_eq!(
            binding_status_display("incarnation_mismatch"),
            Some(("Backend restarted", true))
        );
        assert_eq!(
            binding_status_display("target_stopped"),
            Some(("Backend unavailable", true))
        );
        assert_eq!(
            binding_status_display("unavailable"),
            Some(("Address in use", true))
        );
        assert_eq!(
            witness_status_label(&sample_witness("independently_confirmed", Some(200))),
            "Confirmed"
        );
        assert_eq!(
            witness_status_label(&sample_witness("observed", Some(200))),
            "Answered, not confirmed"
        );
        assert_eq!(
            witness_status_label(&sample_witness("observed", None)),
            "Answered, not confirmed"
        );
        assert_eq!(
            witness_status_label(&sample_witness("observed", Some(410))),
            "Refused: backend restarted"
        );
        assert_eq!(
            witness_status_label(&sample_witness("observed", Some(502))),
            "Answered with HTTP 502"
        );
        assert_eq!(
            witness_status_label(&sample_witness("declared", None)),
            "Not checked"
        );
        assert_eq!(
            witness_status_label(&sample_witness("unknown", None)),
            "No answer"
        );
    }

    #[test]
    fn apply_bindings_clears_witness_on_incarnation_change_and_removal() {
        use crate::state::AppState;

        let mk_binding = |id: &str, observed: &str, status: &str| ServiceBindingRow {
            key: format!("dmn_1/{id}"),
            source: "ingress".into(),
            authority: "actuallymaybe-linux".into(),
            binding_id: id.into(),
            consumer_scope: "fe-9758".into(),
            consumer_generation: None,
            listen_port: 45935,
            listen_url: "http://127.0.0.1:45935".into(),
            provider_instance: "hostdir".into(),
            machine: "mis-host".into(),
            machine_generation: Some("gen_1".into()),
            service: "mis".into(),
            target_port: 8080,
            host_rewrite: "preserve".into(),
            mode: "pin".into(),
            pinned_incarnation: Some("boot:pid:10:1".into()),
            observed_incarnation: Some(observed.into()),
            status: status.into(),
            last_error: None,
            shared_target: false,
            consumer_count: 1,
            tap_enabled: false,
            fixture_ref: None,
            created_at: "2026-12-29T00:00:00Z".into(),
            expires_at: "2026-12-29T04:00:00Z".into(),
            transitions: Vec::new(),
        };
        let mk_witness = |id: &str, status: &str| ServiceWitnessView {
            epistemic_status: status.into(),
            reason: "reason".into(),
            binding_id: Some(id.into()),
            consumer_scope: Some("fe-9758".into()),
            target_endpoint: Some("http://127.0.0.1:8080".into()),
            mode: Some("pin".into()),
            pinned_incarnation: Some("boot:pid:10:1".into()),
            observed_incarnation: Some("boot:pid:10:1".into()),
            incarnation_match: Some(true),
            shared_target: false,
            consumer_count: 1,
            request_nonce: "nonce-1".into(),
            probe_status: Some(200),
            responding_revision: None,
            echoed_nonce: None,
            expected_revision: None,
            revision_match: None,
            fixture_ref: None,
            responding_fixture_ref: None,
            fixture_match: None,
            observed_at: "2026-12-29T00:05:00Z".into(),
            source: "probe".into(),
        };

        let mut state = AppState::default();
        let b1 = mk_binding("bnd_1", "boot:pid:10:1", "active");
        let b2 = mk_binding("bnd_2", "boot:pid:20:2", "active");
        state.apply_bindings(vec![b1.clone(), b2]);
        state.binding_witnesses.insert(
            "bnd_1".into(),
            mk_witness("bnd_1", "independently_confirmed"),
        );
        state
            .binding_witnesses
            .insert("bnd_2".into(), mk_witness("bnd_2", "observed"));

        let mut b1_restarted = b1;
        b1_restarted.observed_incarnation = Some("boot:pid:99:9".into());
        b1_restarted.status = "incarnation_mismatch".into();
        assert!(state.apply_bindings(vec![b1_restarted]));
        assert!(state.binding_witnesses.is_empty());
    }

    #[test]
    fn standalone_attached_groups_and_mac_pin_guard() {
        use crate::bindings::BindTargetOption;
        use crate::ingress::IngressEndpointRow;
        use crate::model::{DaemonInfoView, MachineInfo};
        use crate::platform::HostOs;
        use crate::state::AppState;

        let mut state = AppState {
            daemon_info: Some(DaemonInfoView {
                id: "dmn_01linux".into(),
                build: "dev".into(),
                epoch: 1,
                api_min: Some(9),
                api_max: Some(9),
                cached: false,
                age_ms: 0,
            }),
            ..AppState::default()
        };
        state.machines.push(MachineInfo {
            key: "res_hostdir_fe".into(),
            source: "local".into(),
            machine: "hostdir/fe-9758".into(),
            name: "fe-9758".into(),
            provider: "hostdir".into(),
            provider_instance: "hostdir".into(),
            host: "actuallymaybe-linux".into(),
            context: None,
            platform: "linux-amd64".into(),
            observed: "running".into(),
            owner: "dmn_01linux".into(),
            owner_freshness: "current".into(),
            reachable: true,
            last_seen: "-".into(),
            generation: 1,
            can_wake: false,
            can_sleep: false,
            ticket: None,
            frontend_url: None,
            mis_url: None,
            endpoints: Vec::new(),
            emulators: Vec::new(),
            preview_capable: false,
            folder_root: Some("/home/dev/fe-9758".into()),
            folder_mode: Some("enrolled".into()),
        });
        state.ingress_endpoints = vec![
            IngressEndpointRow {
                key: "dmn_01linux/fe-9758/web".into(),
                source: "ingress".into(),
                authority: "actuallymaybe-linux".into(),
                provider_instance: "_observed".into(),
                machine: "fe-9758".into(),
                machine_generation: None,
                realm: None,
                service: "web".into(),
                port: 5173,
                protocol: "http".into(),
                host_rewrite: "preserve".into(),
                state: "running".into(),
                pinned_localhost: false,
                exposure: "local-only".into(),
                observed: true,
                incarnation: Some("boot:pid:1:2".into()),
                mux_port: Some(7480),
            },
            IngressEndpointRow {
                key: "dmn_01linux/standalone-api/api".into(),
                source: "ingress".into(),
                authority: "actuallymaybe-linux".into(),
                provider_instance: "_observed".into(),
                machine: "standalone-api".into(),
                machine_generation: None,
                realm: None,
                service: "api".into(),
                port: 8081,
                protocol: "http".into(),
                host_rewrite: "preserve".into(),
                state: "running".into(),
                pinned_localhost: false,
                exposure: "local-only".into(),
                observed: true,
                incarnation: None,
                mux_port: Some(7480),
            },
        ];

        assert_eq!(state.ingress_endpoints_for(&state.machines[0]).len(), 1);
        let groups = state.standalone_attached_groups();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].machine, "standalone-api");
        assert_eq!(groups[0].key, "attached:dmn_01linux:standalone-api");
        assert!(groups[0].local);
        assert_eq!(groups[0].endpoints.len(), 1);

        state.capabilities.os = HostOs::MacOs;
        let obs_no_inc = BindTargetOption {
            key: "k1".into(),
            machine: "fe".into(),
            service: "web".into(),
            port: 5173,
            observed: true,
            incarnation: None,
        };
        let obs_with_inc = BindTargetOption {
            incarnation: Some("boot:pid:1:2".into()),
            ..obs_no_inc.clone()
        };
        assert!(!state.can_pin_target(&obs_no_inc));
        assert!(state.can_pin_target(&obs_with_inc));
        state.capabilities.os = HostOs::Linux;
        assert!(state.can_pin_target(&obs_no_inc));
    }

    #[test]
    fn decodes_local_listeners_and_suggests_labels_without_argv_or_env() {
        let payload = serde_json::json!({
            "authority": "dmn_1",
            "listeners": [
                {
                    "port": 5173,
                    "pid": 200,
                    "process_name": "node",
                    "cwd": "/home/dev/fe-9758/",
                    "incarnation": "boot:pid:200:1",
                    "attached": true,
                    "attached_machine": "fe-9758",
                    "attached_service": "web",
                    "argv": ["node", "--secret=token"],
                    "env": {"SECRET": "should-not-be-kept"}
                },
                {
                    "port": 8080,
                    "pid": 150,
                    "process_name": "  uvicorn  ",
                    "cwd": "/srv/My_API.Service",
                    "attached": false
                },
                {
                    "port": 3000,
                    "pid": 120,
                    "process_name": "",
                    "cwd": "/",
                    "attached": false
                },
                {
                    "port": 80,
                    "pid": 10,
                    "process_name": "nginx",
                    "attached": false
                }
            ]
        });
        let items = decode_local_listeners_result(&payload);
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].port, 3000);
        assert_eq!(items[0].process_name, "unknown");
        assert!(!items[0].attached);
        assert_eq!(items[0].suggested_label(), None);

        assert_eq!(items[1].port, 8080);
        assert_eq!(items[1].process_name, "uvicorn");
        assert_eq!(
            items[1].suggested_label().as_deref(),
            Some("my-api-service")
        );

        assert_eq!(items[2].port, 5173);
        assert!(items[2].attached);
        assert_eq!(items[2].attached_machine.as_deref(), Some("fe-9758"));
        assert_eq!(items[2].attached_service.as_deref(), Some("web"));
        assert_eq!(items[2].suggested_label().as_deref(), Some("fe-9758"));

        let empty_item = LocalListenerItem {
            port: 9000,
            pid: 1,
            process_name: "app".into(),
            cwd: Some("   ".into()),
            incarnation: None,
            attached: false,
            attached_machine: None,
            attached_service: None,
        };
        assert_eq!(empty_item.suggested_label(), None);
        assert_eq!(
            LocalListenerItem {
                cwd: Some("C:\\work\\Demo App\\".into()),
                ..empty_item
            }
            .suggested_label()
            .as_deref(),
            Some("demo-app")
        );
        assert!(decode_local_listeners_result(&serde_json::json!({})).is_empty());
    }
}
