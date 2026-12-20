//! Fail-closed viewer-side OS file drag-and-drop state, custody gate evaluation,
//! and attempt-fenced async `PIFS` status handling.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use super::file_drop_dispatch::ScreenFileDropSink;
use crate::screen_input::local_to_stream_norm;
use crate::screen_viewer::{ScreenViewerPhase, ScreenViewerState};
use crate::state::AppState;

/// Refusal reasons surfaced both in the canvas hover overlay and in drop-rejection toasts.
pub(crate) const REASON_LOCKDOWN_ACTIVE: &str = "Seat lockdown active — file drop disabled";
pub(crate) const REASON_LOCKDOWN_BUSY: &str = "Seat lockdown in progress — file drop disabled";
pub(crate) const REASON_NO_SESSION: &str = "No active screen session";
pub(crate) const REASON_RECONNECTING: &str = "Reconnecting — file drop disabled";
pub(crate) const REASON_AWAITING_VIDEO: &str = "Waiting for live video frame";
pub(crate) const REASON_VIEW_ONLY: &str = "View-only — file drop disabled";
pub(crate) const REASON_INPUT_PAUSED: &str = "Remote control paused — file drop disabled";
pub(crate) const REASON_SESSION_UNAVAILABLE: &str = "Session unavailable — file drop disabled";
pub(crate) const REASON_POINTER_LOCKED: &str = "Release pointer lock to drop files";
pub(crate) const REASON_RELAYED_LINK: &str =
    "Direct link required — file transfer disabled on relayed connection";
pub(crate) const REASON_EMPTY_PATHS: &str = "No files to send";
pub(crate) const REASON_NO_DROP_POINT: &str = "Drop position unavailable";
pub(crate) const REASON_OUTSIDE_VIDEO_RECT: &str = "Drop inside the video frame";
pub(crate) const REASON_NO_PEER: &str = "No connected remote screen peer";
pub(crate) const REASON_VIEWER_UNAVAILABLE: &str =
    "Live screen session is not connected for file transfer";

/// Outcome of evaluating every fail-closed gate for a file drag hover or drop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScreenFileDropDecision {
    Allowed { x_norm: u16, y_norm: u16 },
    Blocked(&'static str),
}

/// Live throttled progress snapshot for an active outgoing `PIFS` transfer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InflightScreenTransfer {
    pub(crate) transfer_id: u64,
    pub(crate) files_completed: u32,
    pub(crate) total_files: u32,
    pub(crate) bytes_transferred: u64,
    pub(crate) total_bytes: u64,
    pub(crate) bytes_per_sec: u64,
}

/// Active outgoing Rung 2 on-demand `PIFS` lazy mount surfaced in the mount-manager popover.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ActiveScreenLazyMount {
    pub(crate) transfer_id: u64,
    pub(crate) total_entries: usize,
    pub(crate) total_bytes: u64,
    pub(crate) mount_confirmed: bool,
    pub(crate) mount_label: Option<String>,
}

/// Summary of an incoming host-to-viewer `PIFS` event surfaced in status/toast text.
#[cfg(any(test, feature = "plugged-in-live"))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum IncomingScreenDropSummary {
    EagerReceived {
        transfer_id: u64,
        total_entries: usize,
        total_bytes: u64,
    },
    LazyMounted {
        transfer_id: u64,
        mount_label: String,
    },
    LazyUnmounted {
        transfer_id: u64,
    },
    Failed {
        transfer_id: u64,
        error: String,
    },
}

