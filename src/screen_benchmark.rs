//! Dedicated test build only. One normal view-only attempt, no inspector, no input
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
    pub(crate) finished: OnceLock<(&'static str, Option<bool>)>,
}

fn emit(value: Value) -> bool {
    let mut out = std::io::stdout().lock();
    writeln!(out, "SW_BENCH {value}")
        .and_then(|_| out.flush())
        .is_ok()
}

pub(crate) fn launch(app: AppHandle<AppState>) {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) != Some("--screen-benchmark") {
        return;
    }
    if args.len() != 2 || !matches!(args[1].as_str(), "normal" | "focus") {
        eprintln!("Expected --screen-benchmark normal|focus");
        std::process::exit(2);
    }
    std::thread::spawn(move || {
        if let Err(reason) = run(&app, args[1] == "focus") {
            emit(json!({"error":reason}));
        }
        app.quit();
    });
}

fn run(app: &AppHandle<AppState>, focus: bool) -> Result<(), &'static str> {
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
    let owner = started
        .recv_timeout(Duration::from_secs(10))
        .map_err(|_| "start_rejected")?;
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
