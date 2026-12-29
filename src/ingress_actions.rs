//! Unified Ingress Intent dispatch helpers on [`AppState`].

use crate::ingress::{
    DEFAULT_PERSONA_TTL_SECONDS, DEFAULT_SHARE_PROVIDER, DEFAULT_SHARE_TTL_SECONDS,
};
use crate::state::AppState;

impl AppState {
    pub(crate) fn submit_ingress_observe(&mut self, reread: bool) {
        let args = serde_json::json!({ "reread": reread }).to_string();
        self.submit_intent(
            sw_names::INGRESS_OBSERVE_V1,
            args,
            "Refresh ingress endpoints",
            None,
            None,
        );
    }

    pub(crate) fn submit_ingress_personas_observe(&mut self) {
        self.submit_intent(
            sw_names::INGRESS_PERSONAS_OBSERVE_V1,
            "{}".into(),
            "Refresh dev SSO personas",
            None,
            None,
        );
    }

    pub(crate) fn submit_ingress_pin(&mut self, machine_name: &str, port: u16, force: bool) {
        let args = serde_json::json!({
            "machine": machine_name,
            "port": port,
            "force": force,
        })
        .to_string();
        self.submit_intent(
            sw_names::INGRESS_PIN_V1,
            args,
            format!("Pin localhost:{port} → {machine_name}"),
            None,
            None,
        );
    }

    pub(crate) fn submit_ingress_unpin(&mut self, port: u16) {
        let args = serde_json::json!({ "port": port }).to_string();
        self.submit_intent(
            sw_names::INGRESS_UNPIN_V1,
            args,
            format!("Unpin localhost:{port}"),
            None,
            None,
        );
    }

    pub(crate) fn submit_ingress_share(
        &mut self,
        machine_name: &str,
        service: Option<&str>,
        port: Option<u16>,
    ) {
        let mut payload = serde_json::json!({
            "machine": machine_name,
            "provider": DEFAULT_SHARE_PROVIDER,
            "scope": "tailnet",
            "ttl_seconds": DEFAULT_SHARE_TTL_SECONDS,
            "block_dev_paths": true,
        });
        if let Some(svc) = service.map(str::trim).filter(|s| !s.is_empty()) {
            payload["service"] = serde_json::Value::String(svc.to_owned());
        }
        if let Some(p) = port.filter(|p| *p >= 1024) {
            payload["port"] = serde_json::Value::from(p);
        }
        let target_label = service
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map_or_else(
                || port.map_or_else(|| "default".into(), |p| format!(":{p}")),
                str::to_owned,
            );
        self.submit_intent(
            sw_names::INGRESS_SHARE_V1,
            payload.to_string(),
            format!("Share {machine_name}/{target_label} (Tailnet 1h)"),
            None,
            None,
        );
    }

    pub(crate) fn submit_ingress_revoke(&mut self, share_id: &str) {
        let args = serde_json::json!({ "share_id": share_id }).to_string();
        self.submit_intent(
            sw_names::INGRESS_REVOKE_V1,
            args,
            format!("Revoke share {share_id}"),
            None,
            None,
        );
    }

    pub(crate) fn submit_ingress_grant_revoke(&mut self, grant_id: &str) {
        let args = serde_json::json!({ "grant_id": grant_id }).to_string();
        self.submit_intent(
            sw_names::INGRESS_GRANT_REVOKE_V1,
            args,
            format!("Revoke agent grant {grant_id}"),
            None,
            None,
        );
    }

    pub(crate) fn submit_ingress_persona_set(&mut self, machine_name: &str, persona: &str) {
        let args = serde_json::json!({
            "machine": machine_name,
            "persona": persona,
            "ttl_seconds": DEFAULT_PERSONA_TTL_SECONDS,
        })
        .to_string();
        self.submit_intent(
            sw_names::INGRESS_PERSONA_SET_V1,
            args,
            format!("Set persona {persona} on {machine_name}"),
            None,
            None,
        );
    }

    pub(crate) fn submit_ingress_persona_clear(&mut self, machine_name: &str) {
        let args = serde_json::json!({ "machine": machine_name }).to_string();
        self.submit_intent(
            sw_names::INGRESS_PERSONA_CLEAR_V1,
            args,
            format!("Clear persona on {machine_name}"),
            None,
            None,
        );
    }
}
