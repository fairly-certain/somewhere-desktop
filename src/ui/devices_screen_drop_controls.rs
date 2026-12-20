//! Tokenized interactive `PIFS` transfer progress pill, clickable lazy-mount pill, and
//! mount-manager popover overlaid cleanly as a sibling of `devices-screen-canvas`.

use rune::{Cursor, El, col, row, text};
use rune_kit::{Button, ButtonVariant};

use crate::screen_viewer::ScreenViewerState;
use crate::screen_viewer::file_drop::{
    ActiveScreenLazyMount, InflightScreenTransfer, file_count_phrase, format_byte_count,
    format_transfer_rate,
};
use crate::state::AppState;
use crate::theme::{METRICS, Paint};
use crate::ui::shared::status_pill;

/// Formats the primary progress pill readout for an active outgoing transfer.
#[must_use]
pub(crate) fn format_transfer_progress_label(
    transfer: &InflightScreenTransfer,
    extra_count: usize,
) -> String {
    let mut label = if transfer.total_bytes > 0 {
        let transferred = format_byte_count(transfer.bytes_transferred);
        let total = format_byte_count(transfer.total_bytes);
        if transfer.bytes_per_sec > 0 {
            format!(
                "{transferred} / {total} · {}",
                format_transfer_rate(transfer.bytes_per_sec)
            )
        } else {
            format!("{transferred} / {total}")
        }
    } else if transfer.total_files > 0 {
        format!(
            "Sending {}/{} files",
            transfer.files_completed, transfer.total_files
        )
    } else {
        "Preparing transfer...".to_owned()
    };
    if extra_count > 0 {
        label.push_str(&format!(" (+{extra_count} more)"));
    }
    label
}

/// Top-right live transfer progress pill with a local Cancel action.
fn transfer_progress_pill(sv: &ScreenViewerState, p: Paint) -> Option<El> {
    let (&transfer_id, transfer) = sv.file_drop.inflight_transfers.iter().next()?;
    let extra = sv.file_drop.inflight_transfers.len().saturating_sub(1);
    let label = format_transfer_progress_label(transfer, extra);
    let tone = p.info_colors();
    Some(
        row()
            .key("devices-transfer-progress-pill")
            .role("status")
            .items_center()
            .gap(METRICS.gap_sm)
            .fill(p.bg_panel())
            .border(1.0, tone.border)
            .radius(p.k.radius.md)
            .pl(METRICS.gap_md)
            .pr(METRICS.gap_xs)
            .py(METRICS.gap_xs)
            .child(text(label).font(p.k.ty.mono).color(p.text()))
            .child(
                Button::new("Cancel")
                    .variant(ButtonVariant::Neutral)
                    .on_press(move |s: &mut AppState| {
                        let _cancelled = s
                            .devices
                            .screen_viewer
                            .file_drop
                            .cancel_transfer(transfer_id);
                    })
                    .build(p.k)
                    .key("devices-transfer-cancel-btn")
                    .label("Cancel file transfer"),
            ),
    )
}

/// Formats the summary label shown on the clickable lazy-mount pill.
fn lazy_mount_pill_label(sv: &ScreenViewerState) -> Option<String> {
    let count = sv.file_drop.active_mounts.len();
    if count == 0 {
        return None;
    }
    let confirmed = sv
        .file_drop
        .active_mounts
        .values()
        .filter(|m| m.mount_confirmed)
        .count();
    Some(if confirmed == 0 {
        format!("Sharing {count} on demand")
    } else if confirmed == count {
        format!("Mounted {count}")
    } else {
        format!("Sharing {count} on demand ({confirmed} mounted)")
    })
}

/// Clickable pill toggled to open or close the mount-manager popover.
fn lazy_mount_pill(sv: &ScreenViewerState, p: Paint) -> Option<El> {
    let label = lazy_mount_pill_label(sv)?;
    let tone = p.info_colors();
    Some(
        row()
            .key("devices-lazy-mount-pill")
            .role("button")
            .label(label.clone())
            .cursor(Cursor::Pointer)
            .items_center()
            .gap(METRICS.gap_xs)
            .fill(p.bg_panel())
            .border(1.0, tone.border)
            .radius(p.k.radius.md)
            .px(METRICS.gap_md)
            .py(METRICS.gap_xs)
            .on_press(|s: &mut AppState| {
                s.devices.screen_viewer.file_drop.toggle_mount_popover();
            })
            .child(text(label).font(p.k.ty.small_medium).color(tone.fg)),
    )
}

