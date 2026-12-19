//! Screen viewer link chrome (ADR-006): carrier tier badge, `Relayed · Low-Bandwidth` pill,
//! and the opt-in diagnostics panel (live waterfall, receiver counters, stress tests and
//! exports). The badges appear once, in the viewer's connection row. The panel never repeats
//! them, so their keys stay unique.

use rune::{El, LiveRegion, ScrollSpec, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant};

use plugged_in_protocol::StressPreset;

use crate::backend::{BackendCommand, SeatCommand};
use crate::link_hud::{
    CAPPED_RECOVERY_MAX_FPS, CAPPED_RECOVERY_MAX_MBPS, CarrierTier, LinkRoute, STRESS_PRESETS,
    WaterfallSample, stress_preset_label,
};
use crate::screen_viewer::ScreenViewerState;
use crate::screen_viewer::receiver::ReceiverHealth;
use crate::state::AppState;
use crate::theme::{METRICS, Paint};
use crate::ui::shared::{neutral_badge, status_pill};

const LANE_PX: f32 = 28.0;
const BAR_W: f32 = 4.0;

/// Carrier tier badge (`Direct LAN` / `Tailscale Direct` / `Tailscale Relay` / `Iroh Direct` /
/// `Iroh Relay`, from the `plugged-in` 0.2.0 [`CarrierTier`]), or a neutral
/// `Negotiating` badge before the transport is known.
#[must_use]
pub(crate) fn carrier_badge(sv: &ScreenViewerState, p: Paint) -> El {
    if sv.transport_label == "Negotiating" {
        return neutral_badge("Negotiating", p).key("devices-screen-carrier-tier");
    }
    let colors = match (sv.route.tier, sv.route.relayed) {
        (CarrierTier::DirectLan, _) => p.success_colors(),
        (_, true) => p.warning_colors(),
        _ => p.info_colors(),
    };
    let label = sv.route.label();
    status_pill(label, colors, p)
        .role("status")
        .label(format!("Carrier: {label}"))
        .key("devices-screen-carrier-tier")
}

/// `Relayed · Low-Bandwidth` pill, present only while default-on `CappedRecovery` is active.
#[must_use]
pub(crate) fn relayed_pill(route: LinkRoute, p: Paint) -> Option<El> {
    let label = route.recovery_pill()?;
    Some(
        status_pill(label, p.warning_colors(), p)
            .role("status")
            .label(format!(
                "{label}: capped at {CAPPED_RECOVERY_MAX_MBPS:.1} Mbps and {CAPPED_RECOVERY_MAX_FPS:.0} fps, clipboard paused"
            ))
            .key("devices-screen-relayed-pill"),
    )
}

/// Toolbar button that shows or hides the diagnostics panel.
#[must_use]
pub(crate) fn waterfall_toggle(sv: &ScreenViewerState, p: Paint) -> El {
    let (label, a11y) = if sv.waterfall.visible {
        (
            "Hide Diagnostics",
            "Hide connection diagnostics, stress tests and exports",
        )
    } else {
        (
            "Show Diagnostics",
            "Show connection diagnostics, stress tests and exports",
        )
    };
    Button::new(label)
        .variant(if sv.waterfall.visible {
            ButtonVariant::Contrast
        } else {
            ButtonVariant::Neutral
        })
        .on_press(|s: &mut AppState| s.devices.screen_viewer.waterfall.toggle())
        .build(p.k)
        .key("devices-screen-waterfall-toggle")
        .label(a11y)
}

/// Start `preset` on the live session (host `STRS` directive plus the local controller).
fn start_stress(s: &mut AppState, preset: StressPreset) {
    let directive = s.devices.screen_viewer.waterfall.start_stress(preset);
    if let Some(worker) = &s.backend {
        worker.send(BackendCommand::DeviceSeat(SeatCommand::Stress(directive)));
    }
    s.set_toast(format!(
        "Stress test {} started",
        stress_preset_label(preset)
    ));
}

fn stop_stress(s: &mut AppState) {
    let directive = s.devices.screen_viewer.waterfall.stop_stress();
    if let Some(worker) = &s.backend {
        worker.send(BackendCommand::DeviceSeat(SeatCommand::Stress(directive)));
    }
    s.set_toast("Stress test stopped");
}

fn export_flight_bundle(s: &mut AppState) {
    if let Some(worker) = &s.backend {
        worker.send(BackendCommand::DeviceSeat(SeatCommand::ExportFlightBundle));
        s.set_toast("Exporting flight-recorder bundle...");
    } else {
        s.devices.screen_viewer.waterfall.last_export =
            Some("Preview: flight-recorder export needs a live session".into());
    }
}

