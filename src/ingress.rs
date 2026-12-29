//! Unified Ingress view models, viewer-side `*.sw.localhost` URL projection, and Intent dispatch.
//!
//! Owning daemons publish abstract `ServiceEndpoint`, `ActiveShare`, `ActiveGrant`, and
//! `ActivePersonaBinding` facts into Views without hardcoding owner-local `.localhost` URLs
//! or leaking bearer tokens. This module projects canonical viewer-local URLs matching
//! `clients/cli/pkg/cli/ingress_cmd.go`.

use std::collections::BTreeMap;

use crate::model::{MachineEndpointInfo, MachineInfo};
use crate::state::AppState;

/// Default share lifetime (1 hour) for one-click mobile Tailnet sharing.
pub(crate) const DEFAULT_SHARE_TTL_SECONDS: u64 = 3600;

/// Default dev SSO persona lifetime (4 hours).
pub(crate) const DEFAULT_PERSONA_TTL_SECONDS: u64 = 14_400;

/// Default Tailnet HTTPS share provider.
pub(crate) const DEFAULT_SHARE_PROVIDER: &str = "tailscale-serve";

/// Default `swd` local ingress mux port used when projecting fallback and Tailscale peer URLs.
pub(crate) const DEFAULT_MUX_PORT: u16 = 7480;

/// One abstract web/TCP service endpoint folded from `sw://views/endpoints`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct IngressEndpointRow {
    pub(crate) key: String,
    pub(crate) source: String,
    pub(crate) authority: String,
    pub(crate) provider_instance: String,
    pub(crate) machine: String,
    pub(crate) machine_generation: Option<String>,
    pub(crate) realm: Option<String>,
    pub(crate) service: String,
    pub(crate) port: u16,
    pub(crate) protocol: String,
    pub(crate) host_rewrite: String,
    pub(crate) state: String,
    pub(crate) pinned_localhost: bool,
    pub(crate) exposure: String,
    pub(crate) observed: bool,
    pub(crate) incarnation: Option<String>,
    pub(crate) mux_port: Option<u16>,
}

impl IngressEndpointRow {
    #[must_use]
    pub(crate) fn is_hostdir(&self) -> bool {
        self.provider_instance.eq_ignore_ascii_case("hostdir")
            || self
                .provider_instance
                .to_ascii_lowercase()
                .starts_with("hostdir-")
    }

    #[must_use]
    pub(crate) fn requires_mux_url(&self) -> bool {
        self.observed || self.is_hostdir()
    }

    #[must_use]
    pub(crate) fn effective_mux_port(&self, runtime: &IngressRuntimeInfo) -> u16 {
        runtime
            .mux_port
            .filter(|p| *p > 0)
            .or_else(|| self.mux_port.filter(|p| *p > 0))
            .unwrap_or(DEFAULT_MUX_PORT)
    }