/// Async lifecycle event emitted for an in-flight `PIFS` file drop or incoming host drop.
#[cfg(any(test, feature = "plugged-in-live"))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ScreenFileDropEventKind {
    Progress {
        transfer_id: u64,
        files_completed: u32,
        total_files: u32,
        bytes_transferred: u64,
        total_bytes: u64,
        bytes_per_sec: u64,
    },
    EagerCompleted {
        transfer_id: u64,
        total_entries: usize,
        total_bytes: u64,
    },
    LazyMountActive {
        transfer_id: u64,
        total_entries: usize,
        total_bytes: u64,
        mount_confirmed: bool,
        mount_label: Option<String>,
    },
    LazyMountClosed {
        transfer_id: u64,
        reason: String,
    },
    Rejected {
        transfer_id: u64,
        reason: String,
    },
    Unsupported {
        transfer_id: u64,
        message: String,
    },
    Failed {
        transfer_id: u64,
        error: String,
    },
    IncomingHostDrop(IncomingScreenDropSummary),
}

/// Result of applying an attempt-fenced [`ScreenFileDropEvent`].
#[cfg(any(test, feature = "plugged-in-live"))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DropEventApplyResult {
    /// Attempt ID was missing or stale; state was untouched.
    Ignored,
    /// State updated silently (e.g. throttled progress tick without toast spam).
    UpdatedSilent,
    /// State updated with a human-facing status and toast message.
    UpdatedToast(String),
}

/// Attempt-fenced wrapper around [`ScreenFileDropEventKind`].
#[cfg(any(test, feature = "plugged-in-live"))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ScreenFileDropEvent {
    pub(crate) attempt_id: u64,
    pub(crate) kind: ScreenFileDropEventKind,
}

/// UI hover state, live weak dispatch sink, active transfers, lazy mounts, and async `PIFS`
/// transfer status owned by [`ScreenViewerState`].
#[derive(Debug, Clone, Default)]
pub(crate) struct ScreenFileDropState {
    pub(crate) hover_active: bool,
    pub(crate) hover_blocked_reason: Option<&'static str>,
    pub(crate) hover_file_count: usize,
    pub(crate) sink: ScreenFileDropSink,
    pub(crate) inflight_transfers: BTreeMap<u64, InflightScreenTransfer>,
    pub(crate) active_mounts: BTreeMap<u64, ActiveScreenLazyMount>,
    pub(crate) mount_popover_open: bool,
    pub(crate) last_status: Option<String>,
}

impl ScreenFileDropState {
    /// Updates hover state from a freshly evaluated gate decision.
    /// Returns `true` only when visible overlay state changed (so moves stay `live_only`).
    pub(crate) fn set_hover(
        &mut self,
        file_count: usize,
        decision: ScreenFileDropDecision,
    ) -> bool {
        let next_reason = match decision {
            ScreenFileDropDecision::Allowed { .. } => None,
            ScreenFileDropDecision::Blocked(reason) => Some(reason),
        };
        let changed = !self.hover_active
            || self.hover_blocked_reason != next_reason
            || self.hover_file_count != file_count;
        self.hover_active = true;
        self.hover_blocked_reason = next_reason;
        self.hover_file_count = file_count;
        changed
    }

    /// Clears hover state. Returns `true` only when an active hover was dismissed.
    pub(crate) fn clear_hover(&mut self) -> bool {
        let was_active =
            self.hover_active || self.hover_blocked_reason.is_some() || self.hover_file_count != 0;
        self.hover_active = false;
        self.hover_blocked_reason = None;
        self.hover_file_count = 0;
        was_active
    }

    /// Detaches any weak viewer handle and clears hover, lazy-mount counts, and status text.
    pub(crate) fn reset_and_detach(&mut self) {
        self.sink.detach_live();
        *self = Self::default();
    }

    /// Replaces the sink for a newly negotiated session and clears stale drop state.
    #[cfg(feature = "plugged-in-live")]
    pub(crate) fn reset_with_sink(&mut self, sink: ScreenFileDropSink) {
        self.sink.detach_live();
        *self = Self {
            sink,
            ..Self::default()
        };
    }

    /// Records a failure/unavailable status without mutating active lazy-mount count.
    pub(crate) fn record_unavailable(&mut self) -> String {
        let message = format!("File drop failed: {REASON_VIEWER_UNAVAILABLE}");
        self.last_status = Some(message.clone());
        message
    }

