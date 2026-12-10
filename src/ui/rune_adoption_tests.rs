//! Runtime tests for the Rune feature adoption in Phase 4: virtual log and operation lists,
//! the memoised sidebar region, and the rune-kit components that replaced hand-built chrome.

#[cfg(test)]
mod virtual_lists {
    use rune::{Env, Runtime};

    use crate::model::{LogLine, MAX_LOG_LINES};
    use crate::state::{AppState, MachineDetailTab};
    use crate::theme::METRICS;
    use crate::ui::machine_logs::LOG_ROWS_KEY;
    use crate::ui::view;

    const LOG_LINES: usize = 500;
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
}