    #[allow(dead_code, reason = "consumed by Wave 2B Machines UI")]
    #[must_use]
    pub(crate) fn pin_unavailable_reason(&self) -> Option<&'static str> {
        self.requires_mux_url().then_some(
            "Folders and attached ports use the named mux URL instead of bare localhost.",
        )
    }

    #[allow(dead_code, reason = "consumed by Wave 2B Machines UI")]
    #[must_use]
    pub(crate) fn share_unavailable_reason(&self) -> Option<&'static str> {
        self.observed.then_some(
            "Attached ports cannot be shared directly. Enrol the folder with declared routes to share over HTTPS.",
        )
    }
    #[must_use]
    pub(crate) fn is_local_owner(&self, self_daemon_id: Option<&str>) -> bool {
        if self.source.contains('/') {
            return false;
        }
        // Local daemon rows (`source: "ingress"` or `"local"`) often set `authority` to the host
        // display label (e.g. "actuallymaybe-linux") rather than the daemon ID. Only treat a
        // non-federated row as remote if its authority explicitly names a *different* daemon ID.
        if let Some(self_id) = self_daemon_id
            && !self.authority.is_empty()
            && !self.authority.eq_ignore_ascii_case("local")
            && !self.authority.eq_ignore_ascii_case(self_id)
            && self.authority.starts_with("dmn_")
        {
            return false;
        }
        true
    }

    #[must_use]
    pub(crate) fn scheme(&self) -> &'static str {
        if self.protocol.trim().eq_ignore_ascii_case("https") {
            "https"
        } else {
            "http"
        }
    }

    /// Resolves the normalized DNS peer label when this endpoint is owned by a remote peer.
    #[must_use]
    pub(crate) fn peer_label(
        &self,
        self_daemon_id: Option<&str>,
        peer_labels: &BTreeMap<String, String>,
    ) -> Option<String> {
        if self.is_local_owner(self_daemon_id) {
            return None;
        }
        let key = self.authority.trim().to_ascii_lowercase();
        if let Some(label) = peer_labels.get(&key) {
            return Some(label.clone());
        }
        if let Some((src_peer, _)) = self.source.split_once('/') {
            let src_key = src_peer.trim().to_ascii_lowercase();
            if let Some(label) = peer_labels.get(&src_key) {
                return Some(label.clone());
            }
            let sanitized = sanitize_dns_label(src_peer);
            if !sanitized.is_empty() {
                return Some(sanitized);
            }
        }
        let fallback = sanitize_dns_label(&self.authority);
        if fallback.is_empty() {
            None
        } else {
            Some(fallback)
        }
    }

    /// Projects the canonical viewer-local `*.sw.localhost` browser URL.
    #[must_use]
    pub(crate) fn projected_url(
        &self,
        self_daemon_id: Option<&str>,
        peer_labels: &BTreeMap<String, String>,
    ) -> Option<String> {
        let machine = self.machine.trim();
        if machine.is_empty() || self.port == 0 {
            return None;
        }
        if self.is_local_owner(self_daemon_id) {
            let domain = sw_localhost_domain(machine, self.realm.as_deref());
            return Some(format!("{}://{domain}:{}/", self.scheme(), self.port));
        }
        let peer = self.peer_label(self_daemon_id, peer_labels)?;
        let domain = sw_peer_localhost_domain(machine, &peer, self.realm.as_deref());
        Some(format!("{}://{domain}:{}/", self.scheme(), self.port))
    }

    /// Projects the conflict-free single-port mux URL when `mux_port` is active.
    #[must_use]
    pub(crate) fn projected_mux_url(
        &self,
        self_daemon_id: Option<&str>,
        peer_labels: &BTreeMap<String, String>,
        mux_port: Option<u16>,
    ) -> Option<String> {
        let mux_port = mux_port.filter(|p| *p > 0)?;
        let machine = self.machine.trim();
        if machine.is_empty() || self.port == 0 {
            return None;
        }
        if self.is_local_owner(self_daemon_id) {
            let service = self.service.trim();
            if service.is_empty() {
                return None;
            }
            let domain = sw_localhost_domain(machine, self.realm.as_deref());
            return Some(format!("http://{service}--{domain}:{mux_port}/"));
        }
        let peer = self.peer_label(self_daemon_id, peer_labels)?;
        let domain = sw_peer_localhost_domain(machine, &peer, self.realm.as_deref());
        let service = self.service.trim();
        if self.requires_mux_url() && !service.is_empty() {
            return Some(format!("http://{service}--{domain}:{mux_port}/"));
        }
        Some(format!("http://{}--{domain}:{mux_port}/", self.port))
    }

    /// Projects the Tailscale peer mux URL for a local endpoint when host Tailscale is running.
    ///
    /// Always uses [`DEFAULT_MUX_PORT`] (`7480`) because the owner cannot inspect a remote
    /// viewer's configured mux port.
    #[allow(dead_code, reason = "consumed by Wave 2B Machines UI")]
    #[must_use]
    pub(crate) fn tailscale_peer_mux_url(
        &self,
        self_daemon_id: Option<&str>,
        local_ts_peer: Option<&str>,
        _runtime: &IngressRuntimeInfo,
    ) -> Option<String> {
        if !self.is_local_owner(self_daemon_id) {
            return None;
        }
        let peer = sanitize_dns_label(local_ts_peer?);
        let machine = self.machine.trim();
        let service = self.service.trim();
        if peer.is_empty() || machine.is_empty() || service.is_empty() {
            return None;
        }
        let domain = sw_peer_localhost_domain(machine, &peer, self.realm.as_deref());
        Some(format!("http://{service}--{domain}:{DEFAULT_MUX_PORT}/"))
    }

    /// Selects the URL most likely to answer immediately on this host.
    ///
    /// For `hostdir` and `_observed` endpoints, always projects the named mux URL (defaulting
    /// to `:7480` even before `ingress.observe.v1` completes) so browsers never bypass `swd`
    /// or hit the viewer's own local server on the same port.
    #[must_use]
    pub(crate) fn preferred_browser_url(
        &self,
        self_daemon_id: Option<&str>,
        peer_labels: &BTreeMap<String, String>,
        runtime: &IngressRuntimeInfo,
    ) -> Option<String> {
        if self.requires_mux_url() {
            let mux_port = self.effective_mux_port(runtime);
            return self.projected_mux_url(self_daemon_id, peer_labels, Some(mux_port));
        }
        let direct = self.projected_url(self_daemon_id, peer_labels)?;
        if runtime.observed
            && runtime.serving
            && !runtime.bound_ports.contains(&self.port)
            && let Some(mux) = self.projected_mux_url(self_daemon_id, peer_labels, runtime.mux_port)
        {
            return Some(mux);
        }
        Some(direct)
    }

    /// Returns `http://localhost:<port>/` when this local endpoint holds the bare-localhost pin.
    #[must_use]
    pub(crate) fn pinned_url(&self, self_daemon_id: Option<&str>) -> Option<String> {
        if !self.pinned_localhost || !self.is_local_owner(self_daemon_id) || self.port == 0 {
            return None;
        }
        Some(format!("http://localhost:{}/", self.port))
    }
}

