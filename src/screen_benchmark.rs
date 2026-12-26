//! Dedicated test build only. View-only attempts, no inspector, no input
//! injection and no new daemon API. The parent owns stdin, EOF means stop.
use crate::backend::BackendCommand;
use crate::screen_viewer::attempt::Attempt;
use crate::state::{AppState, Section};
use plugged_in_media::now_monotonic_us;
use plugged_in_session::{TelemetryHub, telemetry::TraceEventKind};
use rune::AppHandle;
use serde_json::{Value, json};
use std::io::{BufRead, Read, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, mpsc};
use std::time::Duration;

// One primary window per benchmark process. A refocus must not hide an interruption.
static FOCUS: AtomicU64 = AtomicU64::new(0);

pub(crate) fn window_focus(event: &rune::WindowFocusEvent) {
    let next = (FOCUS.load(Ordering::Relaxed) | 1) + 1;
    FOCUS.store(next | u64::from(event.focused()), Ordering::Release);
}

#[derive(Default, Debug)]
pub(crate) struct Measurements {
    pub(crate) hub: OnceLock<Arc<TelemetryHub>>,
    pub(crate) cancel_us: OnceLock<u64>,
    pub(crate) terminal_details: OnceLock<Value>,
    pub(crate) finished: OnceLock<(&'static str, Option<bool>)>,
}

fn emit(value: Value) -> bool {
    let mut out = std::io::stdout().lock();
    writeln!(out, "SW_BENCH {value}")
        .and_then(|_| out.flush())
        .is_ok()
}

fn parse_screen_benchmark_mode(args: &[String]) -> Result<Option<&'static str>, String> {
    if !args
        .iter()
        .any(|arg| arg == "--screen-benchmark" || arg.starts_with("--screen-benchmark="))
    {
        return Ok(None);
    }
    let usage = "Expected --screen-benchmark normal|focus|rejoin [--rune-trace-out PATH]";
    let mut mode: Option<&'static str> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--screen-benchmark" => {
                if mode.is_some() {
                    return Err(usage.to_owned());
                }
                let value = args.get(i + 1).ok_or_else(|| usage.to_owned())?;
                mode = Some(match value.as_str() {
                    "normal" => "normal",
                    "focus" => "focus",
                    "rejoin" => "rejoin",
                    _ => return Err(usage.to_owned()),
                });
                i += 2;
            }
            "--rune-trace-out" => {
                let value = args
                    .get(i + 1)
                    .filter(|s| !s.is_empty() && !s.starts_with("--"))
                    .ok_or_else(|| "--rune-trace-out requires a path value".to_owned())?;
                let _ = value;
                i += 2;
            }
            arg if arg.starts_with("--rune-trace-out=") => {
                let value = arg.strip_prefix("--rune-trace-out=").unwrap_or("");
                if value.is_empty() {
                    return Err("--rune-trace-out requires a path value".to_owned());
                }
                i += 1;
            }
            _ => return Err(usage.to_owned()),
        }
    }
    Ok(mode)
}

pub(crate) fn launch(app: AppHandle<AppState>) {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let mode = match parse_screen_benchmark_mode(&args) {
        Ok(Some(mode)) => mode,
        Ok(None) => return,
        Err(err) => {
            eprintln!("{err}");
            std::process::exit(2);
        }
    };
    std::thread::spawn(move || {
        if let Err(reason) = run(&app, mode) {
            emit(json!({"error":reason}));
        }
        app.quit();
    });
}

