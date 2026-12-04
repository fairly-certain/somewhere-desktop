//! Interactive form helpers, 1-click quick-connect presets, and Intent dispatch for Secrets.

use serde_json::Value;

use crate::secrets::{
    CAP_SECRETS_BIND, CAP_SECRETS_BINDINGS_OBSERVE, CAP_SECRETS_PROVIDER_DELETE,
    CAP_SECRETS_PROVIDER_ITEMS, CAP_SECRETS_PROVIDER_UPSERT, CAP_SECRETS_PROVIDERS_OBSERVE,
    CAP_SECRETS_TEST, CAP_SECRETS_UNBIND, SECRET_AUTH_MODES, SECRET_BINDING_KINDS, SECRET_POLICIES,
    SECRET_PROVIDER_KINDS, SecretBindingForm, SecretProviderForm, default_provider_id_for_kind,
};
use crate::state::AppState;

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
        let mut form = SecretProviderForm {
            open: true,
            ..SecretProviderForm::default()
        };
        form.id_input.text = default_provider_id_for_kind("1password").into();
        self.secrets.provider_form = form;
    }

    /// Switches provider kind in the form and updates the pre-filled ID if still a default value.
    pub(crate) fn select_secret_provider_kind(&mut self, idx: usize) {
        let old_kind = SECRET_PROVIDER_KINDS
            .get(self.secrets.provider_form.kind_idx)
            .map_or("1password", |(slug, _)| *slug);
        let new_kind = SECRET_PROVIDER_KINDS
            .get(idx)
            .map_or("1password", |(slug, _)| *slug);
        let cur = self.secrets.provider_form.id_input.text.trim();
        if cur.is_empty() || cur == default_provider_id_for_kind(old_kind) {
            self.secrets.provider_form.id_input.text =
                default_provider_id_for_kind(new_kind).into();
        }
        self.secrets.provider_form.kind_idx = idx;
    }

    pub(crate) fn open_edit_secret_provider_form(
        &mut self,
        provider: &crate::secrets::SecretProviderItem,
    ) {
        let mut form = SecretProviderForm {
            open: true,
            kind_idx: SECRET_PROVIDER_KINDS
                .iter()
                .position(|(slug, _)| *slug == provider.kind)
                .unwrap_or(0),
            auth_mode_idx: 0,
            ..SecretProviderForm::default()
        };
        form.id_input.text = provider.id.clone();
        if let Some(ref v) = provider.vault {
            if provider.kind == "env-file" {
                form.path_input.text = v.clone();
            } else {
                form.vault_input.text = v.clone();
            }
        }
        self.secrets.provider_form = form;
    }

    /// 1-click zero-typing setup for common host secret providers (1Password, Keychain, etc.).
    pub(crate) fn quick_connect_secret_provider(&mut self, kind: &str) {
        if !self.is_live() {
            self.set_error("Daemon is offline; cannot configure secret provider.");
            return;
        }
        // If an unhealthy provider of this kind already exists, reconnect it in place instead of
        // creating duplicates (`1password-2`, etc.).
        let existing_unhealthy = self
            .secrets
            .providers
            .iter()
            .find(|p| p.kind == kind && !p.is_ready())
            .map(|p| p.id.clone());
        let id = if let Some(existing_id) = existing_unhealthy {
            existing_id
        } else {
            let base_id = default_provider_id_for_kind(kind);
            let mut id = base_id.to_owned();
            if self.secrets.providers.iter().any(|p| p.id == id) {
                for n in 2..=9 {
                    let candidate = format!("{base_id}-{n}");
                    if self.secrets.providers.iter().all(|p| p.id != candidate) {
                        id = candidate;
                        break;
                    }
                }
            }
            id
        };
        let mut payload = serde_json::json!({
            "id": id,
            "kind": kind,
        });
        if kind == "1password" {
            payload["auth_mode"] = Value::String("desktop-biometric".into());
        } else if kind == "bitwarden" {
            payload["auth_mode"] = Value::String("cli-session".into());
        }
        self.secrets.provider_form.open = false;
        self.submit_intent(
            CAP_SECRETS_PROVIDER_UPSERT,
            payload.to_string(),
            format!("Connect {id}"),
            None,
            None,
        );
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
            if n.contains("tailscale") || n.contains("oauth") {
                form.user_field_input.text = "username".into();
                form.secret_field_input.text = "credential".into();
            }
        }
        if let Some(p) = provider {
            form.provider_input.text = p.to_owned();
        } else if let Some(first) = self
            .secrets
            .providers
            .iter()
            .find(|p| p.is_ready())
            .or_else(|| self.secrets.providers.first())
        {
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
        let kind = SECRET_PROVIDER_KINDS
            .get(self.secrets.provider_form.kind_idx)
            .map_or("1password", |(slug, _)| *slug);
        let id = if id.is_empty() {
            default_provider_id_for_kind(kind).to_owned()
        } else {
            id
        };
        if !valid_id(&id, 32, false) {
            self.set_error(
                "Provider name must use lowercase letters, digits, '-' or '_' (e.g. 1password, keychain).",
            );
            return;
        }
        let mut payload = serde_json::json!({
            "id": id,
            "kind": kind,
        });
        if kind == "1password" || kind == "bitwarden" {
            let mode = SECRET_AUTH_MODES
                .get(self.secrets.provider_form.auth_mode_idx)
                .map_or("desktop-biometric", |(slug, _)| *slug);
            payload["auth_mode"] = Value::String(mode.to_owned());
            let vault = self.secrets.provider_form.vault_input.text.trim();
            if !vault.is_empty() {
                payload["vault"] = Value::String(vault.to_owned());
            }
        }
        if kind == "1password" {
            let account = self.secrets.provider_form.account_input.text.trim();
            if !account.is_empty() {
                payload["account"] = Value::String(account.to_owned());
            }
        }
        if kind == "env-file" {
            let path = self.secrets.provider_form.path_input.text.trim();
            if path.is_empty() {
                self.set_error(
                    "Enter the path to your 0600 .env file (e.g. ~/.config/somewhere/dev.env).",
                );
                return;
            }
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
            format!("Browse items in {provider}"),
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
            self.set_error("Select a configured secret provider first.");
            return;
        }
        let item = self.secrets.binding_form.item_input.text.trim().to_owned();
        if item.is_empty() {
            self.set_error("Enter or browse for a vault item title.");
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
        if kind == "username_password" {
            let mut fields = serde_json::Map::new();
            let uf = self.secrets.binding_form.user_field_input.text.trim();
            let sf = self.secrets.binding_form.secret_field_input.text.trim();
            let is_tailscale = name.contains("tailscale") || name.contains("oauth");
            if !uf.is_empty() {
                fields.insert(
                    if is_tailscale {
                        "client_id".into()
                    } else {
                        "username".into()
                    },
                    Value::String(uf.to_owned()),
                );
            }
            if !sf.is_empty() {
                fields.insert(
                    if is_tailscale {
                        "client_secret".into()
                    } else {
                        "password".into()
                    },
                    Value::String(sf.to_owned()),
                );
            }
            if !fields.is_empty() {
                payload["fields"] = Value::Object(fields);
            }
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
            format!("Verify secret binding {name}"),
            None,
            None,
        );
    }
}