/// One active time-bounded HTTPS share folded from `sw://views/shares`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct IngressShareRow {
    pub(crate) key: String,
    pub(crate) share_id: String,
    pub(crate) authority: String,
    pub(crate) machine: String,
    pub(crate) machine_generation: Option<String>,
    pub(crate) service: String,
    pub(crate) port: u16,
    pub(crate) provider: String,
    pub(crate) scope: String,
    pub(crate) url: String,
    pub(crate) https_port: Option<u16>,
    pub(crate) created_at: String,
    pub(crate) expires_at: String,
    pub(crate) block_dev_paths: bool,
    pub(crate) stale: bool,
}

/// One active scoped agent browser grant folded from `sw://views/grants`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct IngressGrantRow {
    pub(crate) key: String,
    pub(crate) grant_id: String,
    pub(crate) authority: String,
    pub(crate) machine: String,
    pub(crate) machine_generation: Option<String>,
    pub(crate) service: String,
    pub(crate) port: u16,
    pub(crate) agent_principal: String,
    pub(crate) methods: Vec<String>,
    pub(crate) path_prefixes: Vec<String>,
    pub(crate) persona: Option<String>,
    pub(crate) token_sha256: String,
    pub(crate) created_at: String,
    pub(crate) expires_at: String,
    pub(crate) stale: bool,
}

/// One configured dev SSO persona from `ingress.personas.observe.v1`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct IngressPersonaSpec {
    pub(crate) name: String,
    pub(crate) sub: String,
    pub(crate) email: Option<String>,
    pub(crate) display_name: Option<String>,
    pub(crate) roles: Vec<String>,
    pub(crate) agent_allowed: bool,
}

/// One active machine dev SSO persona binding folded from `sw://views/personas`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct IngressPersonaBinding {
    pub(crate) key: String,
    pub(crate) authority: String,
    pub(crate) machine: String,
    pub(crate) machine_generation: Option<String>,
    pub(crate) persona: String,
    pub(crate) sub: String,
    pub(crate) email: Option<String>,
    pub(crate) roles: Vec<String>,
    pub(crate) acting_principal: String,
    pub(crate) created_at: String,
    pub(crate) expires_at: String,
    pub(crate) stale: bool,
}

/// Summary of the local ingress proxy observed by `ingress.observe.v1`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct IngressRuntimeInfo {
    pub(crate) observed: bool,
    pub(crate) serving: bool,
    pub(crate) bound_ports: Vec<u16>,
    pub(crate) mux_port: Option<u16>,
    pub(crate) mux_conflict: Option<String>,
    pub(crate) conflict_count: usize,
}