fn copy_attempt_summary(
    s: &mut AppState,
    tx: &mut Tx,
    bound: Option<&std::sync::Arc<crate::screen_viewer::attempt::Attempt>>,
) {
    let summary = s.redacted_screen_attempt_summary_for(bound.map(std::sync::Arc::as_ref));
    tx.copy(summary);
    s.mark_copied("devices-screen-copy-summary");
    s.set_toast("Copied redacted screen attempt summary");
}

/// A labelled, wrapping row of diagnostics buttons.
fn control_row(key: &'static str, name: &'static str, p: Paint) -> El {
    row()
        .key(key)
        .role("group")
        .label(name)
        .w_full()
        .min_w(0.0)
        .items_center()
        .flex_wrap()
        .gap(METRICS.gap_xs)
        .child(text(name).font(p.k.ty.small).color(p.muted()))
}

/// Stress test presets (`path_roam`, `netem_loss_2pct`, `abr_keyframe_sweep`) with Stop, then
/// a separate row to export the flight-recorder bundle or copy a redacted summary.
fn stress_controls(sv: &ScreenViewerState, p: Paint) -> El {
    let running = sv.waterfall.stress;
    let mut controls = control_row("devices-screen-stress-controls", "Stress tests", p);
    for preset in STRESS_PRESETS {
        let active = running == Some(preset);
        controls = controls.child(
            Button::new(stress_preset_label(preset))
                .variant(if active {
                    ButtonVariant::Contrast
                } else {
                    ButtonVariant::Neutral
                })
                .disabled(!sv.active)
                .on_press(move |s: &mut AppState| start_stress(s, preset))
                .build(p.k)
                .key(format!("devices-screen-stress-{}", preset.as_str()))
                .label(format!(
                    "Run the {} stress test ({})",
                    stress_preset_label(preset),
                    preset.as_str()
                )),
        );
    }
    let bound_attempt = sv.active_or_last_attempt().cloned();
    let controls = controls.child(
        Button::new("Stop Test")
            .variant(ButtonVariant::Outline)
            .disabled(running.is_none())
            .on_press(stop_stress)
            .build(p.k)
            .key("devices-screen-stress-stop")
            .label("Stop the running stress test"),
    );
    let exports = control_row("devices-screen-export-controls", "Share a report", p)
        .child(
            Button::new("Export Flight Bundle")
                .variant(ButtonVariant::Neutral)
                .on_press(export_flight_bundle)
                .build(p.k)
                .key("devices-screen-flight-export")
                .label("Export the flight-recorder bundle as JSON"),
        )
        .child(
            Button::new("Copy Summary")
                .variant(ButtonVariant::Neutral)
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    copy_attempt_summary(s, tx, bound_attempt.as_ref());
                })
                .build(p.k)
                .key("devices-screen-copy-summary")
                .label("Copy a redacted screen attempt summary"),
        );
    col()
        .w_full()
        .min_w(0.0)
        .gap(METRICS.gap_xs)
        .child(controls)
        .child(exports)
}

fn bar_height(value: f64, full_scale: f64) -> f32 {
    if !value.is_finite() || full_scale <= 0.0 {
        return 1.0;
    }
    ((value / full_scale).clamp(0.0, 1.0) as f32 * LANE_PX).max(1.0)
}

fn lane(
    title: &str,
    key: &'static str,
    samples: &[WaterfallSample],
    metric: fn(&WaterfallSample) -> Option<f64>,
    full_scale: f64,
    p: Paint,
) -> El {
    let mut bars = row().gap(1.0).items_end().h(LANE_PX).min_w(0.0);
    for sample in samples {
        let fill = if sample.breaches_cap() {
            p.danger_colors().fg
        } else {
            p.info_colors().fg
        };
        bars = bars.child(
            el().size(
                BAR_W,
                metric(sample).map_or(0.0, |value| bar_height(value, full_scale)),
            )
            .fill(fill),
        );
    }
    col()
        .key(key)
        .gap(2.0)
        .min_w(0.0)
        .child(text(title).font(p.k.ty.small).color(p.muted()))
        .child(bars)
}

