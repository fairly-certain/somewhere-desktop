//! First-class secret providers and named secret bindings models, decoders, forms, and Intent dispatch.
//!
//! Desktop never reads, stores, logs, or renders raw secret material — every View and Operation
//! carries non-secret metadata only (provider health, discoverable item titles, and binding pointers).

use std::collections::BTreeMap;

use rune::TextEdit;
use serde_json::Value;
use sw_client_core::{OperationRecord, ViewPage};

use crate::state::AppState;

/// Canonical capability names re-exported from `sw-names`.
pub(crate) const CAP_SECRETS_PROVIDERS_OBSERVE: &str = sw_names::SECRETS_PROVIDERS_OBSERVE_V1;
pub(crate) const CAP_SECRETS_PROVIDER_UPSERT: &str = sw_names::SECRETS_PROVIDER_UPSERT_V1;
pub(crate) const CAP_SECRETS_PROVIDER_DELETE: &str = sw_names::SECRETS_PROVIDER_DELETE_V1;
pub(crate) const CAP_SECRETS_PROVIDER_ITEMS: &str = sw_names::SECRETS_PROVIDER_ITEMS_V1;
pub(crate) const CAP_SECRETS_BINDINGS_OBSERVE: &str = sw_names::SECRETS_BINDINGS_OBSERVE_V1;
pub(crate) const CAP_SECRETS_BIND: &str = sw_names::SECRETS_BIND_V1;
pub(crate) const CAP_SECRETS_UNBIND: &str = sw_names::SECRETS_UNBIND_V1;
pub(crate) const CAP_SECRETS_TEST: &str = sw_names::SECRETS_TEST_V1;

pub(crate) const SECRET_PROVIDER_KINDS: &[(&str, &str)] = &[
    ("1password", "1Password"),
    ("bitwarden", "Bitwarden"),
    ("keychain", "Keychain"),
    ("secret-service", "Secret Service"),
    ("env-file", "Env file"),
];

pub(crate) const SECRET_AUTH_MODES: &[(&str, &str)] = &[
    ("desktop-biometric", "Biometric"),
    ("cli-session", "CLI session"),
    ("service-account", "Service acct"),
];

pub(crate) const SECRET_BINDING_KINDS: &[(&str, &str)] = &[
    ("secret", "Secret"),
    ("otp", "OTP"),
    ("username_password", "Login"),
    ("ssh_key", "SSH key"),
    ("cert_bundle", "Cert"),
];

pub(crate) const SECRET_POLICIES: &[(&str, &str)] =
    &[("ask", "Ask"), ("allow", "Allow"), ("deny", "Deny")];

/// One configured password-manager / secret provider decoded from `secrets_providers`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SecretProviderItem {
    pub(crate) id: String,
    pub(crate) kind: String,
    pub(crate) state: String,
    pub(crate) supports_otp: bool,
    pub(crate) biometric: bool,
    pub(crate) list_items: bool,
    pub(crate) vault: Option<String>,
    pub(crate) detail: Option<String>,
    pub(crate) remediation: Option<String>,
}

impl SecretProviderItem {
    #[must_use]
    pub(crate) fn kind_label(&self) -> &str {
        SECRET_PROVIDER_KINDS
            .iter()
            .find(|(slug, _)| *slug == self.kind)
            .map_or(self.kind.as_str(), |(_, label)| *label)
    }

    #[must_use]
    pub(crate) fn is_ready(&self) -> bool {
        self.state.eq_ignore_ascii_case("ready")
    }
}

/// Non-secret metadata for one discoverable item returned by `secrets.provider.items.v1`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SecretItemMetaRow {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) vault: Option<String>,
    pub(crate) has_otp: bool,
    pub(crate) fields: Vec<String>,
}

/// Non-secret verification outcome returned by `secrets.test.v1`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SecretTestBadge {
    pub(crate) ok: bool,
    pub(crate) detail: String,
}

/// One named non-secret binding decoded from `secrets_bindings`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SecretBindingItem {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) provider: String,
    pub(crate) item: String,
    pub(crate) field: Option<String>,
    pub(crate) kind: String,
    pub(crate) policy: String,
    pub(crate) tags: Vec<String>,
}

impl SecretBindingItem {
    #[must_use]
    pub(crate) fn kind_label(&self) -> &str {
        SECRET_BINDING_KINDS
            .iter()
            .find(|(slug, _)| *slug == self.kind)
            .map_or(self.kind.as_str(), |(_, label)| *label)
    }
}