fn mount_display_label(mount: &ActiveScreenLazyMount) -> String {
    match mount
        .mount_label
        .as_deref()
        .map(str::trim)
        .filter(|label| !label.is_empty())
    {
        Some(label) => label.to_owned(),
        None => format!("Share #{}", mount.transfer_id),
    }
}

/// Popover listing every active on-demand lazy mount with per-mount Unmount actions.
fn lazy_mount_popover(sv: &ScreenViewerState, p: Paint) -> Option<El> {
    if !sv.file_drop.mount_popover_open || sv.file_drop.active_mounts.is_empty() {
        return None;
    }
    let mut panel = col()
        .key("devices-lazy-mount-popover")
        .role("group")
        .label("Active on-demand shares")
        .w(METRICS.notice_info_w)
        .padding(METRICS.gap_sm)
        .gap(METRICS.gap_sm)
        .fill(p.bg_panel())
        .border(1.0, p.border_strong())
        .radius(p.k.radius.md)
        .child(
            text("Active on-demand shares")
                .font(p.card_title())
                .color(p.text()),
        );

    for (&transfer_id, mount) in &sv.file_drop.active_mounts {
        let title = mount_display_label(mount);
        let detail = format!(
            "{} · {}",
            file_count_phrase(mount.total_entries),
            format_byte_count(mount.total_bytes)
        );
        let (badge_label, badge_colors) = if mount.mount_confirmed {
            ("Mounted", p.success_colors())
        } else {
            ("On demand", p.info_colors())
        };
        let entry_row = row()
            .w_full()
            .min_w(0.0)
            .items_center()
            .gap(METRICS.gap_sm)
            .padding(METRICS.gap_sm)
            .radius(p.k.radius.sm)
            .fill(p.bg_subtle())
            .border(1.0, p.border())
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(METRICS.gap_xs)
                    .child(
                        text(title.clone())
                            .font(p.k.ty.small_medium)
                            .color(p.text())
                            .truncate(),
                    )
                    .child(text(detail).font(p.k.ty.mono).color(p.muted())),
            )
            .child(status_pill(badge_label, badge_colors, p))
            .child(
                Button::new("Unmount")
                    .variant(ButtonVariant::Neutral)
                    .on_press(move |s: &mut AppState| {
                        let _unmounted = s
                            .devices
                            .screen_viewer
                            .file_drop
                            .unmount_lazy_mount(transfer_id);
                    })
                    .build(p.k)
                    .key(format!("devices-lazy-unmount-{transfer_id}"))
                    .label(format!("Unmount {title}")),
            );
        panel = panel.child(entry_row);
    }

    Some(panel)
}

