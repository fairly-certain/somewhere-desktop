//! Runtime tests for the Rune feature adoption in Phase 4: virtual log and operation lists,
//! the memoised sidebar region, and the rune-kit components that replaced hand-built chrome.

#[cfg(test)]
mod virtual_lists {
    use rune::{Env, Runtime};

    use crate::model::{LogLine, MAX_LOG_LINES, OperationItem};
    use crate::state::{AppState, MachineDetailTab, Section};
    use crate::theme::METRICS;
    use crate::ui::machine_logs::LOG_ROWS_KEY;
    use crate::ui::operations::OPS_ROWS_KEY;
    use crate::ui::view;

    const LOG_LINES: usize = 500;
    const OPERATIONS: usize = 200;
    /// Far fewer than the list lengths: only the viewport and its overscan mount.
    const MAX_MOUNTED_ROWS: usize = 120;

    fn runtime(state: AppState) -> Runtime<AppState> {
        let mut rt = Runtime::new(
            state,
            view,
            (METRICS.window_w, METRICS.window_h),
            Env::new(true, 2.0),
        );
        rt.frame(0.0);
        rt
    }

    fn line(n: usize) -> LogLine {
        LogLine {
            component: "web".into(),
            timestamp: "15:30:00Z".into(),
            text: format!("request {n} served"),
        }
    }

    /// Keys of the mounted rows directly inside the virtual list keyed `list`.
    fn mounted_rows(rt: &Runtime<AppState>, list: &str, prefix: &str) -> Vec<String> {
        rt.elements()
            .into_iter()
            .filter(|e| e.path.contains(list) && !e.exiting)
            .filter_map(|e| e.key)
            .filter(|k| k.starts_with(prefix))
            .collect()
    }

    fn streaming_logs_state() -> AppState {
        let mut s = AppState::scene_machines();
        s.machine_tab = MachineDetailTab::Logs;
        s.logs.machine = s.selected_machine.clone();
        s.logs.active = true;
        s.logs.lines.clear();
        for n in 0..LOG_LINES {
            s.logs.push_line(line(n));
        }
        s
    }

    #[test]
    fn machine_logs_mount_only_the_tail_and_append_without_rekeying() {
        let mut rt = runtime(streaming_logs_state());

        let rows = mounted_rows(&rt, LOG_ROWS_KEY, "log-");
        assert!(
            !rows.is_empty(),
            "the log list mounts rows near the viewport"
        );
        assert!(
            rows.len() < MAX_MOUNTED_ROWS,
            "{} of {LOG_LINES} log rows mounted; the list must window",
            rows.len()
        );
        // Sticks to the bottom: the newest line is mounted, the oldest is not.
        assert!(rows.iter().any(|k| k == "log-499"), "rows: {rows:?}");
        assert!(!rows.iter().any(|k| k == "log-0"));

        // A streamed chunk appends: new keys continue the sequence and the window stays bounded.
        rt.update(|s, _tx| {
            for n in LOG_LINES..LOG_LINES + 20 {
                s.logs.push_line(line(n));
            }
        });
        rt.frame(0.0);
        let rows = mounted_rows(&rt, LOG_ROWS_KEY, "log-");
        assert!(rows.iter().any(|k| k == "log-519"), "rows: {rows:?}");
        assert!(rows.len() < MAX_MOUNTED_ROWS);

        // The controls stay interactive: Clear empties the buffer and keys never repeat after.
        rt.click("log-clear-btn");
        assert!(rt.state.logs.lines.is_empty());
        assert!(mounted_rows(&rt, LOG_ROWS_KEY, "log-").is_empty());
        rt.update(|s, _tx| s.logs.push_line(line(0)));
        rt.frame(0.0);
        assert_eq!(
            mounted_rows(&rt, LOG_ROWS_KEY, "log-"),
            vec!["log-520".to_owned()]
        );
    }