/// Normalizes a peer daemon ID or Tailnet node name into a safe RFC 1123 DNS label.
#[must_use]
pub(crate) fn sanitize_dns_label(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in raw.trim().chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            out.push(ch);
            prev_dash = false;
        } else if ch.is_ascii_uppercase() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !out.is_empty() && !prev_dash {
            out.push('-');
            prev_dash = true;
        }
        if out.len() >= 63 {
            break;
        }
    }
    out.trim_end_matches('-').to_owned()
}

#[must_use]
fn sw_localhost_domain(machine: &str, realm: Option<&str>) -> String {
    let machine = machine.trim();
    match realm.map(str::trim).filter(|r| !r.is_empty()) {
        Some(r) => format!("{machine}.{r}.sw.localhost"),
        None => format!("{machine}.sw.localhost"),
    }
}

#[must_use]
fn sw_peer_localhost_domain(machine: &str, peer_label: &str, realm: Option<&str>) -> String {
    let machine = machine.trim();
    let peer_label = peer_label.trim();
    match realm.map(str::trim).filter(|r| !r.is_empty()) {
        Some(r) => format!("{machine}.{peer_label}.{r}.sw.localhost"),
        None => format!("{machine}.{peer_label}.sw.localhost"),
    }
}

/// Returns `true` only when `url` is an `http://` or `https://` URL (ASCII case-insensitive)
/// with a non-empty authority (host) and no ASCII whitespace or control characters.
#[must_use]
pub(crate) fn is_http_or_https_url(url: &str) -> bool {
    let trimmed = url.trim();
    if trimmed.is_empty()
        || trimmed
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return false;
    }
    let rest = if trimmed.len() >= 8 && trimmed[..8].eq_ignore_ascii_case("https://") {
        &trimmed[8..]
    } else if trimmed.len() >= 7 && trimmed[..7].eq_ignore_ascii_case("http://") {
        &trimmed[7..]
    } else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() {
        return false;
    }
    let hostport = authority.rsplit_once('@').map_or(authority, |(_, hp)| hp);
    if hostport.is_empty() || hostport.starts_with(':') {
        return false;
    }
    if let Some(after_open) = hostport.strip_prefix('[') {
        return after_open
            .split_once(']')
            .is_some_and(|(inner, _)| !inner.is_empty());
    }
    true
}

/// Validates that `url` uses an `http://` or `https://` scheme with a non-empty authority before
/// delegating to `tx.open_url`. Records a user-visible error on `state` and returns `false` on failure.
pub(crate) fn open_validated_url(state: &mut AppState, tx: &mut rune::Tx, url: &str) -> bool {
    let trimmed = url.trim();
    if !is_http_or_https_url(trimmed) {
        state.set_error(format!(
            "Refused to open URL with unsupported scheme (only http:// and https:// are allowed): {trimmed}"
        ));
        return false;
    }
    if let Err(err) = tx.open_url(trimmed) {
        state.set_error(format!("Open URL failed: {err}"));
        return false;
    }
    true
}

/// Returns true when an endpoint access mode can be opened directly in the browser without
/// calling `POST /v1/preview/url` first.
#[must_use]
pub(crate) fn is_direct_open_access(access: &str) -> bool {
    access == "direct"
        || access.starts_with("local_cloud_ingress")
        || access.starts_with("tailnet_ingress")
}

fn source_peer_prefix(source: &str) -> Option<&str> {
    source.split_once('/').map(|(peer, _)| peer)
}