/// Live Waterfall & Stress Suite HUD (hidden until toggled).
#[must_use]
pub(crate) fn waterfall_panel(
    sv: &ScreenViewerState,
    receiver: Option<ReceiverHealth>,
    p: Paint,
) -> Option<El> {
    if !sv.waterfall.visible {
        return None;
    }
    let samples: Vec<WaterfallSample> = sv.waterfall.samples().copied().collect();
    let summary = sv.waterfall.summary();
    let capped = sv.route.is_capped_recovery();
    let (bitrate_scale, fps_scale) = if capped {
        (
            CAPPED_RECOVERY_MAX_MBPS * 1.5,
            CAPPED_RECOVERY_MAX_FPS * 1.5,
        )
    } else {
        (25.0, 120.0)
    };
    let caps_line = if capped {
        format!(
            "Low-bandwidth limits on: up to {CAPPED_RECOVERY_MAX_MBPS:.1} Mbps and {CAPPED_RECOVERY_MAX_FPS:.0} fps, idle frames skipped, clipboard paused"
        )
    } else {
        "No bandwidth limits (direct connection)".to_owned()
    };
    let stress_line = if summary.samples == 0 {
        "Waiting for session statistics".to_owned()
    } else {
        format!(
            "{} samples · Session FPS avg {:.1} · peak {:.2} Mbps · Control RTT p50 {} / p99 {} · idle bins {} · limit breaches {}",
            summary.samples,
            summary.fps_mean,
            summary.bitrate_peak_mbps,
            duration(summary.rtt_p50_ms),
            duration(summary.rtt_p99_ms),
            summary.idle_bins,
            summary.cap_breaches,
        )
    };
    let verdict = if summary.samples == 0 {
        neutral_badge("No samples", p)
    } else if summary.cap_breaches == 0 {
        status_pill("Within limits", p.success_colors(), p)
    } else {
        status_pill("Over limit", p.danger_colors(), p)
    };

    // The carrier and relay badges already sit in the viewer's connection row.
    let header = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .flex_wrap()
        .gap(METRICS.gap_sm)
        .child(
            text("Diagnostics")
                .font(p.detail_title())
                .color(p.text())
                .grow(1.0),
        )
        .child(verdict);

    Some(
        col()
            .key("devices-screen-waterfall-hud")
            .role("region")
            .label("Connection diagnostics")
            .w_full()
            .max_h(220.0)
            .scroll(ScrollSpec::default())
            .min_w(0.0)
            .gap(METRICS.gap_xs)
            .padding(METRICS.gap_sm)
            .radius(p.k.radius.sm)
            .fill(p.bg_subtle())
            .border(1.0, p.border())
            .child(header)
            .child(
                text(receiver_line(receiver, summary.samples))
                    .key("devices-screen-receiver-health")
                    .font(p.k.ty.mono)
                    .color(p.text())
                    .wrap()
                    .w_full(),
            )
            .child(
                text(caps_line)
                    .font(p.k.ty.small)
                    .color(p.muted())
                    .wrap()
                    .w_full(),
            )
            .child(lane(
                "Bitrate (Mbps)",
                "devices-screen-waterfall-bitrate",
                &samples,
                |s| Some(s.bitrate_mbps),
                bitrate_scale,
                p,
            ))
            .child(lane(
                "Session FPS",
                "devices-screen-waterfall-fps",
                &samples,
                |s| Some(s.fps),
                fps_scale,
                p,
            ))
            .child(lane(
                "Control RTT (ms)",
                "devices-screen-waterfall-rtt",
                &samples,
                |s| s.rtt_ms,
                200.0,
                p,
            ))
            .child(
                text(stress_line)
                    .role("status")
                    .live_region(LiveRegion::Polite)
                    .font(p.k.ty.mono)
                    .color(p.text())
                    .wrap()
                    .w_full(),
            )
            .child(stress_controls(sv, p))
            .children(sv.waterfall.last_export.clone().map(|note| {
                text(note)
                    .key("devices-screen-flight-export-note")
                    .role("status")
                    .font(p.k.ty.small)
                    .color(p.muted())
                    .wrap()
                    .w_full()
            })),
    )
}

fn duration(ms: Option<f64>) -> String {
    ms.map_or_else(|| "—".into(), |value| format!("{value:.3} ms"))
}

