//! Strictly allowlisted, shareable screen attempt summary and runtime media probe.
//!
//! Never includes peer names, daemon IDs, session IDs, IP addresses, Tailnet DNS names,
//! filesystem paths, workspace names, credentials, or raw error messages.

use plugged_in_protocol::CarrierTier;

use super::attempt::{Attempt, StopConfirmation, StopFailureKind};
use crate::updater::install::{self, InstallMethod, InstallProbe};

/// Tri-state operator answer keeping unknown states explicit rather than defaulting to false.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TriState {
    Yes,
    No,
    Unknown,
}

impl TriState {
    #[must_use]
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Yes => "yes",
            Self::No => "no",
            Self::Unknown => "unknown",
        }
    }
}

/// Allowlisted runtime identity and launch-context environment hints.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RuntimeMediaProbe {
    pub(crate) desktop_version: &'static str,
    pub(crate) install_method: &'static str,
    pub(crate) launch_media_env_hint: &'static str,
}

impl RuntimeMediaProbe {
    /// Captures running version, installer classification via [`crate::updater::install`], and
    /// launch-context media environment hints using only allowlisted labels.
    #[must_use]
    pub(crate) fn detect() -> Self {
        let install_method = match install::detect(&InstallProbe::current()) {
            InstallMethod::Source => "source",
            InstallMethod::Direct { .. } => "direct",
            InstallMethod::Package { .. } => "package",
            InstallMethod::DownloadOnly { .. } => "download_only",
            InstallMethod::Unknown => "unknown",
        };
        Self {
            desktop_version: env!("CARGO_PKG_VERSION"),
            install_method,
            launch_media_env_hint: detect_launch_media_env_hint(),
        }
    }
}

#[must_use]
fn detect_launch_media_env_hint() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        "macos_videotoolbox"
    }
    #[cfg(target_os = "windows")]
    {
        "windows_dxgi"
    }
    #[cfg(target_os = "linux")]
    {
        let ld = std::env::var("LD_LIBRARY_PATH").unwrap_or_default();
        let has_gst_registry = std::env::var("GST_REGISTRY")
            .ok()
            .is_some_and(|v| !v.trim().is_empty());
        classify_linux_media_env_hint(
            std::path::Path::new("/opt/amdgpu").is_dir(),
            &ld,
            has_gst_registry,
        )
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        "unknown"
    }
}

#[cfg_attr(not(any(test, target_os = "linux")), allow(dead_code))]
#[must_use]
fn classify_linux_media_env_hint(
    vendor_amdgpu_present: bool,
    ld_library_path: &str,
    has_gst_registry_env: bool,
) -> &'static str {
    // Only treat system Mesa as winning when it appears before any `/opt/amdgpu` entry.
    let mut system_mesa_idx = None;
    let mut vendor_amdgpu_idx = None;
    for (idx, raw) in ld_library_path.split(':').enumerate() {
        let entry = raw.trim().trim_end_matches('/');
        if entry == "/usr/lib/x86_64-linux-gnu" && system_mesa_idx.is_none() {
            system_mesa_idx = Some(idx);
        } else if (entry == "/opt/amdgpu" || entry.starts_with("/opt/amdgpu/"))
            && vendor_amdgpu_idx.is_none()
        {
            vendor_amdgpu_idx = Some(idx);
        }
    }
    let system_mesa_first = match (system_mesa_idx, vendor_amdgpu_idx) {
        (Some(sys), Some(vendor)) => sys < vendor,
        (Some(_), None) => true,
        (None, _) => false,
    };
    if vendor_amdgpu_present {
        if system_mesa_first && has_gst_registry_env {
            "system_mesa_first_with_gst_registry_env"
        } else if system_mesa_first {
            "system_mesa_first"
        } else {
            "vendor_amdgpu_shadow_risk"
        }
    } else if has_gst_registry_env {
        "default_env_with_gst_registry_env"
    } else {
        "default_env"
    }
}

/// Parses strictly documented daemon build stamps (`swd <version> <commit>` from `swd::stamp`).
/// Rejects IPs, hostnames, daemon IDs, workspace names, paths, and arbitrary prose as `"unknown"`.
#[must_use]
pub(crate) fn parse_daemon_build(raw: Option<&str>) -> String {
    let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return "unknown".into();
    };
    let parts: Vec<&str> = raw.split_whitespace().collect();
    if parts.len() != 3 || parts[0] != "swd" {
        return "unknown".into();
    }
    let version = parts[1];
    let commit = parts[2];
    if !is_valid_daemon_version(version) || !is_valid_daemon_commit(commit) {
        return "unknown".into();
    }
    format!("swd {version} {commit}")
}