fn run(app: &AppHandle<AppState>, mode: &str) -> Result<(), &'static str> {
    let (tx, rx) = mpsc::sync_channel(12);
    std::thread::spawn(move || {
        for line in std::io::stdin()
            .lock()
            .take(512)
            .lines()
            .map_while(Result::ok)
        {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let peer = rx
        .recv_timeout(Duration::from_secs(8))
        .map_err(|_| "missing_peer")?;
    if peer.is_empty() || peer.len() > 128 || peer.chars().any(char::is_control) {
        return Err("invalid_peer");
    }
    if mode == "rejoin" {
        return rejoin(app, &peer, rx);
    }
    let focus = mode == "focus";
    let owner = begin(app, peer, focus)?;
    let result = observe(app, &owner, focus, rx);
    let target = Arc::clone(&owner);
    app.update(move |s, _| {
        let sv = &s.devices.screen_viewer;
        if !sv.owns(&target) {
            return;
        }
        if let Some(worker) = &s.backend {
            if let (Some(peer), Some(id)) = (&sv.peer_daemon, &sv.session_id) {
                worker.send(BackendCommand::DeviceScreenStop {
                    peer: Some(peer.clone()),
                    session_id: Some(id.clone()),
                });
            } else {
                target.cancel();
                worker.send(BackendCommand::DeviceScreenCancel(target));
            }
        }
    });
    for _ in 0..200 {
        if owner.benchmark.finished.get().is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    // Project the existing recorder only after Stop. Omit free-form error details.
    // Some decoder failures have no frame ID. Keep those unassigned.
    let mut drops = Vec::new();
    let frames = owner.benchmark.hub.get().map(|hub| {
        hub.flight_recorder()
            .to_trace_events("")
            .into_iter()
            .filter(|e| match &e.event {
                TraceEventKind::FrameViewer { .. }
                | TraceEventKind::FramePresent { .. }
                | TraceEventKind::ClockSync { .. } => true,
                TraceEventKind::DropEvent {
                    frame_id, stage, ..
                } => {
                    drops.push(json!({"ts_us":e.ts_us,"frame_id":frame_id,"stage":stage}));
                    false
                }
                _ => false,
            })
            .collect::<Vec<_>>()
    });
    emit(
        json!({"attempt":owner.snapshot(),"terminal":owner.benchmark.finished.get(),
               "frames":frames,"drops":drops,"markers":result.as_ref().ok()}),
    );
    result.map(|_| ())
}

fn observe(
    app: &AppHandle<AppState>,
    owner: &Arc<Attempt>,
    focus: bool,
    rx: mpsc::Receiver<String>,
) -> Result<Vec<u64>, &'static str> {
    for _ in 0..400 {
        if owner.has_presented() {
            break;
        }
        if owner.benchmark.finished.get().is_some() {
            return Err("start_failed");
        }
        if !matches!(rx.try_recv(), Err(mpsc::TryRecvError::Empty)) {
            return Err("aborted");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    if !owner.has_presented() {
        return Err("no_gpu_frame");
    }
    let generation = FOCUS.load(Ordering::Acquire);
    let check = |owner: &Arc<Attempt>| {
        if generation & 1 == 0 || FOCUS.load(Ordering::Acquire) != generation {
            return Err("viewer_not_foreground");
        }
        let (send, recv) = mpsc::sync_channel(1);
        let target = Arc::clone(owner);
        app.update_if(move |s, _| {
            let v = &s.devices.screen_viewer;
            if v.owns(&target)
                && v.active
                && !v.allow_input
                && v.source_mode == "display"
                && s.section == Section::Devices
                && s.is_screen_focus_view_active() == focus
            {
                let _ = send.send((v.width, v.height));
            }
            false
        });
        recv.recv_timeout(Duration::from_secs(2))
            .map_err(|_| "viewer_state_changed")
    };
    let dims = check(owner)?;
    if !emit(
        json!({"ready":true,"focus":focus,"dimensions":dims,"grant":owner.snapshot()["grant"]}),
    ) {
        return Err("disconnected");
    }
    let mut markers = Vec::new();
    for _ in 0..=10 {
        match rx.recv_timeout(Duration::from_secs(10)).as_deref() {
            Ok("mark") => {
                let at = now_monotonic_us();
                check(owner)?;
                markers.push(at);
            }
            Ok("stop") => return Ok(markers),
            _ => return Err("aborted"),
        }
    }
    Err("too_many_markers")
}

fn begin(
    app: &AppHandle<AppState>,
    peer: String,
    focus: bool,
) -> Result<Arc<Attempt>, &'static str> {
    let (start, started) = mpsc::sync_channel(1);
    app.update(move |s, tx| {
        if s.devices.screen_viewer.active || s.devices.screen_viewer.attempt.is_some() {
            return;
        }
        s.set_section(Section::Devices, tx);
        crate::ui::dispatch_screen_start(s, &peer, "Benchmark display", "display", false);
        s.set_screen_focus_view(focus, tx);
        if let Some(owner) = s.devices.screen_viewer.attempt.clone() {
            let _ = start.send(owner);
        }
    });
    started
        .recv_timeout(Duration::from_secs(10))
        .map_err(|_| "start_rejected")
}

// Reuse the window and worker. A process per attempt hides stale cancellation state.
fn rejoin(
    app: &AppHandle<AppState>,
    peer: &str,
    rx: mpsc::Receiver<String>,
) -> Result<(), &'static str> {
    for delay in [2500, 130, 3000, 240, 3000, 450, 3200, 3500] {
        if !matches!(rx.try_recv(), Err(mpsc::TryRecvError::Empty)) {
            return Err("aborted");
        }
        let owner = begin(app, peer.to_owned(), false)?;
        let interrupted = !matches!(
            rx.recv_timeout(Duration::from_millis(delay)),
            Err(mpsc::RecvTimeoutError::Timeout)
        );
        let target = owner.clone();
        app.update(move |s, tx| {
            if !s.devices.screen_viewer.owns(&target) {
                return;
            }
            target.cancel();
            let _ = s.flush_screen_viewer_input();
            s.devices.screen_viewer.reset(None);
            s.sync_screen_window_transparency(tx);
            s.devices.screen_busy = false;
            if let Some(worker) = &s.backend {
                worker.send(BackendCommand::DeviceScreenCancel(target));
            }
        });
        for _ in 0..200 {
            if owner.benchmark.finished.get().is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let snap = owner.snapshot();
        let terminal = owner.benchmark.finished.get();
        if !emit(
            json!({"after_ms":delay,"cancel_us":owner.benchmark.cancel_us.get(),"cleanup":owner.benchmark.terminal_details.get(),"terminal":terminal,"backend_us":snap["backend_us"],"queued_us":snap["queued_us"],"worker_us":snap["worker_us"],"request_us":snap["request_us"],"grant_us":snap["grant"]["at_us"],"first_media_us":snap["first_media_us"],"decoded_us":snap["first_decoded_us"],"submitted_us":snap["first_submitted_us"],"occluded":snap["occluded"],"gpu_us":snap["first_gpu_complete_us"],"connected_us":snap["connected_us"]}),
        ) || interrupted
        {
            return Err("aborted");
        }
        if !clean_stop(terminal.copied(), !snap["grant"]["at_us"].is_null()) {
            return Err("cancel_failed");
        }
        if delay >= 2500 && !owner.has_presented() {
            return Err("no_gpu_frame");
        }
        std::thread::sleep(Duration::from_millis(120));
    }
    emit(json!({"rejoin":"passed"}));
    Ok(())
}

// A cancellation before the grant may have no session to stop. After a
// grant, an unknown answer must not turn a failed cleanup into a pass.
fn clean_stop(terminal: Option<(&str, Option<bool>)>, granted: bool) -> bool {
    match terminal {
        Some(("cancelled", Some(true))) => true,
        Some(("cancelled", None)) => !granted,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screen_viewer::attempt::{StopConfirmation, StopFailureKind};

    #[test]
    fn rejoin_requires_confirmation_after_grant() {
        let unknown = Some(("cancelled", None));
        assert!(clean_stop(unknown, false));
        assert!(!clean_stop(unknown, true));
        assert!(!clean_stop(None, false));
        assert!(!clean_stop(Some(("cancelled", Some(false))), true));
        assert!(clean_stop(Some(("cancelled", Some(true))), true));
    }

    #[test]
    fn first_stop_failure_survives_late_confirmation() {
        let owner = Attempt::new("display".into(), false);
        owner.cancel();
        let first = owner.benchmark.cancel_us.get().copied().unwrap();
        owner.cancel();
        owner.finish_with_stop(
            "cancelled",
            Some(StopConfirmation::Failed(StopFailureKind::Timeout)),
        );
        owner.finish_with_stop("cancelled", Some(StopConfirmation::Confirmed));
        let details = owner.benchmark.terminal_details.get().unwrap();
        assert_eq!(owner.benchmark.cancel_us.get(), Some(&first));
        assert_eq!(details["stop_error"], "timeout");
        assert_eq!(details["stop_attempts"], 1);
        assert!(details["finished_us"].as_u64().unwrap() >= first);
        assert_eq!(
            owner.benchmark.finished.get(),
            Some(&("cancelled", Some(false)))
        );
        assert_eq!(owner.cleanup_state().stop, StopConfirmation::Confirmed);
    }

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|v| (*v).to_owned()).collect()
    }

    #[test]
    fn parse_screen_benchmark_mode_allows_rune_trace_out_in_any_order() {
        assert_eq!(parse_screen_benchmark_mode(&[]).unwrap(), None);
        assert_eq!(
            parse_screen_benchmark_mode(&s(&["--rune-trace-out", "/tmp/live.json"])).unwrap(),
            None
        );
        for mode in ["normal", "focus", "rejoin"] {
            assert_eq!(
                parse_screen_benchmark_mode(&s(&["--screen-benchmark", mode])).unwrap(),
                Some(mode)
            );
            assert_eq!(
                parse_screen_benchmark_mode(&s(&[
                    "--screen-benchmark",
                    mode,
                    "--rune-trace-out",
                    "/tmp/a.json",
                ]))
                .unwrap(),
                Some(mode)
            );
            assert_eq!(
                parse_screen_benchmark_mode(&s(&[
                    "--rune-trace-out",
                    "/tmp/a.json",
                    "--screen-benchmark",
                    mode,
                ]))
                .unwrap(),
                Some(mode)
            );
            assert_eq!(
                parse_screen_benchmark_mode(&s(&[
                    "--screen-benchmark",
                    mode,
                    "--rune-trace-out=/tmp/a.json",
                ]))
                .unwrap(),
                Some(mode)
            );
            assert_eq!(
                parse_screen_benchmark_mode(&s(&[
                    "--rune-trace-out=/tmp/a.json",
                    "--screen-benchmark",
                    mode,
                ]))
                .unwrap(),
                Some(mode)
            );
        }

        // Invalid flags, missing values, duplicates, and extra positional args stay rejected.
        for bad in [
            s(&["--screen-benchmark"]),
            s(&["--screen-benchmark", "other"]),
            s(&["--screen-benchmark=normal"]),
            s(&["--screen-benchmark", "normal", "extra"]),
            s(&["--screen-benchmark", "normal", "--unknown"]),
            s(&["--screen-benchmark", "normal", "--rune-trace-out"]),
            s(&["--screen-benchmark", "normal", "--rune-trace-out="]),
            s(&[
                "--screen-benchmark",
                "normal",
                "--rune-trace-out",
                "--other",
            ]),
            s(&[
                "--screen-benchmark",
                "normal",
                "--screen-benchmark",
                "focus",
            ]),
        ] {
            assert!(
                parse_screen_benchmark_mode(&bad).is_err(),
                "expected error for args {bad:?}"
            );
        }
    }
}
