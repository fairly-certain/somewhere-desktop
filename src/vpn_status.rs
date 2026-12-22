//! What to tell a person about each VPN and about sharing: one line for where it stands, the steps of
//! a connection in progress, and at most one thing to do next.

use std::collections::BTreeSet;
use std::path::Path;

use crate::platform::HostOs;
use crate::state::AppState;
use crate::vpn_profiles::{VpnLogLine, VpnProfileItem};

/// Whether the VPN screen itself shows `capability` running and how it ended, so a passing toast
/// would only repeat it.
#[must_use]
pub(crate) fn shows_its_own_progress(capability: &str) -> bool {
    [
        sw_names::VPN_PROFILE_CONNECT_V1,
        sw_names::VPN_PROFILE_DISCONNECT_V1,
        crate::vpn_profiles::CAP_VPN_PROFILE_LOG,
        crate::vpn_gateway::CAP_VPN_GATEWAY_RECONCILE,
    ]
    .contains(&capability)
}

/// What the VPN screen holds beyond the daemon's own report: what was just asked for, and what is open.
#[derive(Debug, Clone, Default)]
pub(crate) struct VpnScreen {
    /// The VPN whose connection was asked for and has not yet settled.
    pub(crate) connecting: Option<String>,
    /// Why the last connection failed, for failures the VPN itself never got to report.
    pub(crate) failure: Option<(String, String)>,
    /// The sharing placement asked for and not yet in effect.
    pub(crate) sharing_pending: Option<String>,
    /// VPNs whose details are open.
    pub(crate) details_open: BTreeSet<String>,
    /// The connection log on screen: its VPN and its lines, or `None` while they load.
    pub(crate) log: Option<(String, Option<Vec<VpnLogLine>>)>,
}

/// How a status reads at a glance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tone {
    Off,
    Working,
    Good,
    Attention,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StepState {
    Done,
    Now,
    Later,
}

/// Where one VPN stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct VpnStatus {
    pub(crate) tone: Tone,
    pub(crate) title: String,
    pub(crate) detail: Option<String>,
    /// What to do about a problem, in a sentence.
    pub(crate) next: Option<String>,
    /// The steps of a connection in progress; empty otherwise.
    pub(crate) steps: Vec<(&'static str, StepState)>,
}

const STEPS: [&str; 4] = [
    "Sign-in details",
    "Reach the server",
    "Sign in",
    "Set up this computer",
];

/// The step a phase belongs to and what is happening in it.
fn step_of(prof: &VpnProfileItem) -> (usize, String) {
    let server = prof
        .remote
        .as_deref()
        .map_or("the VPN server", |r| r.rsplit_once(':').map_or(r, |x| x.0));
    if prof.is_connected() {
        return (3, "Connected. Sending work sites through the VPN…".into());
    }
    match prof.phase.as_deref().unwrap_or_default() {
        "getting_password" => (0, "Getting your password from the password manager…".into()),
        "getting_code" => (
            0,
            "Getting the one-time code from 1Password. Unlock it if it asks.".into(),
        ),
        "waiting_for_new_code" => (
            0,
            "The last code was already used. Waiting for the next one, up to 30 seconds…".into(),
        ),
        "resolving" => (1, format!("Looking up {server}…")),
        "contacting" => (1, format!("Waiting for {server} to answer…")),
        "authenticating" => (2, "Signing in…".into()),
        "configuring" => (2, "Signed in. Getting settings from the server…".into()),
        "setting_up" => (3, "Setting up the network connection…".into()),
        "reconnecting" => (
            1,
            format!("The connection dropped. Reaching {server} again…"),
        ),
        _ => (0, "Starting…".into()),
    }
}

fn steps_at(current: usize) -> Vec<(&'static str, StepState)> {
    STEPS
        .iter()
        .enumerate()
        .map(|(i, label)| {
            let state = match i.cmp(&current) {
                std::cmp::Ordering::Less => StepState::Done,
                std::cmp::Ordering::Equal => StepState::Now,
                std::cmp::Ordering::Greater => StepState::Later,
            };
            (*label, state)
        })
        .collect()
}