    /// Records that a drop was handed off to the live viewer transport.
    pub(crate) fn record_sending(&mut self, message: String) {
        self.last_status = Some(message);
    }

    /// Requests cancellation of an in-flight outgoing transfer via the live sink.
    /// Removes the transfer locally once the sink confirms cancellation.
    pub(crate) fn cancel_transfer(&mut self, transfer_id: u64) -> bool {
        let cancelled = self.sink.cancel_transfer(transfer_id);
        if cancelled {
            let _ = self.inflight_transfers.remove(&transfer_id);
            self.last_status = Some("Cancelling file transfer...".into());
        }
        cancelled
    }

    /// Requests unmount/revocation of an active outgoing lazy mount via the live sink.
    /// Removes the mount locally and closes the popover when empty once confirmed.
    pub(crate) fn unmount_lazy_mount(&mut self, transfer_id: u64) -> bool {
        let unmounted = self.sink.unmount_lazy_mount(transfer_id);
        if unmounted {
            let _ = self.active_mounts.remove(&transfer_id);
            if self.active_mounts.is_empty() {
                self.mount_popover_open = false;
            }
            self.last_status = Some("Unmounting shared files...".into());
        }
        unmounted
    }

    /// Toggles the active lazy-mount manager popover (always closed when empty).
    pub(crate) fn toggle_mount_popover(&mut self) {
        if self.active_mounts.is_empty() {
            self.mount_popover_open = false;
        } else {
            self.mount_popover_open = !self.mount_popover_open;
        }
    }

    /// Applies an async `PIFS` event strictly when `event.attempt_id` matches
    /// `current_attempt_id`.
    #[cfg(any(test, feature = "plugged-in-live"))]
    pub(crate) fn apply_event(
        &mut self,
        current_attempt_id: Option<u64>,
        event: ScreenFileDropEvent,
    ) -> DropEventApplyResult {
        let Some(current) = current_attempt_id else {
            return DropEventApplyResult::Ignored;
        };
        if current != event.attempt_id {
            return DropEventApplyResult::Ignored;
        }
        let message = match event.kind {
            ScreenFileDropEventKind::Progress {
                transfer_id,
                files_completed,
                total_files,
                bytes_transferred,
                total_bytes,
                bytes_per_sec,
            } => {
                self.inflight_transfers.insert(
                    transfer_id,
                    InflightScreenTransfer {
                        transfer_id,
                        files_completed,
                        total_files,
                        bytes_transferred,
                        total_bytes,
                        bytes_per_sec,
                    },
                );
                return DropEventApplyResult::UpdatedSilent;
            }
            ScreenFileDropEventKind::EagerCompleted {
                transfer_id,
                total_entries,
                total_bytes,
            } => {
                let _ = self.inflight_transfers.remove(&transfer_id);
                format!(
                    "Sent {} ({})",
                    file_count_phrase(total_entries),
                    format_byte_count(total_bytes)
                )
            }
            ScreenFileDropEventKind::LazyMountActive {
                transfer_id,
                total_entries,
                total_bytes,
                mount_confirmed,
                mount_label,
            } => {
                let _ = self.inflight_transfers.remove(&transfer_id);
                self.active_mounts.insert(
                    transfer_id,
                    ActiveScreenLazyMount {
                        transfer_id,
                        total_entries,
                        total_bytes,
                        mount_confirmed,
                        mount_label: mount_label.clone(),
                    },
                );
                let entries = file_count_phrase(total_entries);
                let bytes = format_byte_count(total_bytes);
                if mount_confirmed {
                    let trimmed_label = mount_label
                        .as_deref()
                        .map(str::trim)
                        .filter(|label| !label.is_empty() && *label != "Plugged-In Share");
                    match trimmed_label {
                        Some(label) => format!("Mounted {entries} ({bytes}) ({label})"),
                        None => format!("Mounted {entries} ({bytes})"),
                    }
                } else {
                    format!("Sharing {entries} on demand ({bytes})")
                }
            }
            ScreenFileDropEventKind::LazyMountClosed {
                transfer_id,
                reason,
            } => {
                let _ = self.active_mounts.remove(&transfer_id);
                if self.active_mounts.is_empty() {
                    self.mount_popover_open = false;
                }
                format!("On-demand share closed ({reason})")
            }
            ScreenFileDropEventKind::Rejected {
                transfer_id,
                reason,
            } => {
                let _ = self.inflight_transfers.remove(&transfer_id);
                format!("File drop rejected: {reason}")
            }
            ScreenFileDropEventKind::Unsupported {
                transfer_id,
                message,
            } => {
                let _ = self.inflight_transfers.remove(&transfer_id);
                format!("File transfer unsupported: {message}")
            }
            ScreenFileDropEventKind::Failed { transfer_id, error } => {
                let _ = self.inflight_transfers.remove(&transfer_id);
                format!("File drop failed: {error}")
            }
            ScreenFileDropEventKind::IncomingHostDrop(summary) => match summary {
                IncomingScreenDropSummary::EagerReceived {
                    total_entries,
                    total_bytes,
                    ..
                } => format!(
                    "Received {} ({}) from remote",
                    file_count_phrase(total_entries),
                    format_byte_count(total_bytes)
                ),
                IncomingScreenDropSummary::LazyMounted { mount_label, .. } => {
                    let trimmed = mount_label.trim();
                    if trimmed.is_empty() {
                        "Mounted remote share".into()
                    } else {
                        format!("Mounted remote share ({trimmed})")
                    }
                }
                IncomingScreenDropSummary::LazyUnmounted { .. } => "Remote share closed".into(),
                IncomingScreenDropSummary::Failed { error, .. } => {
                    format!("Incoming file drop failed: {error}")
                }
            },
        };
        self.last_status = Some(message.clone());
        DropEventApplyResult::UpdatedToast(message)
    }
}

