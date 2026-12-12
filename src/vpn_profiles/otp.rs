use rune::TextEdit;

use super::mfa_index;
use crate::state::AppState;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OtpSource {
    Desktop,
    Service,
}

impl OtpSource {
    pub(crate) fn provider(self) -> &'static str {
        match self {
            Self::Desktop => "vpn-1password",
            Self::Service => "vpn-1password-service",
        }
    }

    pub(crate) fn auth(self) -> &'static str {
        match self {
            Self::Desktop => "desktop-biometric",
            Self::Service => "service-account",
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct VpnOtpGuide {
    pub(crate) source: OtpSource,
    pub(crate) binding: Option<String>,
}

impl AppState {
    pub(crate) fn select_vpn_code_source(&mut self, source: Option<OtpSource>) {
        let form = &mut self.vpn_profile_form;
        form.otp_binding_input.text.clear();
        form.otp_vault = TextEdit::default();
        form.otp_item = TextEdit::default();
        form.otp_guide = source.map(|source| VpnOtpGuide {
            source,
            binding: None,
        });
        if source.is_some() && form.mfa_idx == mfa_index("none") {
            form.mfa_idx = mfa_index("auto");
        }
    }

    pub(crate) fn link_vpn_otp(&mut self) {
        use crate::secrets::{CAP_SECRETS_BIND, CAP_SECRETS_PROVIDER_UPSERT};
        let form = &self.vpn_profile_form;
        let Some(guide) = &form.otp_guide else { return };
        let provider = guide.source.provider();
        let Some(p) = self.secrets.providers.iter().find(|p| p.id == provider) else {
            self.submit_intent(
                CAP_SECRETS_PROVIDER_UPSERT,
                serde_json::json!({
                    "id":provider,"kind":"1password","auth_mode":guide.source.auth()
                })
                .to_string(),
                "Connect 1Password",
                None,
                None,
            );
            return;
        };
        if p.kind != "1password" || !p.is_ready() {
            self.set_error("Check the 1Password provider in Secrets.");
            return;
        }
        let profile = form
            .editing_id
            .as_deref()
            .unwrap_or(&form.id_input.text)
            .trim()
            .to_ascii_lowercase();
        let item = form.otp_item.text.trim();
        let vault = form.otp_vault.text.trim();
        if profile.is_empty()
            || profile.len() > 32
            || profile.starts_with('-')
            || !profile
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            || item.is_empty()
            || vault.is_empty()
        {
            self.set_error("Enter the VPN profile name, vault and login item first.");
            return;
        }
        let base = format!("{profile}-otp");
        let mut name = base.clone();
        let mut n = 2;
        while self.secrets.bindings.iter().any(|b| b.name == name) {
            name = format!("{base}-{n}");
            n += 1;
        }
        let payload = serde_json::json!({"name":name,"provider":provider,"item":item,"vault":vault,"kind":"otp","policy":"allow"});
        self.secrets.test_results.remove(&name);
        if let Some(guide) = &mut self.vpn_profile_form.otp_guide {
            guide.binding = Some(name.clone());
        }
        self.submit_intent(
            CAP_SECRETS_BIND,
            payload.to_string(),
            format!("Link {name}"),
            None,
            None,
        );
    }

    pub(crate) fn vpn_otp_ready(&self) -> bool {
        let Some(guide) = &self.vpn_profile_form.otp_guide else {
            return true;
        };
        if !self
            .secrets
            .providers
            .iter()
            .any(|p| p.id == guide.source.provider() && p.kind == "1password" && p.is_ready())
        {
            return false;
        }
        guide.binding.as_ref().is_some_and(|name| {
            self.secrets.bindings.iter().any(|b| {
                b.name == *name
                    && b.kind == "otp"
                    && b.provider == guide.source.provider()
                    && b.item == self.vpn_profile_form.otp_item.text.trim()
                    && b.policy == "allow"
            }) && self.secrets.test_results.get(name).is_some_and(|r| r.ok)
        })
    }
}