/// The first few names of a list, and how many more there are.
#[must_use]
pub(crate) fn short_list(names: &[String], keep: usize) -> String {
    let shown = names
        .iter()
        .take(keep)
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(", ");
    match names.len().saturating_sub(keep) {
        0 => shown,
        more => format!("{shown} and {more} more"),
    }
}

#[must_use]
pub(crate) fn vpn_status(prof: &VpnProfileItem) -> VpnStatus {
    let settled = |tone, title: &str, detail: Option<String>, next: Option<String>| VpnStatus {
        tone,
        title: title.into(),
        detail,
        next,
        steps: Vec::new(),
    };
    if prof.needs_code() {
        return settled(
            Tone::Attention,
            "Needs a code",
            Some(
                prof.challenge_prompt
                    .clone()
                    .unwrap_or_else(|| "Enter the one-time code to finish signing in.".into()),
            ),
            None,
        );
    }
    if prof.is_connecting() || prof.is_attaching() {
        let (current, detail) = step_of(prof);
        return VpnStatus {
            tone: Tone::Working,
            title: "Connecting…".into(),
            detail: Some(detail),
            next: None,
            steps: steps_at(current),
        };
    }
    if prof.is_recovering() {
        return settled(
            Tone::Working,
            "Reconnecting…",
            Some("The network changed. This usually takes a few seconds.".into()),
            None,
        );
    }
    if prof.is_connected() {
        if let Some(problem) = prof.attention_message() {
            return settled(
                Tone::Attention,
                "Connected, but not working yet",
                Some(problem),
                None,
            );
        }
        let detail = match prof.routing_mode.as_str() {
            "full_tunnel" | "full-tunnel" => "All traffic goes through this VPN.".into(),
            _ if prof.local_routing_state.as_deref() == Some("proxy_only") => {
                "Only apps set to use its proxy go through this VPN.".into()
            }
            _ if prof.domains.is_empty() => "Its networks go through this VPN.".into(),
            _ => format!("{} go through this VPN.", short_list(&prof.domains, 2)),
        };
        return settled(Tone::Good, "Connected", Some(detail), None);
    }
    if let Some(problem) = &prof.problem {
        return settled(
            Tone::Failed,
            "Couldn't connect",
            Some(problem.clone()),
            prof.next_action.clone(),
        );
    }
    if matches!(prof.state.as_str(), "failed" | "authentication_failed") {
        return settled(
            Tone::Failed,
            "Couldn't connect",
            Some("The VPN stopped without saying why.".into()),
            Some("Try again. If it keeps failing, open the connection log.".into()),
        );
    }
    settled(Tone::Off, "Off", None, None)
}

/// The one repair sharing may need.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SharingFix {
    /// Point the tailnet's DNS and routes at this computer again.
    Repair,
    /// Stop sending other devices to a computer that no longer shares.
    StopSending,
    /// Finish the node's first Tailscale sign-in, at this address.
    SignIn(String),
    /// Give Somewhere permission to change the tailnet's DNS.
    SetUpTailscale,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SharingStatus {
    pub(crate) on: bool,
    pub(crate) busy: bool,
    pub(crate) tone: Tone,
    pub(crate) detail: String,
    pub(crate) fix: Option<SharingFix>,
}

/// The placement that means "this computer".
#[must_use]
pub(crate) fn placement_here(os: HostOs) -> &'static str {
    match os {
        HostOs::MacOs => "local-macos",
        HostOs::Linux | HostOs::Windows => "local-linux",
    }
}