pub(crate) fn endpoint_matches_machine(
    ep: &IngressEndpointRow,
    m: &MachineInfo,
    self_id: Option<&str>,
) -> bool {
    let ep_local = ep.is_local_owner(self_id);
    let m_local = m.is_local_owner(self_id);
    if ep_local != m_local {
        return false;
    }
    if !ep_local {
        let ep_peer = source_peer_prefix(&ep.source);
        let m_peer = source_peer_prefix(&m.source);
        if let Some(p) = ep_peer {
            if !m.owner.is_empty() && !p.eq_ignore_ascii_case(&m.owner) {
                return false;
            }
            if let Some(mp) = m_peer
                && !p.eq_ignore_ascii_case(mp)
            {
                return false;
            }
        }
        let peer_ok = (!m.owner.is_empty() && ep.authority.eq_ignore_ascii_case(&m.owner))
            || ep_peer.is_some_and(|p| p.eq_ignore_ascii_case(&m.owner))
            || (ep_peer.is_some() && ep_peer == m_peer)
            || (!m.host.is_empty() && ep.authority.eq_ignore_ascii_case(&m.host));
        if !peer_ok {
            return false;
        }
    }
    if ep.machine == m.machine {
        return true;
    }
    if ep.machine != m.name {
        return false;
    }
    // Observed host ports attach to enrolled hostdir folders sharing the same bare name,
    // without shadowing cloud sandboxes or VMs.
    if ep.observed && m.is_folder() {
        return true;
    }
    // Bare machine names (e.g. "app") must also match provider_instance so a local VM endpoint
    // never shadows a cloud sandbox preview endpoint with the same bare name.
    if !ep.provider_instance.is_empty() && !m.provider_instance.is_empty() {
        return ep
            .provider_instance
            .eq_ignore_ascii_case(&m.provider_instance);
    }
    !m.preview_capable
}

fn authority_matches_machine(authority: &str, m: &MachineInfo, self_id: Option<&str>) -> bool {
    if authority.is_empty() || authority.eq_ignore_ascii_case("local") {
        return m.is_local_owner(self_id);
    }
    if !m.owner.is_empty() && authority.eq_ignore_ascii_case(&m.owner) {
        return true;
    }
    if !m.host.is_empty() && authority.eq_ignore_ascii_case(&m.host) {
        return true;
    }
    if m.is_local_owner(self_id)
        && let Some(id) = self_id
        && authority.eq_ignore_ascii_case(id)
    {
        return true;
    }
    false
}

impl AppState {
    /// Returns all Unified Ingress endpoints belonging to `m`.
    #[must_use]
    pub(crate) fn ingress_endpoints_for(&self, m: &MachineInfo) -> Vec<&IngressEndpointRow> {
        let self_id = self.self_daemon_id();
        self.ingress_endpoints
            .iter()
            .filter(|ep| endpoint_matches_machine(ep, m, self_id))
            .collect()
    }

    /// Returns the preferred one-click browser endpoint for Overview (prefers `*.sw.localhost`
    /// from the `endpoints` View, falling back to `machines` View endpoints).
    #[must_use]
    pub(crate) fn primary_open_endpoint(&self, m: &MachineInfo) -> Option<MachineEndpointInfo> {
        let self_id = self.self_daemon_id();
        for ep in self.ingress_endpoints_for(m) {
            if let Some(url) =
                ep.preferred_browser_url(self_id, &self.peer_labels, &self.ingress_runtime)
            {
                return Some(MachineEndpointInfo {
                    label: ep.service.clone(),
                    port: ep.port,
                    url,
                    access: "direct".into(),
                });
            }
        }
        m.access_endpoints(self_id).into_iter().next()
    }

    /// Returns all active HTTPS shares targeting `m`.
    #[must_use]
    pub(crate) fn ingress_shares_for(&self, m: &MachineInfo) -> Vec<&IngressShareRow> {
        let self_id = self.self_daemon_id();
        self.ingress_shares
            .iter()
            .filter(|s| {
                (s.machine == m.name || s.machine == m.machine)
                    && authority_matches_machine(&s.authority, m, self_id)
            })
            .collect()
    }

    /// Returns all active scoped agent browser grants targeting `m`.
    #[must_use]
    pub(crate) fn ingress_grants_for(&self, m: &MachineInfo) -> Vec<&IngressGrantRow> {
        let self_id = self.self_daemon_id();
        self.ingress_grants
            .iter()
            .filter(|g| {
                (g.machine == m.name || g.machine == m.machine)
                    && authority_matches_machine(&g.authority, m, self_id)
            })
            .collect()
    }