/// Applies an async `PIFS` status event to [`AppState`] if its `attempt_id` is still current.
/// Returns `true` when state changed (including silent progress updates).
#[cfg(any(test, feature = "plugged-in-live"))]
pub(crate) fn apply_screen_file_drop_event(
    state: &mut AppState,
    event: ScreenFileDropEvent,
) -> bool {
    let current = state.devices.screen_viewer.attempt_id();
    match state
        .devices
        .screen_viewer
        .file_drop
        .apply_event(current, event)
    {
        DropEventApplyResult::Ignored => false,
        DropEventApplyResult::UpdatedSilent => true,
        DropEventApplyResult::UpdatedToast(message) => {
            state.set_toast(message);
            true
        }
    }
}

/// Evaluates all fail-closed custody, session, relay, path, and spatial gates for a file drag.
///
/// Callers must additionally check `sv.attempt_id() == owner` before calling so stale drags
/// from a superseded session are silently discarded without mutating state.
#[must_use]
pub(crate) fn evaluate_screen_file_drop(
    state: &AppState,
    paths: &[PathBuf],
    drop_point: Option<(f32, f32)>,
) -> ScreenFileDropDecision {
    let lockdown = &state.devices.custody.lockdown;
    if lockdown.locked {
        return ScreenFileDropDecision::Blocked(REASON_LOCKDOWN_ACTIVE);
    }
    if lockdown.busy {
        return ScreenFileDropDecision::Blocked(REASON_LOCKDOWN_BUSY);
    }

    let sv = &state.devices.screen_viewer;
    if let Some(reason) = session_input_block_reason(sv) {
        return ScreenFileDropDecision::Blocked(reason);
    }
    if sv.capture.is_pointer_locked() {
        return ScreenFileDropDecision::Blocked(REASON_POINTER_LOCKED);
    }
    if sv.route.is_capped_recovery() {
        return ScreenFileDropDecision::Blocked(REASON_RELAYED_LINK);
    }
    if paths.is_empty() {
        return ScreenFileDropDecision::Blocked(REASON_EMPTY_PATHS);
    }
    let Some((x, y)) = drop_point else {
        return ScreenFileDropDecision::Blocked(REASON_NO_DROP_POINT);
    };
    let Some((_nx, _ny, x_norm, y_norm)) = local_to_stream_norm(
        x,
        y,
        sv.viewport_size[0],
        sv.viewport_size[1],
        sv.width,
        sv.height,
    ) else {
        return ScreenFileDropDecision::Blocked(REASON_OUTSIDE_VIDEO_RECT);
    };
    if sv
        .peer_daemon
        .as_deref()
        .is_none_or(|peer| peer.trim().is_empty())
    {
        return ScreenFileDropDecision::Blocked(REASON_NO_PEER);
    }

    ScreenFileDropDecision::Allowed { x_norm, y_norm }
}