#[must_use]
pub(crate) fn sharing_status(state: &AppState) -> SharingStatus {
    let gw = &state.vpn_gateway;
    let status = |on, tone, detail: String, fix| SharingStatus {
        on,
        busy: false,
        tone,
        detail,
        fix,
    };
    if let Some(target) = &state.vpn_ui.sharing_pending {
        let on = target != "off";
        let detail = if on {
            "Turning on… This can take half a minute the first time."
        } else {
            "Turning off…"
        };
        return SharingStatus {
            busy: true,
            ..status(on, Tone::Working, detail.into(), None)
        };
    }
    if gw.placement == "off" {
        return if gw.findings.is_empty() && gw.stale_domains.is_empty() {
            status(
                false,
                Tone::Off,
                "Off. Only this computer can use its VPNs.".into(),
                None,
            )
        } else {
            status(
                false,
                Tone::Attention,
                "Off, but your other devices are still sent here for work sites, so those sites won't open on them.".into(),
                Some(SharingFix::StopSending),
            )
        };
    }
    if gw.placement == "remote" {
        let who = gw.active_gateway_ip.as_deref().unwrap_or("no address yet");
        return status(
            false,
            if gw.active_gateway_online {
                Tone::Good
            } else {
                Tone::Attention
            },
            format!("Another computer ({who}) shares its VPN with your devices."),
            None,
        );
    }
    if let Some(url) = &gw.bridge_auth_url {
        return status(
            true,
            Tone::Attention,
            "One step left: sign this computer's sharing in to Tailscale.".into(),
            Some(SharingFix::SignIn(url.clone())),
        );
    }
    if let Some(error) = &gw.bridge_error {
        return status(
            true,
            Tone::Attention,
            error.clone(),
            Some(SharingFix::Repair),
        );
    }
    if gw.loaded && !gw.bridge_running && !gw.active_gateway_online {
        return status(
            true,
            Tone::Working,
            "Starting… It comes back by itself after a restart.".into(),
            None,
        );
    }
    if let Some(finding) = gw.findings.first() {
        let (detail, fix) = match finding.reason.as_str() {
            "SW_VPN_FULL_TUNNEL_CONFLICT" => (
                "Another VPN is taking all of this computer's traffic, so sharing can't work. Turn that VPN off.".to_owned(),
                None,
            ),
            "SW_VPN_ROUTE_UNAPPROVED" => (
                "Tailscale hasn't approved this computer's shared route yet.".into(),
                Some(SharingFix::Repair),
            ),
            _ if !has_tailscale_access(state) => (
                "Somewhere needs permission to tell your other devices about this computer.".into(),
                Some(SharingFix::SetUpTailscale),
            ),
            _ => (
                "Your other devices aren't being sent to this computer yet.".into(),
                Some(SharingFix::Repair),
            ),
        };
        return status(true, Tone::Attention, detail, fix);
    }
    let mut domains: Vec<String> = Vec::new();
    for prof in state.vpn_profiles.iter().filter(|p| p.is_connected()) {
        for domain in &prof.domains {
            if !domains.contains(domain) {
                domains.push(domain.clone());
            }
        }
    }
    if domains.is_empty() {
        return status(
            true,
            Tone::Off,
            "On. Connect a VPN and your other devices can use it too.".into(),
            None,
        );
    }
    status(
        true,
        Tone::Good,
        format!(
            "On. Your other Tailscale devices can open {}.",
            short_list(&domains, 2)
        ),
        None,
    )
}

fn has_tailscale_access(state: &AppState) -> bool {
    state
        .secrets
        .bindings
        .iter()
        .any(|b| b.kind != "otp" && (b.name.contains("tailscale") || b.name.contains("oauth")))
}

/// A profile name made from a config file's name: lowercase letters, digits and single hyphens.
#[must_use]
pub(crate) fn profile_name_for(path: &Path) -> String {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    let mut name = String::new();
    for c in stem.chars() {
        if c.is_ascii_alphanumeric() {
            name.push(c.to_ascii_lowercase());
        } else if !name.is_empty() && !name.ends_with('-') {
            name.push('-');
        }
        if name.len() == 32 {
            break;
        }
    }
    let name = name.trim_end_matches('-');
    if name.is_empty() {
        "vpn".into()
    } else {
        name.into()
    }
}

impl AppState {
    /// `prof` as a person should see it now: a connection just asked for shows as starting before
    /// the daemon has had time to say so, and one that failed early keeps its reason.
    #[must_use]
    pub(crate) fn shown_vpn(&self, prof: &VpnProfileItem) -> VpnProfileItem {
        let mut shown = prof.clone();
        let idle = !prof.is_connected() && !prof.is_connecting() && !prof.needs_code();
        if idle && self.vpn_ui.connecting.as_deref() == Some(prof.id.as_str()) {
            shown.state = "connecting".into();
            shown.phase = Some("starting".into());
            shown.problem = None;
            shown.next_action = None;
        } else if idle
            && prof.problem.is_none()
            && let Some((id, problem)) = &self.vpn_ui.failure
            && *id == prof.id
        {
            shown.problem = Some(problem.clone());
        }
        shown
    }

