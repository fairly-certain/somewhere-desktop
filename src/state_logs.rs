//! Log streaming, preview URL resolution, readiness refresh, and Tailscale re-auth actions on `AppState`.

use crate::backend::BackendCommand;
use crate::model::ResolvedPreview;
use crate::state::AppState;

impl AppState {
    #[must_use]
    pub(crate) fn cached_age_ms(&self) -> u64 {
        let elapsed_age = |base: u64, observed_at: Option<std::time::Instant>| -> u64 {
            if !self.is_live()
                && let Some(t) = observed_at
            {
                base.saturating_add(t.elapsed().as_millis() as u64)
            } else {
                base
            }
        };
        let machines = elapsed_age(self.machines_age_ms, self.machines_age_observed_at);
        let vpn = elapsed_age(self.vpn_age_ms, self.vpn_age_observed_at);
        let daemon = elapsed_age(
            self.daemon_info.as_ref().map_or(0, |d| d.age_ms),
            self.daemon_age_observed_at,
        );
        machines.max(vpn).max(daemon)
    }

    #[must_use]
    pub(crate) fn has_cached_age_observation(&self) -> bool {
        self.machines_age_observed_at.is_some()
            || self.vpn_age_observed_at.is_some()
            || self.daemon_age_observed_at.is_some()
    }

    pub(crate) fn start_logs(&mut self, machine_key: String, machine: String, follow: bool) {
        if !self.is_live() {
            self.set_error("Daemon is offline; live log streaming unavailable.");
            return;
        }
        if let Some(m) = self
            .machines
            .iter()
            .find(|row| row.unique_key() == machine_key)
            .cloned()
            && self.machine_ambiguous_for_local_intent(&m)
        {
            self.set_error(self.ambiguous_remote_machine_notice(&m));
            return;
        }
        let components: Vec<String> = self
            .log_components_input
            .text
            .split(',')
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect();
        let filter = {
            let trimmed = self.log_filter_input.text.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_owned())
            }
        };
        if let Some(backend) = &self.backend {
            backend.send(BackendCommand::StartLogs {
                machine_key,
                machine,
                components,
                filter,
                follow,
            });
        } else {
            self.logs.machine = Some(machine_key);
            self.logs.active = true;
            self.logs.follow = follow;
            self.logs.status_note = "Streaming live output".into();
        }
    }

    pub(crate) fn stop_logs(&mut self) {
        if let Some(backend) = &self.backend {
            backend.send(BackendCommand::StopLogs);
        }
        self.logs.active = false;
        self.logs.status_note = "Stopped".into();
    }

    pub(crate) fn clear_logs(&mut self) {
        self.logs.clear_lines();
    }

    pub(crate) fn refresh_all(&mut self) {
        if let Some(backend) = &self.backend {
            self.refreshing = true;
            backend.send(BackendCommand::ProbeAndRefresh);
            self.set_toast("Refreshing…");
        } else {
            self.set_toast("Views refreshed");
        }
    }

    pub(crate) fn refresh_readiness(&mut self, subject: &str, instance: Option<String>) {
        if let Some(backend) = &self.backend {
            backend.send(BackendCommand::RefreshReadiness {
                subject: subject.to_owned(),
                instance,
            });
        }
    }

    /// Resolves a machine's server-side preview URL (`POST /v1/preview/url`) off the UI thread.
    pub(crate) fn resolve_preview_url(
        &mut self,
        machine_key: String,
        machine: String,
        port: u16,
        instance: Option<String>,
        open_in_browser: bool,
    ) {
        if !self.is_live() {
            self.set_error("Daemon is offline; cannot open port.");
            return;
        }
        if let Some(m) = self
            .machines
            .iter()
            .find(|row| row.unique_key() == machine_key)
            .cloned()
            && self.machine_ambiguous_for_local_intent(&m)
        {
            self.set_error(self.ambiguous_remote_machine_notice(&m));
            return;
        }
        if let Some(backend) = &self.backend {
            backend.send(BackendCommand::ResolvePreviewUrl {
                machine_key,
                machine: machine.clone(),
                port,
                instance,
                open_in_browser,
            });
            self.set_toast(format!("Opening {machine} :{port}…"));
        } else {
            let clean = format!("https://{}-{port}.boat.dev", machine.replace('/', "-"));
            self.resolved_preview = Some(ResolvedPreview {
                machine_key,
                machine,
                instance,
                port,
                url: clean.clone(),
                access: "token_url".into(),
            });
            self.set_toast(format!("Opened {clean}"));
        }
    }

    /// Triggers Tailscale LocalAPI `login-interactive` through `swd` (`POST /v1/host/tailscale/reauth`).
    pub(crate) fn reauth_tailscale(&mut self) {
        if !self.is_live() {
            self.set_error("Daemon is offline; cannot start Tailscale re-authentication.");
            return;
        }
        if self.tailscale_reauth_busy {
            return;
        }
        self.tailscale_reauth_busy = true;
        if let Some(backend) = &self.backend {
            backend.send(BackendCommand::ReauthTailscale);
            self.set_toast("Starting Tailscale re-authentication…");
        } else {
            self.tailscale_reauth_busy = false;
            self.set_toast("Tailscale re-authentication requested");
        }
    }

    /// Starts the local macOS Apple container service (`container system start`) off the UI thread.
    pub(crate) fn start_apple_container(&mut self, instance: Option<String>) {
        if !self.is_live() || self.apple_container_start_busy {
            return;
        }
        self.apple_container_start_busy = true;
        if let Some(backend) = &self.backend {
            if backend.send(BackendCommand::StartAppleContainer { instance }) {
                self.set_toast("Starting Apple container service…");
            } else {
                self.apple_container_start_busy = false;
                self.set_error(
                    "Could not reach background worker to start Apple container service.",
                );
            }
        } else {
            self.apple_container_start_busy = false;
            self.set_toast("Apple container service start requested");
        }
    }

    /// Refreshes provider, machine, issue, and readiness views after a transient provider issue.
    pub(crate) fn refresh_provider_health(&mut self, instance: Option<String>) {
        if !self.is_live() || self.refreshing {
            return;
        }
        self.refreshing = true;
        if let Some(backend) = &self.backend {
            if backend.send(BackendCommand::RefreshProviderHealth { instance }) {
                self.set_toast("Refreshing providers…");
            } else {
                self.refreshing = false;
                self.set_error("Could not reach background worker to refresh provider health.");
            }
        } else {
            self.refreshing = false;
            self.set_toast("Providers refreshed");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::BackendHandle;
    use crate::model::DaemonStatus;

    #[test]
    fn dropped_backend_resets_busy_flags_and_sets_error() {
        let (backend, rx) = BackendHandle::test_channel();
        drop(rx);

        let mut state = AppState {
            daemon_status: DaemonStatus::Connected,
            backend: Some(backend),
            ..AppState::default()
        };

        state.start_apple_container(Some("apple".into()));
        assert!(!state.apple_container_start_busy);
        assert_eq!(
            state.last_error.as_deref(),
            Some("Could not reach background worker to start Apple container service.")
        );

        state.last_error = None;
        state.refresh_provider_health(Some("modal".into()));
        assert!(!state.refreshing);
        assert_eq!(
            state.last_error.as_deref(),
            Some("Could not reach background worker to refresh provider health.")
        );
    }
}