    #[test]
    fn log_buffer_drops_its_head_with_fresh_keys() {
        let mut s = AppState::default();
        for n in 0..MAX_LOG_LINES + 5 {
            s.logs.push_line(line(n));
        }
        assert_eq!(s.logs.lines.len(), MAX_LOG_LINES);
        assert_eq!(s.logs.first_seq, 5);
        assert_eq!(s.logs.row_key(0), "log-5");
        s.logs.clear_lines();
        assert_eq!(s.logs.row_key(0), format!("log-{}", MAX_LOG_LINES + 5));
    }

    fn op(n: usize, terminal: bool) -> OperationItem {
        OperationItem {
            id: format!("op_bulk_{n:03}"),
            capability: "machine.start.v1".into(),
            state: if terminal { "succeeded" } else { "running" }.into(),
            terminal,
            cancel_requested: false,
            summary: format!("Start sandbox {n}"),
            stages: vec!["queued".into(), "running".into()],
            error: None,
            machine: None,
            context: None,
            owner_label: None,
            forward_port: None,
            forward_listen: None,
            open_when_ready: false,
        }
    }

    #[test]
    fn operations_list_windows_hundreds_of_rows_and_stays_interactive() {
        let mut s = AppState::scene_operations();
        s.decisions.clear();
        // Newest first, as the backend inserts them; the newest is still running.
        s.operations = (0..OPERATIONS)
            .rev()
            .map(|n| op(n, n + 1 != OPERATIONS))
            .collect();
        let mut rt = runtime(s);
        assert_eq!(rt.state.section, Section::Operations);

        let rows = mounted_rows(&rt, OPS_ROWS_KEY, "op-row-");
        assert!(
            rows.iter().any(|k| k == "op-row-op_bulk_199"),
            "rows: {rows:?}"
        );
        assert!(
            rows.len() < MAX_MOUNTED_ROWS,
            "{} of {OPERATIONS} operation rows mounted; the list must window",
            rows.len()
        );
        assert!(!rows.iter().any(|k| k == "op-row-op_bulk_000"));

        // Row controls keep their keys and handlers.
        rt.click("op-cancel-op_bulk_199");
        let newest = rt
            .state
            .operations
            .first()
            .map(|o| (o.id.clone(), o.cancel_requested));
        assert_eq!(newest, Some(("op_bulk_199".to_owned(), true)));

        // A new operation at the head shows at once (the version bumps on the new id).
        rt.update(|s, _tx| s.operations.insert(0, op(OPERATIONS, false)));
        rt.frame(0.0);
        let rows = mounted_rows(&rt, OPS_ROWS_KEY, "op-row-");
        assert!(
            rows.iter().any(|k| k == "op-row-op_bulk_200"),
            "rows: {rows:?}"
        );
    }
}

#[cfg(test)]
mod regions {
    use rune::{ColorScheme, Env, Runtime};

    use crate::model::LogLine;
    use crate::state::{AppState, MachineDetailTab, Section};
    use crate::theme::METRICS;
    use crate::ui::sidebar::{SIDEBAR_HEADER_REGION, SIDEBAR_NAV_REGION};
    use crate::ui::view;

    const SECTIONS: [Section; 10] = [
        Section::Overview,
        Section::Machines,
        Section::Sharing,
        Section::Vpn,
        Section::Routing,
        Section::Operations,
        Section::Secrets,
        Section::Devices,
        Section::Updates,
        Section::Settings,
    ];

    fn runtime(state: AppState) -> Runtime<AppState> {
        let mut rt = Runtime::new(
            state,
            view,
            (METRICS.window_w, METRICS.window_h),
            Env::new(true, 2.0),
        );
        rt.frame(0.0);
        rt
    }

    /// Whether the last commit flattened any element inside the region keyed `region`.
    fn rebuilt(rt: &Runtime<AppState>, region: &str) -> bool {
        let needle = format!("/{region}");
        rt.frame_damage()
            .rebuilt
            .iter()
            .any(|path| path.contains(&needle))
    }