fn session_input_block_reason(sv: &ScreenViewerState) -> Option<&'static str> {
    if sv.can_send_input() {
        return None;
    }
    let phase = sv.effective_phase();
    Some(
        if !sv.active
            || matches!(
                phase,
                ScreenViewerPhase::Idle | ScreenViewerPhase::Terminal { .. }
            )
        {
            REASON_NO_SESSION
        } else if matches!(phase, ScreenViewerPhase::Reconnecting { .. }) {
            REASON_RECONNECTING
        } else if !sv.allow_input {
            REASON_VIEW_ONLY
        } else if sv.input_paused {
            REASON_INPUT_PAUSED
        } else if sv.connecting
            || !sv.first_visible_frame_presented()
            || sv.width == 0
            || sv.height == 0
        {
            REASON_AWAITING_VIDEO
        } else {
            REASON_SESSION_UNAVAILABLE
        },
    )
}

pub(crate) fn file_count_phrase(count: usize) -> String {
    if count == 1 {
        "1 file".into()
    } else {
        format!("{count} files")
    }
}

/// Formats a byte count cleanly for status, popover, and toast text.
#[must_use]
pub(crate) fn format_byte_count(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if (bytes as f64) < MB {
        format!("{:.1} KB", bytes as f64 / KB)
    } else if (bytes as f64) < GB {
        format!("{:.1} MB", bytes as f64 / MB)
    } else {
        format!("{:.1} GB", bytes as f64 / GB)
    }
}

/// Formats a transfer throughput value for the live progress pill.
#[must_use]
pub(crate) fn format_transfer_rate(bytes_per_sec: u64) -> String {
    format!("{}/s", format_byte_count(bytes_per_sec))
}

/// Concise human-facing summary for an in-flight file-drop dispatch toast.
#[must_use]
pub(crate) fn sending_drop_toast(paths: &[PathBuf], peer_label: &str) -> String {
    let target = if peer_label.trim().is_empty() {
        "remote peer"
    } else {
        peer_label
    };
    if paths.len() == 1
        && let Some(name) = paths[0]
            .file_name()
            .and_then(|n| Path::new(n).to_str())
            .filter(|n| !n.is_empty())
    {
        format!("Sending {name} to {target}")
    } else {
        format!("Sending {} to {target}", file_count_phrase(paths.len()))
    }
}

#[cfg(test)]
mod tests {
    use plugged_in_protocol::CarrierTier;

    use super::*;
    use crate::link_hud::LinkRoute;

    fn sample_paths() -> Vec<PathBuf> {
        vec![PathBuf::from("/tmp/report.pdf")]
    }