fn receiver_line(receiver: Option<ReceiverHealth>, sample_count: usize) -> String {
    let Some(h) = receiver else {
        return if sample_count > 0 {
            "Receiver counters pending (session samples shown below)".into()
        } else {
            "Receiver statistics unavailable".into()
        };
    };
    let keyframe = match h.needs_keyframe {
        Some(true) => "waiting",
        Some(false) => "not needed",
        None => "—",
    };
    let submitted = h
        .session_submitted
        .map_or_else(|| "—".into(), |n| n.to_string());
    let fec = h
        .fec_recovered
        .map_or_else(|| "—".into(), |n| n.to_string());
    let d = h.drops;
    format!(
        "Submitted (last sample) {submitted} · GPU confirmed {} · FEC recovered {fec} · Keyframe {keyframe} · Reassembly to decode {} · Bridge GPU {}\nDrop events {} · incomplete {} · lost {} · suppressed {} · queue full {} · decode errors {} · surface {} · other {}",
        h.gpu_confirmed,
        duration(h.reassembly_to_decode_ms),
        duration(h.bridge_gpu_ms),
        d.total,
        d.incomplete,
        d.lost,
        d.suppressed,
        d.queue_full,
        d.decode_error,
        d.surface,
        d.other,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    #[allow(clippy::disallowed_methods, reason = "synthetic Rune draw timestamp")]
    fn receiver_hud_and_attempt_export_share_confirmations_and_reset_on_retry() {
        let mut sv = ScreenViewerState::default();
        let start = |sv: &mut ScreenViewerState| {
            sv.begin_connecting("peer".into(), "maybe".into(), "display".into(), true)
        };
        let attempt = start(&mut sv);
        assert!(attempt.snapshot()["receiver"].is_null());
        attempt.receiver().health = Some(ReceiverHealth::default());
        let line = receiver_line(attempt.receiver().snapshot(), 0);
        assert!(line.contains("GPU confirmed 0 · FEC recovered — · Keyframe —"));
        assert!(line.contains("Drop events 0"));
        let t = Instant::now();
        {
            let mut receiver = attempt.receiver();
            receiver.frames.begin(7, t, 100);
            assert_eq!(receiver.frames.accepted(7), None);
            let health = receiver.health.as_mut().expect("started");
            health.stats(5, 0, true, 2.125, 0.0);
            health.control_rtt_ms = Some(0.0);
            for stage in [
                "wire_reasm_incomplete",
                "wire_whole_frame_lost",
                "viewer_keyframe_wait_suppressed",
                "viewer_decode_queue_full",
                "viewer_decode_err",
                "viewer_surface_overwritten",
                "secret-detail",
            ] {
                health.record_drop(stage);
            }
        }
        assert_eq!(attempt.snapshot()["receiver"]["gpu_confirmed"], 0);
        assert!(!sv.can_send_input());
        assert_eq!(attempt.receiver().frames.complete(7, t, t), Some(100));
        assert_eq!(attempt.receiver().frames.complete(7, t, t), None);
        let line = receiver_line(attempt.receiver().snapshot(), 0);
        let export = &attempt.snapshot()["receiver"];
        assert!(line.contains(
            "Submitted (last sample) 5 · GPU confirmed 1 · FEC recovered 0 · Keyframe waiting"
        ));
        assert!(line.contains("Reassembly to decode 2.125 ms · Bridge GPU —"));
        assert!(line.contains("Drop events 7 · incomplete 1 · lost 1 · suppressed 1 · queue full 1 · decode errors 1 · surface 1 · other 1"));
        assert_eq!(export["gpu_confirmed"], 1);
        assert_eq!(export["session_submitted"], 5);
        assert_eq!(export["fec_recovered"], 0);
        assert_eq!(export["needs_keyframe"], true);
        assert_eq!(export["control_rtt_ms"], 0.0);
        assert_eq!(export["reassembly_to_decode_ms"], 2.125);
        assert!(export["bridge_gpu_ms"].is_null());
        assert_eq!(export["drops"]["total"], 7);
        assert!(!export.to_string().contains("secret-detail"));

        {
            let mut receiver = attempt.receiver();
            let health = receiver.health.as_mut().expect("started");
            health.stats(8, 3, false, f64::NAN, 1.25);
        }
        let updated = attempt.snapshot();
        assert_eq!(updated["receiver"]["gpu_confirmed"], 1);
        assert_eq!(updated["receiver"]["fec_recovered"], 3);
        assert_eq!(updated["receiver"]["needs_keyframe"], false);
        assert!(updated["receiver"]["reassembly_to_decode_ms"].is_null());
        assert_eq!(updated["receiver"]["bridge_gpu_ms"], 1.25);

        attempt.cancel();
        let retry = start(&mut sv);
        assert!(!sv.owns(&attempt));
        assert!(retry.snapshot()["receiver"].is_null());
        retry.receiver().health = Some(ReceiverHealth::default());
        assert_eq!(retry.snapshot()["receiver"]["gpu_confirmed"], 0);
        assert_eq!(retry.snapshot()["receiver"]["drops"]["total"], 0);
        assert!(retry.snapshot()["receiver"]["fec_recovered"].is_null());
        assert!(!sv.can_send_input());
        sv.reset(None);
        assert!(sv.attempt.is_none());
        assert!(sv.rtt_ms.is_none());
    }
}
