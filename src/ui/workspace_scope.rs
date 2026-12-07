//! Unified page-header workspace scope control shared across Overview, Machines, and Operations.

use rune::{El, Tx, row, text};
use rune_kit::{Placement, SegmentedControl, Select, SelectAppearance};

use crate::state::{AppState, Section};
use crate::theme::{METRICS, Paint};

const ALL_WORKSPACES_LABEL: &str = "All workspaces";
const MAX_SEGMENTED_WORKSPACES: usize = 3;
const MAX_SEGMENTED_LABEL_LEN: usize = 14;

/// Renders a page-header workspace scope control when more than one workspace is present.
///
/// Uses a compact `SegmentedControl` when at most 3 workspaces (4 segments including `"All"`)
/// fit comfortably in the header, and upgrades automatically to a scrollable `Select` dropdown
/// when more workspaces or longer names are present.
#[must_use]
pub(crate) fn workspace_scope(state: &AppState, p: Paint, layer: &mut Vec<El>) -> Option<El> {
    if !matches!(
        state.section,
        Section::Overview | Section::Machines | Section::Operations
    ) {
        return None;
    }
    let workspaces = state.available_workspaces();
    if workspaces.len() <= 1 {
        return None;
    }

    let use_segmented = workspaces.len() <= MAX_SEGMENTED_WORKSPACES
        && workspaces
            .iter()
            .all(|w| w.len() <= MAX_SEGMENTED_LABEL_LEN);

    let control = if use_segmented {
        let mut labels = Vec::with_capacity(workspaces.len() + 1);
        labels.push("All".to_owned());
        labels.extend(workspaces.iter().cloned());
        let selected = state
            .workspace_filter
            .as_deref()
            .and_then(|active| {
                workspaces
                    .iter()
                    .position(|w| w.eq_ignore_ascii_case(active))
                    .map(|idx| idx + 1)
            })
            .unwrap_or(0);
        let ws_options = workspaces;
        SegmentedControl::new(&labels, Some(selected))
            .label("Filter by workspace")
            .fit()
            .on_pick(move |s: &mut AppState, idx: usize, _tx: &mut Tx| {
                if idx == 0 {
                    s.set_workspace_filter(None);
                } else if let Some(ws) = ws_options.get(idx - 1) {
                    s.set_workspace_filter(Some(ws.clone()));
                }
            })
            .build(p.k)
            .key("workspace-scope-segmented")
    } else {
        let mut options = Vec::with_capacity(workspaces.len() + 1);
        options.push(ALL_WORKSPACES_LABEL.to_owned());
        options.extend(workspaces.iter().cloned());
        let current = state
            .workspace_filter
            .as_deref()
            .and_then(|active| {
                workspaces
                    .iter()
                    .find(|w| w.eq_ignore_ascii_case(active))
                    .map(String::as_str)
            })
            .unwrap_or(ALL_WORKSPACES_LABEL);
        Select::new("workspace-scope-select", &options)
            .appearance(SelectAppearance::Inline)
            .placement(Placement::BottomEnd)
            .label("Filter by workspace")
            .current(Some(current))
            .open(state.workspace_select_open)
            .on_toggle(|s: &mut AppState| s.workspace_select_open = !s.workspace_select_open)
            .on_close(|s: &mut AppState| s.workspace_select_open = false)
            .on_choose(|s: &mut AppState, picked: &str, _tx: &mut Tx| {
                if picked == ALL_WORKSPACES_LABEL {
                    s.set_workspace_filter(None);
                } else {
                    s.set_workspace_filter(Some(picked.to_owned()));
                }
            })
            .build(p.k, layer)
    };

    Some(
        row()
            .key("workspace-scope")
            .items_center()
            .gap(METRICS.gap_xs)
            .child(text("Workspace").font(p.k.ty.small_medium).color(p.muted()))
            .child(control),
    )
}