    #[test]
    fn evaluate_screen_file_drop_checks_every_fail_closed_gate() {
        let mut state = AppState::scene_devices_screen();
        let center = Some((420.0, 230.0));
        let paths = sample_paths();

        assert!(matches!(
            evaluate_screen_file_drop(&state, &paths, center),
            ScreenFileDropDecision::Allowed { x_norm, y_norm }
                if x_norm.abs_diff(32768) <= 1 && y_norm.abs_diff(32768) <= 1
        ));

        // Lockdown (locked & busy)
        state.devices.custody.lockdown.locked = true;
        assert_eq!(
            evaluate_screen_file_drop(&state, &paths, center),
            ScreenFileDropDecision::Blocked(REASON_LOCKDOWN_ACTIVE)
        );
        state.devices.custody.lockdown.locked = false;
        state.devices.custody.lockdown.busy = true;
        assert_eq!(
            evaluate_screen_file_drop(&state, &paths, center),
            ScreenFileDropDecision::Blocked(REASON_LOCKDOWN_BUSY)
        );
        state.devices.custody.lockdown.busy = false;

        // Reconnecting / ViewOnly / input_paused / pre-first-frame
        state
            .devices
            .screen_viewer
            .mark_reconnecting(1, 3, None, None);
        assert_eq!(
            evaluate_screen_file_drop(&state, &paths, center),
            ScreenFileDropDecision::Blocked(REASON_RECONNECTING)
        );
        state.devices.screen_viewer.phase = ScreenViewerPhase::Live;
        state.devices.screen_viewer.connecting = false;

        state.devices.screen_viewer.allow_input = false;
        assert_eq!(
            evaluate_screen_file_drop(&state, &paths, center),
            ScreenFileDropDecision::Blocked(REASON_VIEW_ONLY)
        );
        state.devices.screen_viewer.allow_input = true;

        state.devices.screen_viewer.set_input_paused(true);
        assert_eq!(
            evaluate_screen_file_drop(&state, &paths, center),
            ScreenFileDropDecision::Blocked(REASON_INPUT_PAUSED)
        );
        state.devices.screen_viewer.set_input_paused(false);

        state.devices.screen_viewer.frames_rendered = 0;
        assert_eq!(
            evaluate_screen_file_drop(&state, &paths, center),
            ScreenFileDropDecision::Blocked(REASON_AWAITING_VIDEO)
        );
        state.devices.screen_viewer.frames_rendered = 60;

        // Relayed / HardNoRelay
        state.devices.screen_viewer.route = LinkRoute::new(CarrierTier::TailscaleRelay, false);
        assert_eq!(
            evaluate_screen_file_drop(&state, &paths, center),
            ScreenFileDropDecision::Blocked(REASON_RELAYED_LINK)
        );
        state.devices.screen_viewer.route = LinkRoute::default();

        // Empty paths & missing drop point
        assert_eq!(
            evaluate_screen_file_drop(&state, &[], center),
            ScreenFileDropDecision::Blocked(REASON_EMPTY_PATHS)
        );
        assert_eq!(
            evaluate_screen_file_drop(&state, &paths, None),
            ScreenFileDropDecision::Blocked(REASON_NO_DROP_POINT)
        );

        // Letterbox / pillarbox margins are rejected, never clamped.
        state.devices.screen_viewer.viewport_size = [800.0, 1000.0];
        assert_eq!(
            evaluate_screen_file_drop(&state, &paths, Some((400.0, 100.0))),
            ScreenFileDropDecision::Blocked(REASON_OUTSIDE_VIDEO_RECT)
        );
        assert_eq!(
            evaluate_screen_file_drop(&state, &paths, Some((400.0, 900.0))),
            ScreenFileDropDecision::Blocked(REASON_OUTSIDE_VIDEO_RECT)
        );
        assert!(matches!(
            evaluate_screen_file_drop(&state, &paths, Some((400.0, 500.0))),
            ScreenFileDropDecision::Allowed { .. }
        ));
    }

    #[test]
    fn hover_state_reports_change_only_on_visible_transitions() {
        let mut drop_state = ScreenFileDropState::default();
        assert!(!drop_state.clear_hover());
        assert!(drop_state.set_hover(
            2,
            ScreenFileDropDecision::Allowed {
                x_norm: 1,
                y_norm: 2
            }
        ));
        assert!(!drop_state.set_hover(
            2,
            ScreenFileDropDecision::Allowed {
                x_norm: 99,
                y_norm: 88
            }
        ));
        assert!(drop_state.set_hover(
            2,
            ScreenFileDropDecision::Blocked(REASON_OUTSIDE_VIDEO_RECT)
        ));
        assert!(!drop_state.set_hover(
            2,
            ScreenFileDropDecision::Blocked(REASON_OUTSIDE_VIDEO_RECT)
        ));
        assert!(drop_state.set_hover(
            1,
            ScreenFileDropDecision::Blocked(REASON_OUTSIDE_VIDEO_RECT)
        ));
        assert!(drop_state.clear_hover());
        assert!(!drop_state.clear_hover());
    }

