//! Section navigation and workspace/context query helpers on [`AppState`].

use crate::nav::Section;
use crate::state::AppState;

impl AppState {
    /// Navigates to `section`, exiting capture and flushing any held remote screen input when
    /// leaving `Section::Devices`, activating deferred section SSE streams, and restoring native
    /// window transparency.
    pub(crate) fn set_section(&mut self, section: Section, tx: &mut rune::Tx) {
        let leaving_screen = section != Section::Devices
            && (self.section == Section::Devices || self.devices.screen_viewer.focus_view);
        if leaving_screen {
            let _ = self.devices.screen_viewer.exit_capture_forced(
                crate::screen_viewer::capture::ForcedCaptureExit::FocusLost,
                Some(tx),
            );
        }
        let changed_section = self.section != section;
        self.section = section;
        if changed_section && let Some(worker) = &self.backend {
            worker.send(crate::backend::BackendCommand::ActivateSectionViews(
                section,
            ));
        }
        self.clear_error();
        self.check_emulator();
        self.sync_screen_window_transparency(tx);
    }

    /// Returns `true` when more than one distinct workspace/context name is present, without
    /// allocating a `BTreeSet` or `Vec`.
    #[must_use]
    pub(crate) fn has_multiple_workspaces(&self) -> bool {
        fn check<'a>(first: &mut Option<&'a str>, raw: &'a str) -> bool {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return false;
            }
            match *first {
                None => {
                    *first = Some(trimmed);
                    false
                }
                Some(prev) => prev != trimmed,
            }
        }
        let mut first: Option<&str> = None;
        for m in &self.machines {
            if check(&mut first, m.context_label()) {
                return true;
            }
        }
        for i in &self.issues {
            if let Some(ctx) = i.context.as_deref()
                && check(&mut first, ctx)
            {
                return true;
            }
        }
        for op in &self.operations {
            if let Some(ctx) = op.context.as_deref()
                && check(&mut first, ctx)
            {
                return true;
            }
        }
        check(&mut first, &self.context_name)
    }

    /// Returns sorted distinct workspace/context names present across loaded machines, issues, and operations.
    #[must_use]
    pub(crate) fn available_workspaces(&self) -> Vec<String> {
        let mut set = std::collections::BTreeSet::new();
        for m in &self.machines {
            set.insert(m.context_label().to_owned());
        }
        for i in &self.issues {
            if let Some(ctx) = i
                .context
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                set.insert(ctx.to_owned());
            }
        }
        for op in &self.operations {
            if let Some(ctx) = op
                .context
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                set.insert(ctx.to_owned());
            }
        }
        if !self.context_name.trim().is_empty() {
            set.insert(self.context_name.trim().to_owned());
        }
        set.into_iter().collect()
    }
}