/// Interactive form state for adding or updating a secret provider.
#[derive(Debug, Clone, Default)]
pub(crate) struct SecretProviderForm {
    pub(crate) open: bool,
    pub(crate) kind_idx: usize,
    pub(crate) auth_mode_idx: usize,
    pub(crate) id_input: TextEdit,
    pub(crate) vault_input: TextEdit,
    pub(crate) account_input: TextEdit,
    pub(crate) path_input: TextEdit,
}

/// Interactive form state for creating or updating a named secret binding.
#[derive(Debug, Clone, Default)]
pub(crate) struct SecretBindingForm {
    pub(crate) open: bool,
    pub(crate) kind_idx: usize,
    pub(crate) policy_idx: usize,
    pub(crate) name_input: TextEdit,
    pub(crate) provider_input: TextEdit,
    pub(crate) item_input: TextEdit,
    pub(crate) field_input: TextEdit,
    pub(crate) vault_input: TextEdit,
}

/// Metadata-only item discovery drawer for a configured secret provider.
#[derive(Debug, Clone, Default)]
pub(crate) struct SecretItemsDiscovery {
    pub(crate) open: bool,
    pub(crate) provider: String,
    pub(crate) query_input: TextEdit,
    pub(crate) loading: bool,
    pub(crate) items: Vec<SecretItemMetaRow>,
}

/// All secrets UI state bundled cleanly on `AppState`.
#[derive(Debug, Clone, Default)]
pub(crate) struct SecretsState {
    pub(crate) providers: Vec<SecretProviderItem>,
    pub(crate) bindings: Vec<SecretBindingItem>,
    pub(crate) test_results: BTreeMap<String, SecretTestBadge>,
    pub(crate) provider_form: SecretProviderForm,
    pub(crate) binding_form: SecretBindingForm,
    pub(crate) discovery: SecretItemsDiscovery,
}

/// Decoded updates from completed `secrets.*` Operations.
#[derive(Debug, Default)]
pub(crate) struct SecretsOperationUpdate {
    pub(crate) providers: Option<Vec<SecretProviderItem>>,
    pub(crate) bindings: Option<Vec<SecretBindingItem>>,
    pub(crate) discovered_items: Option<(String, Vec<SecretItemMetaRow>)>,
    pub(crate) test_result: Option<(String, SecretTestBadge)>,
}