    /// Whether VPN status is changing by itself and worth asking for every second.
    #[must_use]
    pub(crate) fn vpn_is_changing(&self) -> bool {
        self.is_live()
            && (self.vpn_ui.connecting.is_some()
                || self.vpn_profiles.iter().any(|p| {
                    p.is_connecting() || p.needs_code() || p.is_attaching() || p.is_recovering()
                }))
    }

    /// Records that the connection being followed has ended, with why when it failed.
    pub(crate) fn settle_vpn_connect(&mut self, failure: Option<String>) {
        if let Some(id) = self.vpn_ui.connecting.take() {
            self.vpn_ui.failure = failure.map(|why| (id, why));
        }
    }

    pub(crate) fn toggle_vpn_sharing(&mut self) {
        let here = placement_here(self.capabilities.os);
        let target = if sharing_status(self).on { "off" } else { here };
        self.submit_vpn_gateway_placement(target);
    }

    /// Opens the form for a config file a person picked or dropped, ready to save.
    pub(crate) fn add_vpn_from_file(&mut self, path: &Path) {
        let known = path
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase);
        let driver = match known.as_deref() {
            Some("ovpn") => "openvpn",
            Some("conf") => "wireguard",
            _ => {
                self.set_error("Choose an OpenVPN (.ovpn) or WireGuard (.conf) file.");
                return;
            }
        };
        self.open_new_vpn_profile_form();
        let form = &mut self.vpn_profile_form;
        form.driver_idx = crate::vpn_profiles::VPN_DRIVERS
            .iter()
            .position(|(slug, _)| *slug == driver)
            .unwrap_or(0);
        form.id_input.text = profile_name_for(path);
        form.config_file_input.text = path.to_string_lossy().into_owned();
    }
}

impl AppState {
    /// The VPN page with its first VPN at one moment of a connection and sharing on.
    pub(crate) fn scene_vpn_moment(
        state: &str,
        phase: Option<&str>,
        problem: Option<&str>,
    ) -> Self {
        let mut scene = Self::scene_vpn();
        let gateway = &mut scene.vpn_gateway;
        gateway.findings.clear();
        gateway.stale_domains.clear();
        gateway.loaded = true;
        gateway.bridge_running = true;
        if let Some(first) = scene.vpn_profiles.first_mut() {
            first.state = state.into();
            first.phase = phase.map(str::to_owned);
            first.problem = problem.map(str::to_owned);
            first.next_action = problem
                .map(|_| "Check the saved password, then try again with a new code.".to_owned());
        }
        scene
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn work(state: &str, phase: Option<&str>) -> VpnProfileItem {
        let mut prof = crate::vpn_profiles::sample_vpn_profiles().remove(0);
        prof.state = state.into();
        prof.phase = phase.map(str::to_owned);
        prof
    }

    fn now(prof: &VpnProfileItem) -> &'static str {
        vpn_status(prof)
            .steps
            .into_iter()
            .find(|(_, s)| *s == StepState::Now)
            .map(|(label, _)| label)
            .expect("a step in progress")
    }

    #[test]
    fn every_moment_of_a_connection_says_what_is_happening() {
        for (phase, step, says) in [
            ("starting", "Sign-in details", "Starting"),
            ("getting_password", "Sign-in details", "password"),
            ("getting_code", "Sign-in details", "1Password"),
            ("waiting_for_new_code", "Sign-in details", "next one"),
            (
                "resolving",
                "Reach the server",
                "Looking up vpn.corp.example…",
            ),
            (
                "contacting",
                "Reach the server",
                "vpn.corp.example to answer",
            ),
            ("authenticating", "Sign in", "Signing in"),
            ("configuring", "Sign in", "settings"),
            ("setting_up", "Set up this computer", "network"),
        ] {
            let prof = work("connecting", Some(phase));
            let status = vpn_status(&prof);
            assert_eq!(status.tone, Tone::Working, "{phase}");
            assert_eq!(now(&prof), step, "{phase}");
            assert!(status.detail.unwrap().contains(says), "{phase}");
        }
        let mut attaching = work("connected", None);
        attaching.local_routing_state = Some("attaching".into());
        assert_eq!(now(&attaching), "Set up this computer");
    }