    #[test]
    fn sidebar_regions_never_go_stale_across_sections_and_themes() {
        let mut rt = runtime(AppState::scene_overview());
        for scheme in [ColorScheme::Dark, ColorScheme::Light] {
            rt.update(move |s, _tx| s.appearance = scheme);
            rt.frame(0.0);
            for section in SECTIONS {
                rt.update(move |s, tx| s.set_section(section, tx));
                rt.frame(0.0);
                // An unrelated update reuses both regions; debug builds rebuild and compare them.
                rt.update(|s, _tx| s.set_toast("Views refreshed"));
                rt.frame(0.0);
            }
        }
        assert_eq!(rune::memo::region_warnings(), Vec::<String>::new());
    }

    #[test]
    fn sidebar_regions_skip_unrelated_updates_and_rebuild_on_fingerprint_changes() {
        let mut s = AppState::scene_machines();
        s.machine_tab = MachineDetailTab::Logs;
        s.logs.machine = s.selected_machine.clone();
        s.logs.active = true;
        let mut rt = runtime(s);

        // A streamed log line, a toast and a detail-tab switch leave the sidebar cached.
        rt.update(|s, _tx| {
            s.logs.push_line(LogLine {
                component: "web".into(),
                timestamp: String::new(),
                text: "ready".into(),
            });
        });
        rt.frame(0.0);
        assert!(
            !rt.frame_damage().rebuilt.is_empty(),
            "the log line commits"
        );
        assert!(!rebuilt(&rt, SIDEBAR_NAV_REGION));
        assert!(!rebuilt(&rt, SIDEBAR_HEADER_REGION));
        rt.update(|s, _tx| s.set_toast("Copied"));
        rt.frame(0.0);
        assert!(!rebuilt(&rt, SIDEBAR_NAV_REGION));
        rt.update(|s, _tx| s.machine_tab = MachineDetailTab::Access);
        rt.frame(0.0);
        assert!(!rebuilt(&rt, SIDEBAR_NAV_REGION));

        // A badge count change rebuilds the nav only.
        rt.update(|s, _tx| {
            let decision = AppState::scene_operations().decisions.pop();
            s.decisions.extend(decision);
        });
        rt.frame(0.0);
        assert!(rebuilt(&rt, SIDEBAR_NAV_REGION));
        assert!(!rebuilt(&rt, SIDEBAR_HEADER_REGION));

        // Switching section rebuilds the nav; switching theme rebuilds both.
        rt.click("nav-overview");
        assert!(rebuilt(&rt, SIDEBAR_NAV_REGION));
        rt.update(|s, _tx| s.appearance = ColorScheme::Light);
        rt.frame(0.0);
        assert!(rebuilt(&rt, SIDEBAR_NAV_REGION));
        assert!(rebuilt(&rt, SIDEBAR_HEADER_REGION));
        rt.update(|s, _tx| s.context_name = "vsware".into());
        rt.frame(0.0);
        assert!(rebuilt(&rt, SIDEBAR_HEADER_REGION));
        assert_eq!(rune::memo::region_warnings(), Vec::<String>::new());
    }
}

#[cfg(test)]
mod kit_components {
    use rune::a11y::{Role, Toggled};
    use rune::{Env, Runtime};

    use crate::state::{AppState, MachineDetailTab};
    use crate::theme::METRICS;
    use crate::ui::view;

    fn runtime(state: AppState) -> Runtime<AppState> {
        let mut rt = Runtime::new(
            state,
            view,
            (METRICS.window_w, METRICS.window_h),
            Env::new(true, 2.0),
        );
        rt.frame(0.0);
        rt
    }

    /// The toggled state of the accessible switch named `label`.
    fn switch_state(rt: &Runtime<AppState>, label: &str) -> Option<Toggled> {
        let tree = rt.accessibility_tree();
        tree.nodes
            .iter()
            .find(|(_, n)| n.role() == Role::Switch && n.label() == Some(label))
            .and_then(|(_, n)| n.toggled())
    }