    #[test]
    fn apply_event_fences_stale_attempts_and_tracks_progress_and_mounts() {
        let mut ds = ScreenFileDropState::default();
        assert_eq!(
            ds.apply_event(
                Some(10),
                ScreenFileDropEvent {
                    attempt_id: 9,
                    kind: ScreenFileDropEventKind::EagerCompleted {
                        transfer_id: 1,
                        total_entries: 1,
                        total_bytes: 2048,
                    },
                },
            ),
            DropEventApplyResult::Ignored
        );
        assert_eq!(
            ds.apply_event(
                None,
                ScreenFileDropEvent {
                    attempt_id: 0,
                    kind: ScreenFileDropEventKind::Failed {
                        transfer_id: 1,
                        error: "boom".into(),
                    },
                },
            ),
            DropEventApplyResult::Ignored
        );

        assert_eq!(
            ds.apply_event(
                Some(10),
                ScreenFileDropEvent {
                    attempt_id: 10,
                    kind: ScreenFileDropEventKind::Progress {
                        transfer_id: 1,
                        files_completed: 1,
                        total_files: 2,
                        bytes_transferred: 1024,
                        total_bytes: 2048,
                        bytes_per_sec: 4096,
                    },
                },
            ),
            DropEventApplyResult::UpdatedSilent
        );
        assert_eq!(ds.inflight_transfers.len(), 1);
        assert_eq!(ds.last_status, None);

        let eager = ds.apply_event(
            Some(10),
            ScreenFileDropEvent {
                attempt_id: 10,
                kind: ScreenFileDropEventKind::EagerCompleted {
                    transfer_id: 1,
                    total_entries: 2,
                    total_bytes: 2048,
                },
            },
        );
        assert_eq!(
            eager,
            DropEventApplyResult::UpdatedToast("Sent 2 files (2.0 KB)".into())
        );
        assert!(ds.inflight_transfers.is_empty());

        let lazy = ds.apply_event(
            Some(10),
            ScreenFileDropEvent {
                attempt_id: 10,
                kind: ScreenFileDropEventKind::LazyMountActive {
                    transfer_id: 2,
                    total_entries: 1,
                    total_bytes: 512,
                    mount_confirmed: false,
                    mount_label: None,
                },
            },
        );
        assert_eq!(
            lazy,
            DropEventApplyResult::UpdatedToast("Sharing 1 file on demand (512 B)".into())
        );
        assert_eq!(ds.active_mounts.len(), 1);

        let mounted_default = ds.apply_event(
            Some(10),
            ScreenFileDropEvent {
                attempt_id: 10,
                kind: ScreenFileDropEventKind::LazyMountActive {
                    transfer_id: 3,
                    total_entries: 2,
                    total_bytes: 2048,
                    mount_confirmed: true,
                    mount_label: Some("Plugged-In Share".into()),
                },
            },
        );
        assert_eq!(
            mounted_default,
            DropEventApplyResult::UpdatedToast("Mounted 2 files (2.0 KB)".into())
        );
        assert_eq!(ds.active_mounts.len(), 2);

        let mounted_empty = ds.apply_event(
            Some(10),
            ScreenFileDropEvent {
                attempt_id: 10,
                kind: ScreenFileDropEventKind::LazyMountActive {
                    transfer_id: 4,
                    total_entries: 1,
                    total_bytes: 1024,
                    mount_confirmed: true,
                    mount_label: Some("   ".into()),
                },
            },
        );
        assert_eq!(
            mounted_empty,
            DropEventApplyResult::UpdatedToast("Mounted 1 file (1.0 KB)".into())
        );
        assert_eq!(ds.active_mounts.len(), 3);

        let mounted_custom = ds.apply_event(
            Some(10),
            ScreenFileDropEvent {
                attempt_id: 10,
                kind: ScreenFileDropEventKind::LazyMountActive {
                    transfer_id: 5,
                    total_entries: 3,
                    total_bytes: 4096,
                    mount_confirmed: true,
                    mount_label: Some("Design Assets".into()),
                },
            },
        );
        assert_eq!(
            mounted_custom,
            DropEventApplyResult::UpdatedToast("Mounted 3 files (4.0 KB) (Design Assets)".into())
        );
        assert_eq!(ds.active_mounts.len(), 4);

        ds.toggle_mount_popover();
        assert!(ds.mount_popover_open);

        let closed = ds.apply_event(
            Some(10),
            ScreenFileDropEvent {
                attempt_id: 10,
                kind: ScreenFileDropEventKind::LazyMountClosed {
                    transfer_id: 2,
                    reason: "revoked".into(),
                },
            },
        );
        assert_eq!(
            closed,
            DropEventApplyResult::UpdatedToast("On-demand share closed (revoked)".into())
        );
        assert_eq!(ds.active_mounts.len(), 3);
        assert!(ds.mount_popover_open);

        for id in [3, 4, 5] {
            let _ = ds.apply_event(
                Some(10),
                ScreenFileDropEvent {
                    attempt_id: 10,
                    kind: ScreenFileDropEventKind::LazyMountClosed {
                        transfer_id: id,
                        reason: "done".into(),
                    },
                },
            );
        }
        assert!(ds.active_mounts.is_empty());
        assert!(!ds.mount_popover_open);

        assert_eq!(
            ds.apply_event(
                Some(10),
                ScreenFileDropEvent {
                    attempt_id: 10,
                    kind: ScreenFileDropEventKind::Progress {
                        transfer_id: 8,
                        files_completed: 0,
                        total_files: 1,
                        bytes_transferred: 0,
                        total_bytes: 100,
                        bytes_per_sec: 0,
                    },
                },
            ),
            DropEventApplyResult::UpdatedSilent
        );
        assert_eq!(
            ds.apply_event(
                Some(10),
                ScreenFileDropEvent {
                    attempt_id: 10,
                    kind: ScreenFileDropEventKind::Rejected {
                        transfer_id: 8,
                        reason: "view-only session".into(),
                    },
                },
            ),
            DropEventApplyResult::UpdatedToast("File drop rejected: view-only session".into())
        );
        assert!(ds.inflight_transfers.is_empty());

        assert_eq!(
            ds.apply_event(
                Some(10),
                ScreenFileDropEvent {
                    attempt_id: 10,
                    kind: ScreenFileDropEventKind::Unsupported {
                        transfer_id: 9,
                        message: "legacy peer".into(),
                    },
                },
            ),
            DropEventApplyResult::UpdatedToast("File transfer unsupported: legacy peer".into())
        );

        let mut app_state = AppState::scene_devices_screen();
        let attempt = app_state.devices.screen_viewer.begin_connecting(
            "peer".into(),
            "maybe".into(),
            "display".into(),
            true,
        );
        assert!(!apply_screen_file_drop_event(
            &mut app_state,
            ScreenFileDropEvent {
                attempt_id: attempt.id + 1,
                kind: ScreenFileDropEventKind::Failed {
                    transfer_id: 10,
                    error: "stale".into(),
                },
            },
        ));
        assert!(apply_screen_file_drop_event(
            &mut app_state,
            ScreenFileDropEvent {
                attempt_id: attempt.id,
                kind: ScreenFileDropEventKind::Failed {
                    transfer_id: 10,
                    error: "network lost".into(),
                },
            },
        ));
        assert_eq!(
            app_state.toast.as_deref(),
            Some("File drop failed: network lost")
        );
    }
}