    #[test]
    fn a_failure_says_why_and_what_to_do() {
        let mut prof = work("failed", None);
        prof.problem = Some("The VPN server did not answer.".into());
        prof.next_action = Some("Try another network.".into());
        let status = vpn_status(&prof);
        assert_eq!(status.tone, Tone::Failed);
        assert_eq!(
            status.detail.as_deref(),
            Some("The VPN server did not answer.")
        );
        assert_eq!(status.next.as_deref(), Some("Try another network."));
        assert!(status.steps.is_empty());

        prof.problem = None;
        assert!(
            vpn_status(&prof).next.is_some(),
            "even an unexplained failure offers a next step"
        );
    }

    #[test]
    fn pressing_connect_shows_at_once_and_an_early_failure_is_kept() {
        let mut state = AppState::scene_vpn();
        let off = work("disconnected", None);
        state.vpn_ui.connecting = Some(off.id.clone());
        assert_eq!(vpn_status(&state.shown_vpn(&off)).title, "Connecting…");
        assert!(state.vpn_is_changing());

        state.settle_vpn_connect(Some("The VPN helper is not installed.".into()));
        let shown = vpn_status(&state.shown_vpn(&off));
        assert_eq!(shown.tone, Tone::Failed);
        assert_eq!(
            shown.detail.as_deref(),
            Some("The VPN helper is not installed.")
        );
        // A later success replaces it.
        assert_eq!(
            vpn_status(&state.shown_vpn(&work("connected", None))).tone,
            Tone::Good
        );
    }

    #[test]
    fn sharing_says_what_it_does_now_and_offers_at_most_one_fix() {
        let mut state = AppState::scene_vpn();
        state.vpn_gateway.findings.clear();
        state.vpn_gateway.stale_domains.clear();
        state.vpn_gateway.placement = "off".into();
        assert_eq!(sharing_status(&state).tone, Tone::Off);

        state.vpn_ui.sharing_pending = Some("local-macos".into());
        let turning_on = sharing_status(&state);
        assert!(
            turning_on.on && turning_on.busy,
            "the switch moves when pressed"
        );
        state.vpn_ui.sharing_pending = None;

        state.vpn_gateway.placement = "local-macos".into();
        state.vpn_gateway.loaded = true;
        state.vpn_gateway.bridge_running = false;
        state.vpn_gateway.active_gateway_online = false;
        assert_eq!(sharing_status(&state).tone, Tone::Working);

        state.vpn_gateway.bridge_running = true;
        let on = sharing_status(&state);
        assert_eq!(on.tone, Tone::Good);
        assert!(on.detail.contains("corp.example"), "{}", on.detail);

        for prof in &mut state.vpn_profiles {
            prof.state = "disconnected".into();
        }
        let idle = sharing_status(&state);
        assert!(idle.on && idle.detail.contains("Connect a VPN"));

        state.vpn_gateway.placement = "off".into();
        state.vpn_gateway.stale_domains = vec!["corp.example".into()];
        assert_eq!(sharing_status(&state).fix, Some(SharingFix::StopSending));
    }

    #[test]
    fn a_config_files_name_becomes_a_name_the_daemon_accepts() {
        for (file, name) in [
            (
                "/x/IE Tools (Remote Access) - Micheál.ovpn",
                "ie-tools-remote-access-miche-l",
            ),
            ("/x/work.conf", "work"),
            ("/x/__.ovpn", "vpn"),
            (
                "/x/a-very-long-name-that-goes-on-and-on-and-on.ovpn",
                "a-very-long-name-that-goes-on-an",
            ),
        ] {
            assert_eq!(profile_name_for(Path::new(file)), name);
        }
    }
}