    #[test]
    fn vpn_default_and_fleet_defer_toggles_are_accessible_switches() {
        let mut s = AppState::scene_vpn();
        s.open_new_vpn_profile_form();
        let mut rt = runtime(s);
        let before = rt.state.vpn_profile_form.make_default;
        assert_eq!(
            switch_state(&rt, "Make default"),
            Some(if before {
                Toggled::True
            } else {
                Toggled::False
            })
        );
        rt.click("vpn-form-default-toggle");
        assert_eq!(rt.state.vpn_profile_form.make_default, !before);

        let mut rt = runtime(AppState::scene_fleet_convergence());
        let label = "Defer offline hosts until they reconnect";
        let before = rt.state.fleet.form.defer_offline;
        assert!(switch_state(&rt, label).is_some(), "defer is a switch");
        rt.click("fleet-defer-offline");
        assert_eq!(rt.state.fleet.form.defer_offline, !before);
    }

    #[test]
    fn log_follow_switch_sets_the_next_stream_mode() {
        let mut s = AppState::scene_machines();
        s.machine_tab = MachineDetailTab::Logs;
        s.logs = Default::default();
        let mut rt = runtime(s);
        assert_eq!(switch_state(&rt, "Follow"), Some(Toggled::True));
        rt.click("log-follow-switch");
        assert!(!rt.state.log_follow_input);
        rt.click("log-start-btn");
        assert!(rt.state.logs.active);
        assert!(!rt.state.logs.follow, "the stream starts without follow");
    }

    #[test]
    fn log_follow_switch_announces_live_stream_state_across_machine_switches() {
        let mut s = AppState::scene_machines();
        s.machine_tab = MachineDetailTab::Logs;
        s.logs = Default::default();
        let first_key = s.machines[0].unique_key();
        let second_key = s.machines[1].unique_key();
        s.selected_machine = Some(first_key.clone());
        let mut rt = runtime(s);
        // Start following machine A.
        rt.click("log-start-btn");
        assert!(rt.state.logs.active && rt.state.logs.follow);
        assert_eq!(switch_state(&rt, "Follow"), Some(Toggled::True));
        // Switch to machine B and turn off Follow for the next stream.
        rt.update(move |s, _tx| s.selected_machine = Some(second_key.clone()));
        rt.frame(0.0);
        rt.click("log-follow-switch");
        assert!(!rt.state.log_follow_input);
        assert_eq!(switch_state(&rt, "Follow"), Some(Toggled::False));
        // Return to machine A: it is still following live, so the disabled switch announces on.
        rt.update(move |s, _tx| s.selected_machine = Some(first_key.clone()));
        rt.frame(0.0);
        assert_eq!(
            switch_state(&rt, "Follow"),
            Some(Toggled::True),
            "streaming machine must announce its active follow state, not the next-stream preference"
        );
    }