/// Validates the daemon's documented version grammar (`swd::updates::version`):
/// - `dev`
/// - `dev-YYYYMMDDTHHMMSSZ-COMMIT`
/// - `[v]X.Y.Z`
/// - `[v]X.Y.Z-beta.N`
/// - `[v]X.Y.Z-canary.RUN.COMMIT`
#[must_use]
fn is_valid_daemon_version(v: &str) -> bool {
    if v == "dev" {
        return true;
    }
    if let Some(rest) = v.strip_prefix("dev-") {
        let mut segments = rest.split('-');
        let Some(ts) = segments.next() else {
            return false;
        };
        let Some(hash) = segments.next() else {
            return false;
        };
        return segments.next().is_none() && is_utc_stamp(ts) && is_lowercase_hex_commit(hash);
    }
    let v = v.strip_prefix('v').unwrap_or(v);
    let (core, pre) = match v.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (v, None),
    };
    let nums: Vec<&str> = core.split('.').collect();
    if nums.len() != 3 || !nums.iter().all(|n| is_canonical_uint(n)) {
        return false;
    }
    match pre {
        None => true,
        Some(p) => {
            if let Some(n) = p.strip_prefix("beta.") {
                is_canonical_uint(n)
            } else if let Some(rest) = p.strip_prefix("canary.") {
                let mut parts = rest.split('.');
                let Some(run) = parts.next() else {
                    return false;
                };
                let Some(commit) = parts.next() else {
                    return false;
                };
                parts.next().is_none() && is_canonical_uint(run) && is_lowercase_hex_commit(commit)
            } else {
                false
            }
        }
    }
}

#[must_use]
fn is_canonical_uint(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 10
        && s.bytes().all(|b| b.is_ascii_digit())
        && (s.len() == 1 || !s.starts_with('0'))
}

#[must_use]
fn is_utc_stamp(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 16
        && b[0..8].iter().all(u8::is_ascii_digit)
        && b[8] == b'T'
        && b[9..15].iter().all(u8::is_ascii_digit)
        && b[15] == b'Z'
}

#[must_use]
fn is_valid_daemon_commit(c: &str) -> bool {
    c == "unknown" || is_lowercase_hex_commit(c)
}

#[must_use]
fn is_lowercase_hex_commit(s: &str) -> bool {
    (7..=40).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[must_use]
fn carrier_label(tier: Option<CarrierTier>) -> &'static str {
    match tier {
        Some(CarrierTier::DirectLan) => "direct_lan",
        Some(CarrierTier::TailscaleDirect) => "tailscale_direct",
        Some(CarrierTier::TailscaleRelay) => "tailscale_relay",
        Some(CarrierTier::IrohDirect) => "iroh_direct",
        Some(CarrierTier::IrohRelay {
            capped_recovery: true,
        }) => "iroh_relay_capped",
        Some(CarrierTier::IrohRelay {
            capped_recovery: false,
        }) => "iroh_relay",
        Some(CarrierTier::Unavailable) => "unavailable",
        Some(CarrierTier::Idle) => "idle",
        None => "unknown",
    }
}

#[must_use]
fn allowlisted_outcome(raw: &str) -> &'static str {
    match raw {
        "stop" => "stop",
        "first_media_timeout" => "first_media_timeout",
        "cancelled" => "cancelled",
        "start_failed" => "start_failed",
        "offline" => "offline",
        "disconnected" => "disconnected",
        "replaced" => "replaced",
        "shutdown" => "shutdown",
        "lockdown" => "lockdown",
        _ => "other",
    }
}

#[must_use]
fn format_ms_opt(us: Option<u64>) -> String {
    us.map_or_else(
        || "none".into(),
        |v| format!("{}.{:03}", v / 1000, v % 1000),
    )
}

/// Allowlist-only context passed into [`format_attempt_summary`].
#[derive(Clone, Copy, Debug)]
pub(crate) struct AttemptSummaryContext<'a> {
    pub(crate) os_label: &'static str,
    pub(crate) runtime: RuntimeMediaProbe,
    pub(crate) daemon_build: Option<&'a str>,
    pub(crate) viewer_sound_state: &'static str,
    pub(crate) local_trusted_sound_config: &'static str,
}