fn str_field(v: &Value, key: &str) -> Option<String> {
    v.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn str_vec_field(v: &Value, key: &str) -> Vec<String> {
    v.get(key)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| item.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

fn decode_provider_object(v: &Value) -> Option<SecretProviderItem> {
    let id = str_field(v, "id")?;
    let caps = v.get("capabilities").unwrap_or(&Value::Null);
    Some(SecretProviderItem {
        id,
        kind: str_field(v, "kind").unwrap_or_else(|| "1password".into()),
        state: str_field(v, "state").unwrap_or_else(|| "error".into()),
        supports_otp: caps
            .get("supports_otp")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        biometric: caps
            .get("biometric")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        list_items: caps
            .get("list_items")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        vault: str_field(v, "vault"),
        detail: str_field(v, "detail"),
        remediation: str_field(v, "remediation"),
    })
}

fn decode_binding_object(v: &Value) -> Option<SecretBindingItem> {
    let name = str_field(v, "name")?;
    Some(SecretBindingItem {
        id: str_field(v, "id").unwrap_or_else(|| name.clone()),
        name,
        provider: str_field(v, "provider").unwrap_or_default(),
        item: str_field(v, "item").unwrap_or_default(),
        field: str_field(v, "field"),
        kind: str_field(v, "kind").unwrap_or_else(|| "secret".into()),
        policy: str_field(v, "policy").unwrap_or_else(|| "ask".into()),
        tags: str_vec_field(v, "tags"),
    })
}

fn decode_item_meta(v: &Value) -> Option<SecretItemMetaRow> {
    let title = str_field(v, "title")?;
    Some(SecretItemMetaRow {
        id: str_field(v, "id").unwrap_or_else(|| title.clone()),
        title,
        vault: str_field(v, "vault"),
        has_otp: v.get("has_otp").and_then(Value::as_bool).unwrap_or(false),
        fields: str_vec_field(v, "fields"),
    })
}

/// Decodes a `secrets_providers` View page.
#[must_use]
pub(crate) fn decode_secret_providers(page: &ViewPage) -> Vec<SecretProviderItem> {
    let Ok(root) = serde_json::from_str::<Value>(&page.body) else {
        return Vec::new();
    };
    let Some(rows) = root.get("rows").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out: Vec<_> = rows
        .iter()
        .filter_map(|row| row.get("current").and_then(decode_provider_object))
        .collect();
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

/// Decodes a `secrets_bindings` View page.
#[must_use]
pub(crate) fn decode_secret_bindings(page: &ViewPage) -> Vec<SecretBindingItem> {
    let Ok(root) = serde_json::from_str::<Value>(&page.body) else {
        return Vec::new();
    };
    let Some(rows) = root.get("rows").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out: Vec<_> = rows
        .iter()
        .filter_map(|row| row.get("current").and_then(decode_binding_object))
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// Decodes results from completed `secrets.*` Operations.
#[must_use]
pub(crate) fn decode_secrets_operation(op: &OperationRecord) -> SecretsOperationUpdate {
    let mut update = SecretsOperationUpdate::default();
    let Some(cap) = op.capability.as_deref() else {
        return update;
    };
    let Ok(val) = serde_json::from_str::<Value>(&op.body) else {
        return update;
    };
    let Some(res) = val.get("result") else {
        return update;
    };
    match cap {
        CAP_SECRETS_PROVIDERS_OBSERVE
        | CAP_SECRETS_PROVIDER_UPSERT
        | CAP_SECRETS_PROVIDER_DELETE => {
            if let Some(arr) = res.get("providers").and_then(Value::as_array) {
                let mut list: Vec<_> = arr.iter().filter_map(decode_provider_object).collect();
                list.sort_by(|a, b| a.id.cmp(&b.id));
                update.providers = Some(list);
            }
        }
        CAP_SECRETS_BINDINGS_OBSERVE | CAP_SECRETS_BIND | CAP_SECRETS_UNBIND => {
            if let Some(arr) = res.get("bindings").and_then(Value::as_array) {
                let mut list: Vec<_> = arr.iter().filter_map(decode_binding_object).collect();
                list.sort_by(|a, b| a.name.cmp(&b.name));
                update.bindings = Some(list);
            }
        }
        CAP_SECRETS_PROVIDER_ITEMS => {
            if let Some(provider) = str_field(res, "provider")
                && let Some(arr) = res.get("items").and_then(Value::as_array)
            {
                let items = arr.iter().filter_map(decode_item_meta).collect();
                update.discovered_items = Some((provider, items));
            }
        }
        CAP_SECRETS_TEST => {
            if let Some(name) = str_field(res, "name") {
                let ok = res.get("ok").and_then(Value::as_bool).unwrap_or(false);
                let kind = str_field(res, "kind").unwrap_or_else(|| "secret".into());
                let detail = match res.get("ttl_seconds").and_then(Value::as_u64) {
                    Some(ttl) if ok => format!("Verified ({kind}, TTL {ttl}s)"),
                    _ if ok => format!("Verified ({kind})"),
                    _ => format!("Empty ({kind})"),
                };
                update.test_result = Some((name, SecretTestBadge { ok, detail }));
            }
        }
        _ => {}
    }
    update
}

fn binding_kind_index(kind: &str) -> usize {
    SECRET_BINDING_KINDS
        .iter()
        .position(|(slug, _)| *slug == kind)
        .unwrap_or(0)
}

fn valid_id(raw: &str, max_len: usize, allow_dot: bool) -> bool {
    !raw.is_empty()
        && raw.len() <= max_len
        && !raw.starts_with('-')
        && raw.bytes().all(|b| {
            b.is_ascii_lowercase()
                || b.is_ascii_digit()
                || b == b'-'
                || b == b'_'
                || (allow_dot && b == b'.')
        })
}

impl AppState {
    pub(crate) fn open_secret_provider_form(&mut self) {
        self.secrets.provider_form = SecretProviderForm {
            open: true,
            ..SecretProviderForm::default()
        };
    }

    pub(crate) fn open_secret_binding_form(
        &mut self,
        name: Option<&str>,
        provider: Option<&str>,
        item: Option<&str>,
        kind: Option<&str>,
        vault: Option<&str>,
    ) {
        let mut form = SecretBindingForm {
            open: true,
            kind_idx: kind.map_or(0, binding_kind_index),
            policy_idx: 0, // "ask" by default
            ..SecretBindingForm::default()
        };
        if let Some(n) = name {
            form.name_input.text = n.to_owned();
        }
        if let Some(p) = provider {
            form.provider_input.text = p.to_owned();
        } else if let Some(first) = self.secrets.providers.first() {
            form.provider_input.text = first.id.clone();
        }
        if let Some(it) = item {
            form.item_input.text = it.to_owned();
        }
        if let Some(v) = vault {
            form.vault_input.text = v.to_owned();
        }
        self.secrets.binding_form = form;
    }

    pub(crate) fn submit_secrets_observe(&mut self) {
        self.submit_intent(
            CAP_SECRETS_PROVIDERS_OBSERVE,
            "{}".into(),
            "Refresh secret providers",
            None,
            None,
        );
        self.submit_intent(
            CAP_SECRETS_BINDINGS_OBSERVE,
            "{}".into(),
            "Refresh secret bindings",
            None,
            None,
        );
    }

    pub(crate) fn submit_secret_provider_upsert(&mut self) {
        if !self.is_live() {
            self.set_error("Daemon is offline; cannot configure secret provider.");
            return;
        }
        let id = self
            .secrets
            .provider_form
            .id_input
            .text
            .trim()
            .to_ascii_lowercase();
        if !valid_id(&id, 32, false) {
            self.set_error(
                "Provider ID must use 1–32 lowercase letters, digits, '-' or '_' (e.g. work-op).",
            );
            return;
        }
        let kind = SECRET_PROVIDER_KINDS
            .get(self.secrets.provider_form.kind_idx)
            .map_or("1password", |(slug, _)| *slug);
        let mut payload = serde_json::json!({
            "id": id,
            "kind": kind,
        });
        if kind == "1password" || kind == "bitwarden" {
            let mode = SECRET_AUTH_MODES
                .get(self.secrets.provider_form.auth_mode_idx)
                .map_or("desktop-biometric", |(slug, _)| *slug);
            payload["auth_mode"] = Value::String(mode.to_owned());
        }
        let vault = self.secrets.provider_form.vault_input.text.trim();
        if !vault.is_empty() {
            payload["vault"] = Value::String(vault.to_owned());
        }
        let account = self.secrets.provider_form.account_input.text.trim();
        if !account.is_empty() {
            payload["account"] = Value::String(account.to_owned());
        }
        let path = self.secrets.provider_form.path_input.text.trim();
        if !path.is_empty() {
            payload["path"] = Value::String(path.to_owned());
        }
        self.secrets.provider_form.open = false;
        self.submit_intent(
            CAP_SECRETS_PROVIDER_UPSERT,
            payload.to_string(),
            format!("Save secret provider {id} ({kind})"),
            None,
            None,
        );
    }

    pub(crate) fn submit_secret_provider_delete(&mut self, id: &str) {
        let args = serde_json::json!({ "id": id }).to_string();
        self.submit_intent(
            CAP_SECRETS_PROVIDER_DELETE,
            args,
            format!("Remove secret provider {id}"),
            None,
            None,
        );
    }

    pub(crate) fn submit_secret_provider_items(&mut self, provider: &str) {
        if !self.is_live() {
            self.set_error("Daemon is offline; cannot discover provider items.");
            return;
        }
        let query = self.secrets.discovery.query_input.text.trim().to_owned();
        let mut payload = serde_json::json!({ "provider": provider });
        if !query.is_empty() {
            payload["query"] = Value::String(query);
        }
        self.secrets.discovery.open = true;
        self.secrets.discovery.provider = provider.to_owned();
        self.secrets.discovery.loading = self.backend.is_some();
        self.submit_intent(
            CAP_SECRETS_PROVIDER_ITEMS,
            payload.to_string(),
            format!("Discover items in {provider}"),
            None,
            None,
        );
    }

    pub(crate) fn submit_secret_bind(&mut self) {
        if !self.is_live() {
            self.set_error("Daemon is offline; cannot bind secret.");
            return;
        }
        let name = self
            .secrets
            .binding_form
            .name_input
            .text
            .trim()
            .to_ascii_lowercase();
        if !valid_id(&name, 64, true) {
            self.set_error(
                "Binding name must use lowercase letters, digits, '-', '_' or '.' (e.g. work-vpn-otp).",
            );
            return;
        }
        let provider = self
            .secrets
            .binding_form
            .provider_input
            .text
            .trim()
            .to_owned();
        if provider.is_empty() {
            self.set_error("Select or enter a configured secret provider ID.");
            return;
        }
        let item = self.secrets.binding_form.item_input.text.trim().to_owned();
        if item.is_empty() {
            self.set_error("Enter the password-manager item title or ID.");
            return;
        }
        let kind = SECRET_BINDING_KINDS
            .get(self.secrets.binding_form.kind_idx)
            .map_or("secret", |(slug, _)| *slug);
        let policy = SECRET_POLICIES
            .get(self.secrets.binding_form.policy_idx)
            .map_or("ask", |(slug, _)| *slug);
        let mut payload = serde_json::json!({
            "name": name,
            "provider": provider,
            "item": item,
            "kind": kind,
            "policy": policy,
        });
        let field = self.secrets.binding_form.field_input.text.trim();
        if !field.is_empty() {
            payload["field"] = Value::String(field.to_owned());
        }
        let vault = self.secrets.binding_form.vault_input.text.trim();
        if !vault.is_empty() {
            payload["vault"] = Value::String(vault.to_owned());
        }
        self.secrets.binding_form.open = false;
        self.submit_intent(
            CAP_SECRETS_BIND,
            payload.to_string(),
            format!("Bind secret {name}"),
            None,
            None,
        );
    }

    pub(crate) fn submit_secret_unbind(&mut self, name: &str) {
        let args = serde_json::json!({ "name": name }).to_string();
        self.secrets.test_results.remove(name);
        self.submit_intent(
            CAP_SECRETS_UNBIND,
            args,
            format!("Unbind secret {name}"),
            None,
            None,
        );
    }

    pub(crate) fn submit_secret_test(&mut self, name: &str) {
        let args = serde_json::json!({ "name": name }).to_string();
        self.submit_intent(
            CAP_SECRETS_TEST,
            args,
            format!("Test secret binding {name}"),
            None,
            None,
        );
    }
}

/// Deterministic org-neutral fixture state for headless scenes and interaction tests.
#[must_use]
pub(crate) fn sample_secrets_state() -> SecretsState {
    let mut test_results = BTreeMap::new();
    test_results.insert(
        "work-vpn-otp".into(),
        SecretTestBadge {
            ok: true,
            detail: "Verified (otp, TTL 24s)".into(),
        },
    );
    SecretsState {
        providers: vec![
            SecretProviderItem {
                id: "work-op".into(),
                kind: "1password".into(),
                state: "ready".into(),
                supports_otp: true,
                biometric: true,
                list_items: true,
                vault: Some("Engineering".into()),
                detail: Some("1Password desktop biometric session active".into()),
                remediation: None,
            },
            SecretProviderItem {
                id: "local-keychain".into(),
                kind: "keychain".into(),
                state: "ready".into(),
                supports_otp: false,
                biometric: true,
                list_items: false,
                vault: None,
                detail: Some("OS keychain accessible".into()),
                remediation: None,
            },
        ],
        bindings: vec![
            SecretBindingItem {
                id: "work-vpn-otp".into(),
                name: "work-vpn-otp".into(),
                provider: "work-op".into(),
                item: "Corp OpenVPN".into(),
                field: None,
                kind: "otp".into(),
                policy: "ask".into(),
                tags: vec!["vpn".into()],
            },
            SecretBindingItem {
                id: "tailscale-dns-oauth".into(),
                name: "tailscale-dns-oauth".into(),
                provider: "work-op".into(),
                item: "Tailscale DNS OAuth".into(),
                field: None,
                kind: "username_password".into(),
                policy: "ask".into(),
                tags: vec!["tailscale".into()],
            },
        ],
        test_results,
        ..SecretsState::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_secret_providers_and_bindings_views() {
        let providers_page = ViewPage {
            name: "secrets_providers".into(),
            body: serde_json::json!({
                "rows": [
                    {
                        "key": "work-op",
                        "current": {
                            "id": "work-op",
                            "kind": "1password",
                            "state": "ready",
                            "vault": "Work",
                            "capabilities": {
                                "read": true,
                                "supports_otp": true,
                                "biometric": true,
                                "list_items": true
                            }
                        }
                    }
                ]
            })
            .to_string(),
            cursor: None,
            fold: None,
            continuation: None,
            cached: false,
            age_ms: 0,
        };
        let providers = decode_secret_providers(&providers_page);
        assert_eq!(providers.len(), 1);
        assert_eq!(providers[0].id, "work-op");
        assert!(providers[0].is_ready());
        assert!(providers[0].supports_otp);
        assert!(providers[0].list_items);

        let bindings_page = ViewPage {
            name: "secrets_bindings".into(),
            body: serde_json::json!({
                "rows": [
                    {
                        "key": "work-vpn-otp",
                        "current": {
                            "id": "work-vpn-otp",
                            "name": "work-vpn-otp",
                            "provider": "work-op",
                            "item": "Corp VPN",
                            "kind": "otp",
                            "policy": "ask"
                        }
                    }
                ]
            })
            .to_string(),
            cursor: None,
            fold: None,
            continuation: None,
            cached: false,
            age_ms: 0,
        };
        let bindings = decode_secret_bindings(&bindings_page);
        assert_eq!(bindings.len(), 1);
        assert_eq!(bindings[0].name, "work-vpn-otp");
        assert_eq!(bindings[0].kind, "otp");
        assert_eq!(bindings[0].policy, "ask");
    }
}