/// Top-right stack of interactive `PIFS` transfer progress, mount pill, and mount-manager
/// popover mounted as a sibling of `devices-screen-canvas`.
#[must_use]
pub(crate) fn file_drop_controls(sv: &ScreenViewerState, p: Paint) -> Option<El> {
    let progress = transfer_progress_pill(sv, p);
    let mount_pill = lazy_mount_pill(sv, p);
    let popover = lazy_mount_popover(sv, p);
    if progress.is_none() && mount_pill.is_none() && popover.is_none() {
        return None;
    }
    let mut stack = col()
        .absolute(0.0, METRICS.gap_sm)
        .w_full()
        .px(METRICS.gap_sm)
        .items_end()
        .gap(METRICS.gap_xs);
    if let Some(pill) = progress {
        stack = stack.child(pill);
    }
    if let Some(pill) = mount_pill {
        stack = stack.child(pill);
    }
    if let Some(pop) = popover {
        stack = stack.child(pop);
    }
    Some(stack)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use rune::{Env, Runtime};

    use super::*;
    use crate::screen_viewer::file_drop::{
        IncomingScreenDropSummary, ScreenFileDropEvent, ScreenFileDropEventKind,
        apply_screen_file_drop_event,
    };
    use crate::ui::view;

    fn runtime(state: AppState) -> Runtime<AppState> {
        let mut rt = Runtime::new(state, view, (METRICS.window_w, 1600.0), Env::new(true, 2.0));
        rt.frame(0.0);
        rt
    }

    fn click(rt: &mut Runtime<AppState>, key: &str) {
        let (x, y) = rt
            .find(key)
            .unwrap_or_else(|| panic!("missing element key {key}"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.016);
    }

    #[test]
    fn progress_pill_formats_rate_and_cancel_clicks_exact_transfer_id() {
        let mut state = AppState::scene_devices_screen();
        let attempt = state.devices.screen_viewer.begin_connecting(
            "peer".into(),
            "maybe".into(),
            "display".into(),
            true,
        );
        let attempt_id = attempt.id;
        let sink = state.devices.screen_viewer.file_drop.sink.clone();
        sink.set_cancel_hook(Arc::new(|id| id == 42));

        assert!(apply_screen_file_drop_event(
            &mut state,
            ScreenFileDropEvent {
                attempt_id,
                kind: ScreenFileDropEventKind::Progress {
                    transfer_id: 42,
                    files_completed: 1,
                    total_files: 3,
                    bytes_transferred: 2 * 1024 * 1024,
                    total_bytes: 8 * 1024 * 1024,
                    bytes_per_sec: 4 * 1024 * 1024,
                },
            },
        ));
        assert!(state.toast.is_none(), "progress ticks must not spam toasts");

        let mut rt = runtime(state);
        assert!(rt.find("devices-transfer-progress-pill").is_some());
        let a11y = rt.a11y_json();
        assert!(a11y.contains("2.0 MB / 8.0 MB"), "{a11y}");
        assert!(a11y.contains("4.0 MB/s"), "{a11y}");

        click(&mut rt, "devices-transfer-cancel-btn");
        assert_eq!(sink.recorded_cancels(), vec![42]);
        assert!(
            rt.state
                .devices
                .screen_viewer
                .file_drop
                .inflight_transfers
                .is_empty()
        );
        assert!(rt.find("devices-transfer-progress-pill").is_none());
    }

    #[test]
    fn lazy_mount_pill_opens_popover_and_unmounts_exact_sibling() {
        let mut state = AppState::scene_devices_screen();
        let attempt = state.devices.screen_viewer.begin_connecting(
            "peer".into(),
            "maybe".into(),
            "display".into(),
            true,
        );
        let attempt_id = attempt.id;
        let sink = state.devices.screen_viewer.file_drop.sink.clone();
        sink.set_unmount_hook(Arc::new(|_| true));

        assert!(apply_screen_file_drop_event(
            &mut state,
            ScreenFileDropEvent {
                attempt_id,
                kind: ScreenFileDropEventKind::LazyMountActive {
                    transfer_id: 101,
                    total_entries: 2,
                    total_bytes: 4096,
                    mount_confirmed: true,
                    mount_label: Some("Assets".into()),
                },
            },
        ));
        assert!(apply_screen_file_drop_event(
            &mut state,
            ScreenFileDropEvent {
                attempt_id,
                kind: ScreenFileDropEventKind::LazyMountActive {
                    transfer_id: 202,
                    total_entries: 1,
                    total_bytes: 2048,
                    mount_confirmed: false,
                    mount_label: Some("Notes".into()),
                },
            },
        ));

        let mut rt = runtime(state);
        assert!(rt.find("devices-lazy-mount-pill").is_some());
        assert!(rt.find("devices-lazy-mount-popover").is_none());

        click(&mut rt, "devices-lazy-mount-pill");
        assert!(rt.find("devices-lazy-mount-popover").is_some());
        assert!(rt.find("devices-lazy-unmount-101").is_some());
        assert!(rt.find("devices-lazy-unmount-202").is_some());
        let a11y = rt.a11y_json();
        assert!(a11y.contains("Assets"), "{a11y}");
        assert!(a11y.contains("Notes"), "{a11y}");
        assert!(a11y.contains("Mounted"), "{a11y}");
        assert!(a11y.contains("On demand"), "{a11y}");

        click(&mut rt, "devices-lazy-unmount-101");
        assert_eq!(sink.recorded_unmounts(), vec![101]);
        assert!(
            !rt.state
                .devices
                .screen_viewer
                .file_drop
                .active_mounts
                .contains_key(&101)
        );
        assert!(
            rt.state
                .devices
                .screen_viewer
                .file_drop
                .active_mounts
                .contains_key(&202)
        );
        assert!(rt.find("devices-lazy-mount-popover").is_some());

        click(&mut rt, "devices-lazy-unmount-202");
        assert_eq!(sink.recorded_unmounts(), vec![101, 202]);
        assert!(
            rt.state
                .devices
                .screen_viewer
                .file_drop
                .active_mounts
                .is_empty()
        );
        assert!(!rt.state.devices.screen_viewer.file_drop.mount_popover_open);
        assert!(rt.find("devices-lazy-mount-popover").is_none());
        assert!(rt.find("devices-lazy-mount-pill").is_none());
    }

    #[test]
    fn incoming_host_drop_events_update_status_and_ignore_stale_attempts() {
        let mut state = AppState::scene_devices_screen();
        let attempt = state.devices.screen_viewer.begin_connecting(
            "peer".into(),
            "maybe".into(),
            "display".into(),
            true,
        );
        let id = attempt.id;

        // Stale attempt must be ignored.
        assert!(!apply_screen_file_drop_event(
            &mut state,
            ScreenFileDropEvent {
                attempt_id: id + 1,
                kind: ScreenFileDropEventKind::IncomingHostDrop(
                    IncomingScreenDropSummary::EagerReceived {
                        transfer_id: 1,
                        total_entries: 1,
                        total_bytes: 1024,
                    },
                ),
            },
        ));
        assert!(state.toast.is_none());
        assert_eq!(state.devices.screen_viewer.file_drop.last_status, None);

        assert!(apply_screen_file_drop_event(
            &mut state,
            ScreenFileDropEvent {
                attempt_id: id,
                kind: ScreenFileDropEventKind::IncomingHostDrop(
                    IncomingScreenDropSummary::EagerReceived {
                        transfer_id: 1,
                        total_entries: 2,
                        total_bytes: 2048,
                    },
                ),
            },
        ));
        assert_eq!(
            state.toast.as_deref(),
            Some("Received 2 files (2.0 KB) from remote")
        );
        assert_eq!(
            state.devices.screen_viewer.file_drop.last_status.as_deref(),
            Some("Received 2 files (2.0 KB) from remote")
        );

        assert!(apply_screen_file_drop_event(
            &mut state,
            ScreenFileDropEvent {
                attempt_id: id,
                kind: ScreenFileDropEventKind::IncomingHostDrop(
                    IncomingScreenDropSummary::LazyMounted {
                        transfer_id: 2,
                        mount_label: "Remote Docs".into(),
                    },
                ),
            },
        ));
        assert_eq!(
            state.toast.as_deref(),
            Some("Mounted remote share (Remote Docs)")
        );

        assert!(apply_screen_file_drop_event(
            &mut state,
            ScreenFileDropEvent {
                attempt_id: id,
                kind: ScreenFileDropEventKind::IncomingHostDrop(
                    IncomingScreenDropSummary::LazyUnmounted { transfer_id: 2 },
                ),
            },
        ));
        assert_eq!(state.toast.as_deref(), Some("Remote share closed"));

        assert!(apply_screen_file_drop_event(
            &mut state,
            ScreenFileDropEvent {
                attempt_id: id,
                kind: ScreenFileDropEventKind::IncomingHostDrop(
                    IncomingScreenDropSummary::Failed {
                        transfer_id: 3,
                        error: "quota exceeded".into(),
                    },
                ),
            },
        ));
        assert_eq!(
            state.toast.as_deref(),
            Some("Incoming file drop failed: quota exceeded")
        );
    }
}