/// Builds a concise, strictly allowlisted plain-text summary answering the three operator
/// questions independently, with explicit `unknown` states and zero private identifiers.
#[must_use]
pub(crate) fn format_attempt_summary(
    attempt: Option<&Attempt>,
    ctx: &AttemptSummaryContext<'_>,
) -> String {
    let daemon_build = parse_daemon_build(ctx.daemon_build);
    let Some(attempt) = attempt else {
        return format!(
            "Somewhere screen attempt summary (redacted)\n\
             OS: {}\n\
             Desktop version: {} (install_method={})\n\
             Daemon build: {daemon_build}\n\
             Launch media env hint: {}\n\
             Host media observed by viewer: unknown\n\
             Viewer presented source: unknown\n\
             Exact attempt Stop confirmed: unknown\n\
             Stage reached: none\n\
             Viewer sound state: {} (remote_consent=unknown, local_trusted_sound_config={})",
            ctx.os_label,
            ctx.runtime.desktop_version,
            ctx.runtime.install_method,
            ctx.runtime.launch_media_env_hint,
            ctx.viewer_sound_state,
            ctx.local_trusted_sound_config,
        );
    };

    let m = attempt.milestones();
    let granted = attempt.granted_summary();
    let granted_source = granted.map_or("none", |g| g.source);
    let input_granted = match granted.map(|g| g.input_allowed) {
        Some(true) => "true",
        Some(false) => "false",
        None => "unknown",
    };

    // Viewer-side absence cannot prove the host produced no media (loss or decode errors exist).
    let media_seen = m.first_media_us.is_some()
        || m.decoded_us.is_some()
        || m.submitted_us.is_some()
        || m.gpu_complete_us.is_some();
    let host_media_observed = if media_seen {
        TriState::Yes
    } else {
        TriState::Unknown
    };
    let viewer_presented = if m.gpu_complete_us.is_some() {
        TriState::Yes
    } else if media_seen || m.connected_us.is_some() {
        TriState::No
    } else {
        TriState::Unknown
    };
    let recovery_fresh = if m.recovery_epoch == 0 {
        "n/a"
    } else if m.awaiting_recovery_frame {
        "pending"
    } else {
        "yes"
    };

    let cleanup = attempt.cleanup_state();
    let stop_confirmed = match cleanup.stop {
        StopConfirmation::Confirmed => "yes",
        StopConfirmation::Failed(_) => "no",
        StopConfirmation::NoMatchingSession => "no_matching_session",
        StopConfirmation::Unknown => "unknown",
    };
    let stop_error = cleanup
        .stop
        .failure_kind()
        .map_or("none", StopFailureKind::as_str);
    let outcome = attempt.outcome().map_or("in_progress", allowlisted_outcome);

    let stage = if m.gpu_complete_us.is_some() {
        "gpu_complete"
    } else if m.submitted_us.is_some() {
        "submitted"
    } else if m.decoded_us.is_some() {
        "decoded"
    } else if m.first_media_us.is_some() {
        "media_received"
    } else if m.connected_us.is_some() {
        "connected"
    } else if granted.is_some() {
        "granted"
    } else {
        "not_connected"
    };

    let (live_carrier, sim_carrier) = attempt.carriers();
    let media_carrier = carrier_label(live_carrier);
    let simulated_carrier = sim_carrier.map_or("none", |c| carrier_label(Some(c)));

    let health = attempt.receiver().snapshot();
    let gpu_confirmed = health.map_or_else(|| "unknown".into(), |h| h.gpu_confirmed.to_string());
    let drops_total = health.map_or_else(|| "unknown".into(), |h| h.drops.total.to_string());
    let fec_recovered = health
        .and_then(|h| h.fec_recovered)
        .map_or_else(|| "unknown".into(), |v| v.to_string());

    format!(
        "Somewhere screen attempt summary (redacted)\n\
         OS: {}\n\
         Desktop version: {} (install_method={})\n\
         Daemon build: {daemon_build}\n\
         Launch media env hint: {}\n\
         Attempt: #{}\n\
         Host media observed by viewer: {}\n\
         Viewer presented source: {} (recovery_epoch={} fresh_after_recovery={recovery_fresh})\n\
         Exact attempt Stop confirmed: {stop_confirmed} (stop_attempts={})\n\
         Stage reached: {stage}\n\
         Outcome: {outcome}\n\
         Stop error: {stop_error}\n\
         Source: requested={} granted={granted_source}\n\
         Input: requested={} granted={input_granted}\n\
         Carrier: live={media_carrier} simulated={simulated_carrier}\n\
         Occluded: {}\n\
         Milestones (ms): backend={} queued={} worker={} request={} grant={} connected={} first_media={} decoded={} submitted={} gpu_complete={}\n\
         Receiver counters: gpu_confirmed={gpu_confirmed} drops_total={drops_total} fec_recovered={fec_recovered}\n\
         Viewer sound state: {} (remote_consent=unknown, local_trusted_sound_config={})",
        ctx.os_label,
        ctx.runtime.desktop_version,
        ctx.runtime.install_method,
        ctx.runtime.launch_media_env_hint,
        attempt.id,
        host_media_observed.as_str(),
        viewer_presented.as_str(),
        m.recovery_epoch,
        cleanup.attempts,
        attempt.source_requested(),
        attempt.request_input,
        m.occluded,
        format_ms_opt(m.backend_us),
        format_ms_opt(m.queued_us),
        format_ms_opt(m.worker_us),
        format_ms_opt(m.request_us),
        format_ms_opt(m.grant_us),
        format_ms_opt(m.connected_us),
        format_ms_opt(m.first_media_us),
        format_ms_opt(m.decoded_us),
        format_ms_opt(m.submitted_us),
        format_ms_opt(m.gpu_complete_us),
        ctx.viewer_sound_state,
        ctx.local_trusted_sound_config,
    )
}