    /// Returns the active dev SSO persona binding on `m`, if any.
    #[must_use]
    pub(crate) fn active_persona_for(&self, m: &MachineInfo) -> Option<&IngressPersonaBinding> {
        let self_id = self.self_daemon_id();
        self.ingress_personas.iter().find(|b| {
            (b.machine == m.name || b.machine == m.machine)
                && authority_matches_machine(&b.authority, m, self_id)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_ep(authority: &str, source: &str) -> IngressEndpointRow {
        IngressEndpointRow {
            key: format!("{authority}/int-9709/frontend"),
            source: source.into(),
            authority: authority.into(),
            provider_instance: "local".into(),
            machine: "int-9709".into(),
            machine_generation: Some("gen_1".into()),
            realm: None,
            service: "frontend".into(),
            port: 30000,
            protocol: "http".into(),
            host_rewrite: "preserve".into(),
            state: "running".into(),
            pinned_localhost: true,
            exposure: "local-only".into(),
            observed: false,
            incarnation: None,
            mux_port: None,
        }
    }

    #[test]
    fn projects_local_and_peer_sw_localhost_and_mux_urls() {
        let mut peers = BTreeMap::new();
        peers.insert("dmn_linux".into(), "linux-dev".into());

        let local_ep = sample_ep("dmn_mac", "local");
        assert_eq!(
            local_ep.projected_url(Some("dmn_mac"), &peers).as_deref(),
            Some("http://int-9709.sw.localhost:30000/")
        );
        assert_eq!(
            local_ep
                .projected_mux_url(Some("dmn_mac"), &peers, Some(18080))
                .as_deref(),
            Some("http://frontend--int-9709.sw.localhost:18080/")
        );
        assert_eq!(
            local_ep.pinned_url(Some("dmn_mac")).as_deref(),
            Some("http://localhost:30000/")
        );

        let peer_ep = sample_ep("dmn_linux", "dmn_linux/endpoints");
        assert_eq!(
            peer_ep.projected_url(Some("dmn_mac"), &peers).as_deref(),
            Some("http://int-9709.linux-dev.sw.localhost:30000/")
        );
        assert_eq!(
            peer_ep
                .projected_mux_url(Some("dmn_mac"), &peers, Some(18080))
                .as_deref(),
            Some("http://30000--int-9709.linux-dev.sw.localhost:18080/")
        );
        assert_eq!(peer_ep.pinned_url(Some("dmn_mac")), None);

        // Live daemon rows set source="ingress" and authority=<host-label> (not daemon ID).
        let live_host_ep = sample_ep("actuallymaybe-linux", "ingress");
        assert!(live_host_ep.is_local_owner(Some("dmn_01M8Q3HAEDKPJBW74TDR9J5YK8")));
        assert_eq!(
            live_host_ep
                .projected_url(Some("dmn_01M8Q3HAEDKPJBW74TDR9J5YK8"), &peers)
                .as_deref(),
            Some("http://int-9709.sw.localhost:30000/")
        );
    }

    #[test]
    fn primary_open_endpoint_matches_owner_and_instance_without_shadowing_cloud_previews() {
        let state = AppState {
            daemon_info: Some(crate::model::DaemonInfoView {
                id: "dmn_01linux".into(),
                build: "dev".into(),
                epoch: 1,
                api_min: Some(9),
                api_max: Some(9),
                cached: false,
                age_ms: 0,
            }),
            peer_labels: BTreeMap::from([("dmn_02mac".into(), "michels-macbook-pro".into())]),
            // Local VM endpoint for bare name "app" on provider_instance="local".
            ingress_endpoints: vec![
                IngressEndpointRow {
                    key: "dmn_01linux/app/web".into(),
                    source: "ingress".into(),
                    authority: "actuallymaybe-linux".into(),
                    provider_instance: "local".into(),
                    machine: "app".into(),
                    machine_generation: None,
                    realm: None,
                    service: "web".into(),
                    port: 3000,
                    protocol: "http".into(),
                    host_rewrite: "preserve".into(),
                    state: "running".into(),
                    pinned_localhost: false,
                    exposure: "local-only".into(),
                    observed: false,
                    incarnation: None,
                    mux_port: None,
                },
                IngressEndpointRow {
                    key: "dmn_02mac/app/web".into(),
                    source: "dmn_02mac/endpoints".into(),
                    authority: "dmn_02mac".into(),
                    provider_instance: "local".into(),
                    machine: "app".into(),
                    machine_generation: None,
                    realm: None,
                    service: "web".into(),
                    port: 3001,
                    protocol: "http".into(),
                    host_rewrite: "preserve".into(),
                    state: "running".into(),
                    pinned_localhost: false,
                    exposure: "tailnet".into(),
                    observed: false,
                    incarnation: None,
                    mux_port: None,
                },
            ],
            ..AppState::default()
        };

        let boat_cloud = MachineInfo {
            key: "res_boat_app".into(),
            source: "boat-us".into(),
            machine: "boat/app".into(),
            name: "app".into(),
            provider: "boat".into(),
            provider_instance: "boat-us".into(),
            host: "cloud".into(),
            context: None,
            platform: "linux-amd64".into(),
            observed: "running".into(),
            owner: "dmn_01linux".into(),
            owner_freshness: "current".into(),
            reachable: true,
            last_seen: "-".into(),
            generation: 1,
            can_wake: false,
            can_sleep: true,
            ticket: None,
            frontend_url: None,
            mis_url: None,
            endpoints: vec![MachineEndpointInfo {
                label: "preview".into(),
                port: 3000,
                url: "https://app-3000.boat.dev".into(),
                access: "resolve".into(),
            }],
            emulators: Vec::new(),
            preview_capable: true,
            folder_root: None,
            folder_mode: None,
        };
        let mac_local = MachineInfo {
            key: "res_apple_app".into(),
            source: "dmn_02mac/local".into(),
            machine: "apple/app".into(),
            name: "app".into(),
            provider: "apple".into(),
            provider_instance: "local".into(),
            host: "mac".into(),
            context: None,
            platform: "linux-arm64".into(),
            observed: "running".into(),
            owner: "dmn_02mac".into(),
            owner_freshness: "current".into(),
            reachable: true,
            last_seen: "-".into(),
            generation: 1,
            can_wake: false,
            can_sleep: true,
            ticket: None,
            frontend_url: None,
            mis_url: None,
            endpoints: Vec::new(),
            emulators: Vec::new(),
            preview_capable: false,
            folder_root: None,
            folder_mode: None,
        };

        let boat_ep = state
            .primary_open_endpoint(&boat_cloud)
            .expect("boat preview endpoint");
        assert_eq!(boat_ep.url, "https://app-3000.boat.dev");
        assert_eq!(boat_ep.access, "resolve");

        let mac_ep = state
            .primary_open_endpoint(&mac_local)
            .expect("mac peer endpoint");
        assert_eq!(
            mac_ep.url,
            "http://app.michels-macbook-pro.sw.localhost:3001/"
        );

        assert!(is_direct_open_access("local_cloud_ingress"));
        assert!(is_direct_open_access("local_cloud_ingress_mux"));
        assert!(is_direct_open_access("tailnet_ingress"));
        assert!(is_direct_open_access("tailnet_ingress_mux"));
        assert!(!is_direct_open_access("resolve"));
        assert!(!is_direct_open_access("token_url"));

        // Contradicting ep_peer must immediately reject even if ep.authority == m.host.
        let mut wrong_peer_ep = sample_ep("mac", "dmn_03other/endpoints");
        wrong_peer_ep.machine = "app".into();
        assert!(
            !endpoint_matches_machine(&wrong_peer_ep, &mac_local, Some("dmn_01linux")),
            "endpoint from dmn_03other must never match machine owned by dmn_02mac"
        );
    }

    #[test]
    fn preferred_browser_url_falls_back_to_mux_when_direct_port_is_not_bound() {
        let peers = BTreeMap::from([("dmn_02linux".into(), "actuallymaybe-linux".into())]);
        let mut remote_ep = sample_ep("dmn_02linux", "dmn_02linux/ingress");
        remote_ep.machine = "int-9758".into();
        remote_ep.port = 30000;

        // When port 30000 is bound locally, prefer the clean direct URL.
        let bound_rt = IngressRuntimeInfo {
            observed: true,
            serving: true,
            bound_ports: vec![30000],
            mux_port: Some(7480),
            mux_conflict: None,
            conflict_count: 0,
        };
        assert_eq!(
            remote_ep
                .preferred_browser_url(Some("dmn_01mac"), &peers, &bound_rt)
                .as_deref(),
            Some("http://int-9758.actuallymaybe-linux.sw.localhost:30000/")
        );

        // When port 30000 is unbound/conflicting, fall back seamlessly to the active mux URL.
        let unbound_rt = IngressRuntimeInfo {
            observed: true,
            serving: true,
            bound_ports: Vec::new(),
            mux_port: Some(7480),
            mux_conflict: None,
            conflict_count: 0,
        };
        assert_eq!(
            remote_ep
                .preferred_browser_url(Some("dmn_01mac"), &peers, &unbound_rt)
                .as_deref(),
            Some("http://30000--int-9758.actuallymaybe-linux.sw.localhost:7480/")
        );

        // Local endpoint also falls back to its service mux URL when its direct port conflicts.
        let mut local_ep = sample_ep("dmn_01mac", "ingress");
        local_ep.machine = "int-9313".into();
        local_ep.port = 30000;
        assert_eq!(
            local_ep
                .preferred_browser_url(Some("dmn_01mac"), &peers, &unbound_rt)
                .as_deref(),
            Some("http://frontend--int-9313.sw.localhost:7480/")
        );
    }

    #[test]
    fn http_or_https_url_validation_accepts_only_valid_http_and_https_urls() {
        for valid in [
            "http://localhost:3000/",
            "https://app.example.com/path?a=1#frag",
            "  HTTPS://Example.COM:8443/  ",
            "HTTP://int-9313.sw.localhost:30000/",
            "http://[::1]:8080/",
            "https://127.0.0.1:5173",
        ] {
            assert!(is_http_or_https_url(valid), "expected valid URL: {valid:?}");
        }
        for invalid in [
            "",
            "   ",
            "http://",
            "https://",
            "http:///path",
            "https://:8080",
            "http://[]/",
            "http://user@/",
            "mailto:alice@example.com",
            "javascript:alert(1)",
            "JAVASCRIPT:alert(1)",
            "file:///etc/passwd",
            "data:text/html,<h1>hi</h1>",
            "ftp://example.com/file",
            "http://example.com/with space",
            "http://example.com/\nnewline",
            "//example.com",
            "example.com",
        ] {
            assert!(
                !is_http_or_https_url(invalid),
                "expected invalid URL: {invalid:?}"
            );
        }
    }

    #[test]
    fn hostdir_and_observed_always_project_mux_urls_and_tailscale_peer_url() {
        let peers = BTreeMap::from([("dmn_02linux".into(), "actuallymaybe-linux".into())]);
        let unobserved_rt = IngressRuntimeInfo::default();

        let mut local_obs = sample_ep("actuallymaybe-linux", "ingress");
        local_obs.provider_instance = "_observed".into();
        local_obs.machine = "fe-9758".into();
        local_obs.service = "web".into();
        local_obs.port = 5173;
        local_obs.observed = true;
        local_obs.pinned_localhost = false;
        assert_eq!(
            local_obs
                .preferred_browser_url(Some("dmn_01linux"), &peers, &unobserved_rt)
                .as_deref(),
            Some("http://web--fe-9758.sw.localhost:7480/")
        );
        assert_eq!(
            local_obs
                .tailscale_peer_mux_url(
                    Some("dmn_01linux"),
                    Some("ActuallyMaybe_Linux"),
                    &unobserved_rt
                )
                .as_deref(),
            Some("http://web--fe-9758.actuallymaybe-linux.sw.localhost:7480/")
        );
        assert!(local_obs.pin_unavailable_reason().is_some());
        assert!(local_obs.share_unavailable_reason().is_some());

        let mut remote_hostdir = sample_ep("dmn_02linux", "dmn_02linux/endpoints");
        remote_hostdir.provider_instance = "hostdir".into();
        remote_hostdir.machine = "fe-9758".into();
        remote_hostdir.service = "web".into();
        remote_hostdir.port = 5173;
        assert_eq!(
            remote_hostdir
                .preferred_browser_url(Some("dmn_01mac"), &peers, &unobserved_rt)
                .as_deref(),
            Some("http://web--fe-9758.actuallymaybe-linux.sw.localhost:7480/")
        );
        assert_eq!(
            remote_hostdir.tailscale_peer_mux_url(
                Some("dmn_01mac"),
                Some("michels-macbook-pro"),
                &unobserved_rt
            ),
            None
        );
        assert!(remote_hostdir.pin_unavailable_reason().is_some());
        assert!(remote_hostdir.share_unavailable_reason().is_none());
    }
}