    #[test]
    fn log_filter_and_components_inputs_stay_usable_at_minimum_window_size() {
        let mut s = AppState::scene_machines();
        s.machine_tab = MachineDetailTab::Logs;
        let mut rt = Runtime::new(s, view, (860.0, 560.0), Env::new(true, 2.0));
        rt.frame(0.0);
        for key in ["log-components-input", "log-filter-input"] {
            let elem = rt
                .elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some(key))
                .unwrap_or_else(|| panic!("expected {key} at 860x560"));
            assert!(
                elem.rect[2] >= 100.0,
                "{key} width {} px is too narrow at 860x560",
                elem.rect[2]
            );
        }
    }

    #[test]
    fn off_state_switch_outline_meets_wcag_non_text_contrast() {
        let luminance = |c: rune::Color| {
            let lin = |ch: f32| {
                let v = f64::from(ch.clamp(0.0, 1.0));
                if v <= 0.03928 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b)
        };
        let contrast = |a: rune::Color, b: rune::Color| {
            let (la, lb) = (luminance(a), luminance(b));
            let (hi, lo) = if la > lb { (la, lb) } else { (lb, la) };
            (hi + 0.05) / (lo + 0.05)
        };
        for dark in [true, false] {
            let p = crate::theme::Paint::new(dark);
            for (name, bg) in [("bg_panel", p.bg_panel()), ("bg_subtle", p.bg_subtle())] {
                let ratio = contrast(p.switch_off_border(), bg);
                assert!(
                    ratio >= 3.0,
                    "switch off-state border contrast against {name} (dark={dark}) is {ratio:.2}:1 (< 3.0:1)"
                );
            }
        }
    }

    #[test]
    fn fleet_batch_size_field_shows_and_clears_its_validation_error() {
        let mut rt = runtime(AppState::scene_fleet_convergence());
        assert!(rt.find("fleet-batch-size-field/error").is_none());
        rt.update(|s, _tx| s.fleet.form.batch_size.text = "0".into());
        rt.frame(0.0);
        assert!(rt.find("fleet-batch-size-field/error").is_some());
        let tree = rt.accessibility_tree();
        let described = tree.nodes.iter().any(|(_, n)| {
            n.label() == Some("Sandbox batch size")
                && n.description().is_some_and(|d| d.contains("1 to 100"))
        });
        assert!(described, "the error describes the batch size input");
        rt.update(|s, _tx| s.fleet.form.batch_size.text = "10".into());
        rt.frame(0.0);
        assert!(rt.find("fleet-batch-size-field/error").is_none());
    }

    #[test]
    fn offline_callout_keeps_its_status_role_live_region_and_actions() {
        let mut rt = runtime(AppState::scene_offline());
        assert!(rt.find("offline-banner").is_some());
        let tree = rt.accessibility_tree();
        let status = tree.nodes.iter().any(|(_, n)| {
            n.role() == Role::Status && n.live().is_some_and(|l| l != rune::a11y::Live::Off)
        });
        assert!(status, "the offline callout is a polite live status");
        rt.click("offline-retry");
        assert!(rt.state.toast.is_some());
    }

    fn help_of(rt: &Runtime<AppState>, key: &str) -> Option<String> {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key))
            .and_then(|e| e.help)
    }

    #[test]
    fn compact_controls_carry_native_tooltips() {
        let mut rt = runtime(AppState::scene_overview());
        let shortcut = if cfg!(target_os = "macos") {
            "Cmd+2"
        } else {
            "Ctrl+2"
        };
        assert_eq!(help_of(&rt, "nav-machines").as_deref(), Some(shortcut));
        rt.update(|s, _tx| s.set_toast("Saved"));
        rt.frame(0.0);
        assert_eq!(help_of(&rt, "dismiss-banner").as_deref(), Some("Dismiss"));

        let mut s = AppState::scene_machines();
        s.machine_tab = MachineDetailTab::Logs;
        let rt = runtime(s);
        assert!(help_of(&rt, "log-follow-switch-row").is_some());
        assert!(help_of(&rt, "log-copy-btn").is_some());
    }

    #[test]
    fn sidebar_requests_the_sidebar_material_and_falls_back_to_its_theme_fill() {
        for dark in [true, false] {
            let p = crate::theme::Paint::new(dark);
            assert!(
                p.bg_sidebar_material().a < 1.0,
                "sidebar tint must be translucent so Wayland/Windows/macOS activate material blur (dark={dark})"
            );
            let mut rt = Runtime::new(
                AppState::scene_overview(),
                view,
                (METRICS.window_w, METRICS.window_h),
                Env::new(dark, 2.0),
            );
            rt.set_transparent(true);
            rt.frame(0.0);
            assert!(
                rt.system_materials()
                    .iter()
                    .any(|m| m.material == rune::SystemMaterial::Sidebar),
                "the sidebar asks for the native sidebar material (dark={dark})"
            );
            let by_key = |rt: &Runtime<AppState>, key: &str| {
                rt.elements()
                    .into_iter()
                    .find(|e| e.key.as_deref() == Some(key))
                    .unwrap_or_else(|| panic!("missing element {key}"))
            };
            assert_eq!(
                by_key(&rt, "shell").fill.a,
                0.0,
                "shell stays transparent behind the sidebar material (dark={dark})"
            );
            assert!(
                by_key(&rt, "sidebar").fill.a < 1.0,
                "sidebar fill stays translucent so blur activates (dark={dark})"
            );
            assert_eq!(
                by_key(&rt, "content-shell").fill.a,
                1.0,
                "content shell stays opaque (dark={dark})"
            );
            // A snapshot frame (what `--snap` renders) always draws the fallback fill.
            let _frame = rt.frame_snapshot(0.0);
            assert!(
                by_key(&rt, "sidebar").material_fallback,
                "headless renders draw the fallback fill (dark={dark})"
            );
        }
    }

    #[test]
    fn screen_focus_view_hides_sidebar_material_switches_to_opaque_and_restores_vibrancy() {
        let by_key = |rt: &Runtime<AppState>, key: &str| {
            rt.elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some(key))
                .unwrap_or_else(|| panic!("missing element {key}"))
        };
        for dark in [true, false] {
            let mut rt = Runtime::new(
                AppState::scene_devices_screen(),
                view,
                (METRICS.window_w, 1200.0),
                Env::new(dark, 2.0),
            );
            rt.set_transparent(true);
            rt.frame(0.0);
            rt.frame(0.0);

            assert!(rt.state.window_transparent);
            assert!(!rt.state.is_screen_focus_view_active());
            assert!(
                rt.system_materials()
                    .iter()
                    .any(|m| m.material == rune::SystemMaterial::Sidebar),
                "normal Devices screen view preserves native sidebar vibrancy (dark={dark})"
            );
            assert_eq!(by_key(&rt, "shell").fill.a, 0.0);
            let ([_, _, normal_canvas_w, _], _) = rt
                .presented("devices-screen-canvas")
                .expect("normal canvas rect");

            // Enter opaque Focus View: hides sidebar, drops SystemMaterial::Sidebar, fills shell
            // opaquely, requests `set_window_transparent(false)`, and expands the video canvas.
            rt.click("devices-screen-focus-toggle");
            rt.frame(1.0);
            rt.frame(0.0);
            assert!(rt.state.is_screen_focus_view_active());
            assert!(
                !rt.state.window_transparent,
                "Focus View must request an opaque native window (dark={dark})"
            );
            assert!(
                rt.find("sidebar").is_none(),
                "Focus View must unmount the sidebar (dark={dark})"
            );
            assert!(
                rt.system_materials().is_empty(),
                "Focus View must emit zero SystemMaterial views so macOS Metal presents plainly (dark={dark})"
            );
            assert_eq!(
                by_key(&rt, "shell").fill.a,
                1.0,
                "root shell must be opaque in Focus View (dark={dark})"
            );
            assert_eq!(
                by_key(&rt, "content-shell").fill.a,
                0.0,
                "content-shell skips redundant full-window fill when shell already fills opaquely in Focus View (dark={dark})"
            );
            assert!(rt.find("devices-screen-viewer-card").is_some());
            assert!(rt.find("devices-host-screen-banner").is_some());
            assert!(rt.find("devices-federated-peers").is_none());
            let ([_, _, focused_canvas_w, _], _) = rt
                .presented("devices-screen-canvas")
                .expect("focused canvas rect");
            assert!(
                focused_canvas_w > normal_canvas_w + 100.0,
                "hiding the sidebar must expand devices-screen-canvas width ({normal_canvas_w} -> {focused_canvas_w})"
            );

            // Exit Focus View: restores sidebar vibrancy and `set_window_transparent(true)`.
            rt.click("devices-screen-focus-toggle");
            rt.frame(1.0);
            rt.frame(0.0);
            assert!(!rt.state.is_screen_focus_view_active());
            assert!(
                rt.state.window_transparent,
                "exiting Focus View must restore window transparency (dark={dark})"
            );
            assert!(rt.find("sidebar").is_some());
            assert!(
                rt.system_materials()
                    .iter()
                    .any(|m| m.material == rune::SystemMaterial::Sidebar),
                "exiting Focus View must restore SystemMaterial::Sidebar (dark={dark})"
            );
            assert_eq!(by_key(&rt, "shell").fill.a, 0.0);
        }
    }
}