/// Checks whether a local Linux trusted-sound config file exists without reading its contents.
/// Never establishes remote host sound consent.
#[must_use]
pub(crate) fn local_trusted_sound_config_presence() -> &'static str {
    #[cfg(target_os = "linux")]
    {
        if let Some(home) = std::env::var_os("HOME") {
            let path = std::path::PathBuf::from(home).join(".config/plugged-in/trusted-sound");
            if path.is_file() {
                return "present";
            }
            return "absent";
        }
        "unknown"
    }
    #[cfg(not(target_os = "linux"))]
    {
        "unknown"
    }
}

impl crate::state::AppState {
    /// Builds a strictly allowlisted, redacted summary for `target` (or the active/last attempt).
    #[must_use]
    pub(crate) fn redacted_screen_attempt_summary_for(&self, target: Option<&Attempt>) -> String {
        let runtime = RuntimeMediaProbe::detect();
        let attempt = target.or_else(|| {
            self.devices
                .screen_viewer
                .active_or_last_attempt()
                .map(std::sync::Arc::as_ref)
        });
        // An older attempt's copy button must never report a replacement's sound.
        let current = attempt.is_some_and(|a| {
            self.devices
                .screen_viewer
                .attempt
                .as_deref()
                .is_some_and(|live| std::ptr::eq(a, live))
        });
        let viewer_sound_state = if current {
            self.viewer_sound_state_label()
        } else {
            "unknown"
        };
        let ctx = AttemptSummaryContext {
            os_label: self.capabilities.os.label(),
            runtime,
            daemon_build: self.daemon_info.as_ref().map(|d| d.build.as_str()),
            viewer_sound_state,
            local_trusted_sound_config: local_trusted_sound_config_presence(),
        };
        let summary = format_attempt_summary(attempt, &ctx);
        #[cfg(all(
            any(target_os = "macos", target_os = "linux"),
            feature = "plugged-in-live"
        ))]
        if current
            && let Some(audio) = self
                .devices
                .screen_viewer
                .input_sink
                .sound_handle()
                .and_then(|handle| handle.audio_telemetry())
        {
            let mut summary = summary;
            plugged_in_desktop_surface::audio_summary::append(&mut summary, &audio);
            return summary;
        }
        summary
    }

    #[must_use]
    fn viewer_sound_state_label(&self) -> &'static str {
        #[cfg(all(
            any(target_os = "macos", target_os = "linux"),
            feature = "plugged-in-live"
        ))]
        {
            use plugged_in_session::audio::SoundState;
            let Some(handle) = self.devices.screen_viewer.input_sink.sound_handle() else {
                return "unknown";
            };
            match handle.sound_state() {
                Some(SoundState::Off) => "off",
                Some(SoundState::Waiting) => "waiting",
                Some(SoundState::Receiving) => "receiving",
                Some(SoundState::Muted) => "muted",
                Some(SoundState::Stopped) => "stopped",
                Some(SoundState::AwaitingHost) => "awaiting_host",
                Some(SoundState::TimedOut) => "timed_out",
                Some(SoundState::Unavailable) => "unavailable",
                Some(SoundState::OutputFailed) => "output_failed",
                Some(SoundState::CaptureFailed) => "capture_failed",
                Some(SoundState::Interrupted) => "interrupted",
                None => "unknown",
            }
        }
        #[cfg(not(all(
            any(target_os = "macos", target_os = "linux"),
            feature = "plugged-in-live"
        )))]
        {
            "unknown"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screen_viewer::receiver::ReceiverHealth;

    fn test_ctx<'a>() -> AttemptSummaryContext<'a> {
        AttemptSummaryContext {
            os_label: "Linux",
            runtime: RuntimeMediaProbe {
                desktop_version: "0.2.0",
                install_method: "direct",
                launch_media_env_hint: "system_mesa_first_with_gst_registry_env",
            },
            daemon_build: Some("swd 0.1.0 abc1234"),
            viewer_sound_state: "off",
            local_trusted_sound_config: "absent",
        }
    }

    #[test]
    fn daemon_build_parser_accepts_documented_stamps_and_rejects_identifiers() {
        assert_eq!(
            parse_daemon_build(Some("swd 0.1.0 abc1234")),
            "swd 0.1.0 abc1234"
        );
        assert_eq!(
            parse_daemon_build(Some("swd v0.1.0-beta.2 abc1234")),
            "swd v0.1.0-beta.2 abc1234"
        );
        assert_eq!(
            parse_daemon_build(Some("swd v0.1.0-canary.42.abc1234 abc1234")),
            "swd v0.1.0-canary.42.abc1234 abc1234"
        );
        assert_eq!(
            parse_daemon_build(Some("swd dev-20261214T165302Z-79003715 79003715")),
            "swd dev-20261214T165302Z-79003715 79003715"
        );
        assert_eq!(
            parse_daemon_build(Some("swd dev unknown")),
            "swd dev unknown"
        );
        for hostile in [
            "100.64.1.9",
            "studio.private-tailnet.ts.net",
            "dmn_00000000000000000000000002",
            "secret-workspace",
            "swd dev-secretworkspace-abcdef1 abcdef1",
            "swd 1.2.3-secret-workspace abcdef1",
            "swd 1.2.3-100.64.1.9 abcdef1",
            "swd 100.64.1.9 abc1234",
            "swd 0.1.0 secret-peer",
            "swd 0.1.0 abc1234 extra",
            "/home/user/swd",
        ] {
            assert_eq!(
                parse_daemon_build(Some(hostile)),
                "unknown",
                "must reject hostile build token {hostile:?}"
            );
        }
    }

    #[test]
    fn no_attempt_reports_unknown_for_all_three_operator_questions() {
        let out = format_attempt_summary(None, &test_ctx());
        assert!(out.contains("Host media observed by viewer: unknown"));
        assert!(out.contains("Viewer presented source: unknown"));
        assert!(out.contains("Exact attempt Stop confirmed: unknown"));
        assert!(out.contains("Stage reached: none"));
        assert!(out.contains("Daemon build: swd 0.1.0 abc1234"));
    }

    #[test]
    fn connected_with_no_media_keeps_host_media_unknown_and_supports_stop_retry_update() {
        let a = Attempt::new("display".into(), false);
        a.granted("secret-session-id-999", "display", false);
        a.connected();
        a.route(Some(CarrierTier::TailscaleRelay), None);
        a.finish_with_stop(
            "first_media_timeout",
            Some(StopConfirmation::Failed(StopFailureKind::Timeout)),
        );

        let failed = format_attempt_summary(Some(&a), &test_ctx());
        assert!(failed.contains("Host media observed by viewer: unknown"));
        assert!(failed.contains("Viewer presented source: no"));
        assert!(failed.contains("Exact attempt Stop confirmed: no (stop_attempts=1)"));
        assert!(failed.contains("Outcome: first_media_timeout"));
        assert!(failed.contains("Stop error: timeout"));
        assert!(failed.contains("Carrier: live=tailscale_relay simulated=none"));
        assert!(!failed.contains("secret-session-id-999"));

        // A later Stop retry updates cleanup confirmation without losing the original outcome.
        a.record_stop_result(StopConfirmation::Confirmed);
        let retried = format_attempt_summary(Some(&a), &test_ctx());
        assert!(retried.contains("Exact attempt Stop confirmed: yes (stop_attempts=2)"));
        assert!(retried.contains("Outcome: first_media_timeout"));
        assert!(retried.contains("Stop error: none"));
    }

    #[test]
    fn presented_and_real_worker_outcomes_and_receiver_drops_match_producers() {
        let a = Attempt::new("peer-secret-100.64.1.9".into(), true);
        a.granted("sess-secret-token", "virtual", true);
        a.connected();
        let now = plugged_in_media::now_monotonic_us();
        assert!(a.decoded());
        assert!(a.submitted(now));
        assert!(a.present(1, now + 10));
        {
            let mut rx = a.receiver();
            let mut h = ReceiverHealth::default();
            h.stats(12, 3, false, 1.5, 0.4);
            h.record_drop("wire_whole_frame_lost");
            h.record_drop("viewer_decode_err");
            rx.health = Some(h);
        }
        let _epoch = a.begin_recovery();
        a.finish_with_stop("stop", Some(StopConfirmation::NoMatchingSession));

        let out = format_attempt_summary(Some(&a), &test_ctx());
        assert!(out.contains("Host media observed by viewer: yes"));
        assert!(out.contains(
            "Viewer presented source: yes (recovery_epoch=1 fresh_after_recovery=pending)"
        ));
        assert!(out.contains("Exact attempt Stop confirmed: no_matching_session"));
        assert!(out.contains("Outcome: stop"));
        assert!(out.contains("drops_total=2 fec_recovered=3"));
        assert!(out.contains("Source: requested=unknown granted=virtual"));
        assert!(!out.contains("peer-secret"));
        assert!(!out.contains("sess-secret"));
    }

    #[test]
    fn linux_media_env_hint_checks_precedence_order() {
        assert_eq!(
            classify_linux_media_env_hint(true, "", false),
            "vendor_amdgpu_shadow_risk"
        );
        assert_eq!(
            classify_linux_media_env_hint(
                true,
                "/opt/amdgpu/lib/x86_64-linux-gnu:/usr/lib/x86_64-linux-gnu",
                true
            ),
            "vendor_amdgpu_shadow_risk"
        );
        assert_eq!(
            classify_linux_media_env_hint(
                true,
                "/usr/lib/x86_64-linux-gnu:/opt/amdgpu/lib/x86_64-linux-gnu",
                true
            ),
            "system_mesa_first_with_gst_registry_env"
        );
        assert_eq!(
            classify_linux_media_env_hint(false, "", false),
            "default_env"
        );
    }

    #[test]
    fn stop_confirmation_and_failure_classifiers_cover_supervisor_timeout_and_response_variants() {
        assert_eq!(
            StopConfirmation::from_stop_response(r#"{"message":"Screen sharing stopped cleanly"}"#),
            StopConfirmation::Confirmed
        );
        assert_eq!(
            StopConfirmation::from_stop_response(
                r#"{"message":"No matching active screen-sharing session for peer"}"#
            ),
            StopConfirmation::NoMatchingSession
        );
        assert_eq!(
            StopConfirmation::from_stop_response(""),
            StopConfirmation::Unknown
        );
        assert_eq!(
            StopConfirmation::from_stop_response(r#"{"message":"Unexpected response"}"#),
            StopConfirmation::Unknown
        );
        assert_eq!(
            StopFailureKind::from_error_message(
                "Device request did not complete within 2 s. Check the daemon before retrying."
            ),
            StopFailureKind::Timeout
        );
        assert_eq!(
            StopFailureKind::from_error_message(
                "Previous device request is still running after its deadline."
            ),
            StopFailureKind::Timeout
        );

        let a = Attempt::new("display".into(), false);
        let seq = a.begin_stop_attempt();
        a.record_stop_result_for(
            seq,
            StopConfirmation::Failed(StopFailureKind::Timeout),
            false,
        );
        assert_eq!(a.cleanup_state().attempts, 1);
        a.record_stop_result_for(seq, StopConfirmation::Confirmed, true);
        assert_eq!(a.cleanup_state().attempts, 1);
        assert_eq!(a.cleanup_state().stop, StopConfirmation::Confirmed);
        a.record_stop_result_for(
            seq,
            StopConfirmation::Failed(StopFailureKind::Timeout),
            false,
        );
        assert_eq!(a.cleanup_state().stop, StopConfirmation::Confirmed);
    }
}
