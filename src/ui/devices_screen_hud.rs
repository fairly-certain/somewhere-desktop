//! Screen viewer link chrome (ADR-006): carrier tier badge, `Relayed · Low-Bandwidth` pill,
//! and the toggleable 10 Hz Live Waterfall & Stress Suite HUD.

use rune::{El, LiveRegion, col, el, row, text};
use rune_kit::{Button, ButtonVariant};

use plugged_in_protocol::StressPreset;

use crate::backend::{BackendCommand, SeatCommand};
use crate::link_hud::{
    CAPPED_RECOVERY_MAX_FPS, CAPPED_RECOVERY_MAX_MBPS, CarrierTier, LinkRoute, STRESS_PRESETS,
    WaterfallSample, stress_preset_label,
};
use crate::screen_viewer::ScreenViewerState;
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

/// Header button toggling the waterfall HUD.
#[must_use]
pub(crate) fn waterfall_toggle(sv: &ScreenViewerState, p: Paint) -> El {
    let (label, a11y) = if sv.waterfall.visible {
        (
            "Hide Waterfall",
            "Hide the 10 Hz live waterfall and stress HUD",
        )
    } else {
        (
            "Waterfall HUD",
            "Show the 10 Hz live waterfall and stress HUD",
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
    s.set_toast(format!("Stress preset {} started", preset.as_str()));
}

fn stop_stress(s: &mut AppState) {
    let directive = s.devices.screen_viewer.waterfall.stop_stress();
    if let Some(worker) = &s.backend {
        worker.send(BackendCommand::DeviceSeat(SeatCommand::Stress(directive)));
    }
    s.set_toast("Stress stopped");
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

/// Stress Suite presets (`path_roam`, `netem_loss_2pct`, `abr_keyframe_sweep`), stop, and
/// flight-recorder bundle export.
fn stress_controls(sv: &ScreenViewerState, p: Paint) -> El {
    let running = sv.waterfall.stress;
    let mut controls = row()
        .key("devices-screen-stress-controls")
        .role("group")
        .label("Stress presets")
        .w_full()
        .min_w(0.0)
        .items_center()
        .flex_wrap()
        .gap(METRICS.gap_xs);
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
                    "Run the {} stress preset ({})",
                    stress_preset_label(preset),
                    preset.as_str()
                )),
        );
    }
    controls
        .child(
            Button::new("Stop Stress")
                .variant(ButtonVariant::Outline)
                .disabled(running.is_none())
                .on_press(stop_stress)
                .build(p.k)
                .key("devices-screen-stress-stop")
                .label("Stop the running stress preset"),
        )
        .child(
            Button::new("Export Flight Bundle")
                .variant(ButtonVariant::Neutral)
                .on_press(export_flight_bundle)
                .build(p.k)
                .key("devices-screen-flight-export")
                .label("Export the flight-recorder bundle as JSON"),
        )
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
    metric: fn(&WaterfallSample) -> f64,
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
            el().size(BAR_W, bar_height(metric(sample), full_scale))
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

/// 10 Hz Live Waterfall & Stress Suite HUD (hidden until toggled).
#[must_use]
pub(crate) fn waterfall_panel(sv: &ScreenViewerState, p: Paint) -> Option<El> {
    if !sv.waterfall.visible {
        return None;
    }
    let samples: Vec<WaterfallSample> = sv.waterfall.samples().copied().collect();
    let summary = sv.waterfall.summary();
    let capped = sv.route.capped_recovery();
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
            "CappedRecovery on: ≤ {CAPPED_RECOVERY_MAX_MBPS:.1} Mbps · ≤ {CAPPED_RECOVERY_MAX_FPS:.0} fps · 0.0 Mbps idle skip · clipboard paused (HardNoRelay)"
        )
    } else {
        "CappedRecovery off (direct carrier)".to_owned()
    };
    let stress_line = format!(
        "{} bins @ 10 Hz · fps avg {:.1} · peak {:.2} Mbps · RTT p50 {:.1} / p99 {:.1} ms · idle bins {} · cap breaches {}",
        summary.samples,
        summary.fps_mean,
        summary.bitrate_peak_mbps,
        summary.rtt_p50_ms,
        summary.rtt_p99_ms,
        summary.idle_bins,
        summary.cap_breaches,
    );
    let verdict = if summary.cap_breaches == 0 {
        status_pill("Caps Held", p.success_colors(), p)
    } else {
        status_pill("Cap Breach", p.danger_colors(), p)
    };

    let mut header = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .flex_wrap()
        .gap(METRICS.gap_sm)
        .child(
            text("Live Waterfall & Stress Suite")
                .font(p.detail_title())
                .color(p.text())
                .grow(1.0),
        )
        .child(carrier_badge(sv, p));
    if let Some(pill) = relayed_pill(sv.route, p) {
        header = header.child(pill);
    }
    header = header.child(verdict);

    Some(
        col()
            .key("devices-screen-waterfall-hud")
            .role("region")
            .label("Live waterfall and stress HUD")
            .w_full()
            .min_w(0.0)
            .gap(METRICS.gap_xs)
            .padding(METRICS.gap_sm)
            .radius(p.k.radius.sm)
            .fill(p.bg_subtle())
            .border(1.0, p.border())
            .child(header)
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
                |s| s.bitrate_mbps,
                bitrate_scale,
                p,
            ))
            .child(lane(
                "Frame rate (fps)",
                "devices-screen-waterfall-fps",
                &samples,
                |s| s.fps,
                fps_scale,
                p,
            ))
            .child(lane(
                "RTT (ms)",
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
