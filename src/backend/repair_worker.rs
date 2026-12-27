//! Lazy `IdleWorker` and bounded-timeout subprocess runner for one-click host repairs.

#[cfg(target_os = "macos")]
use std::path::Path;
#[cfg(target_os = "macos")]
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use rune::AppHandle;
use sw_client_core::Core;

use crate::backend::idle_worker::{IdleWorker, IdleWorkerConfig};
use crate::backend::{BackendCommand, push_notice, repair};
use crate::state::AppState;

/// Upper bound for waiting on `/usr/local/bin/container system start`.
#[cfg(target_os = "macos")]
pub(crate) const APPLE_CONTAINER_START_TIMEOUT: Duration = Duration::from_secs(30);

/// Maximum bytes kept from stdout/stderr for error messages.
#[cfg(target_os = "macos")]
const MAX_CAPTURED_BYTES: usize = 16 * 1024;

pub(crate) struct AppleContainerStartJob {
    core: Arc<Core>,
    app: AppHandle<AppState>,
    worker_tx: std::sync::mpsc::Sender<BackendCommand>,
    instance: Option<String>,
}

/// Manages off-thread one-click repair jobs (lazy spawn, idle exit, non-blocking Drop).
pub(crate) struct RepairWorker {
    worker: IdleWorker<Option<AppleContainerStartJob>, AppleContainerStartJob>,
}

impl RepairWorker {
    pub(crate) fn new(app: AppHandle<AppState>) -> Self {
        let worker = IdleWorker::new(
            None,
            IdleWorkerConfig {
                name: "somewhere-repair",
                idle_exit: Duration::from_secs(30),
                take_next: |queue: &mut Option<AppleContainerStartJob>, closed| {
                    if closed {
                        queue.take();
                        None
                    } else {
                        queue.take()
                    }
                },
                on_close: |queue: &mut Option<AppleContainerStartJob>| {
                    queue.take();
                },
                on_abort: |queue: &mut Option<AppleContainerStartJob>| {
                    queue.take();
                },
            },
            |job, _handle| {
                repair::handle_start_apple_container(
                    &job.core,
                    &job.app,
                    &job.worker_tx,
                    job.instance,
                );
            },
        )
        .with_after_abort(move || {
            app.update_if(|s, _tx| std::mem::replace(&mut s.apple_container_start_busy, false));
        });
        Self { worker }
    }

    pub(crate) fn enqueue_start_apple_container(
        &self,
        core: Arc<Core>,
        app: AppHandle<AppState>,
        worker_tx: std::sync::mpsc::Sender<BackendCommand>,
        instance: Option<String>,
    ) {
        let app_err = app.clone();
        let res = self.worker.enqueue_with(
            |queue| {
                *queue = Some(AppleContainerStartJob {
                    core,
                    app,
                    worker_tx,
                    instance,
                });
            },
            |queue, ()| {
                queue.take();
            },
        );
        match res {
            Ok(true) => {}
            Ok(false) => {
                app_err.update_if(|s, _tx| {
                    std::mem::replace(&mut s.apple_container_start_busy, false)
                });
            }
            Err(err) => {
                app_err.update_if(|s, _tx| {
                    std::mem::replace(&mut s.apple_container_start_busy, false)
                });
                push_notice(
                    &app_err,
                    format!(
                        "Could not start Apple container service: worker failed to spawn ({err})"
                    ),
                    true,
                );
            }
        }
    }
}

#[cfg(target_os = "macos")]
#[expect(
    clippy::disallowed_methods,
    reason = "bounded deadline for host container service startup subprocess"
)]
fn now_instant() -> std::time::Instant {
    std::time::Instant::now()
}

#[cfg(all(target_os = "macos", unix))]
fn kill_process_group(child: &mut std::process::Child) {
    use rustix::process::{Pid, Signal, kill_process_group as sys_kill_pg};
    let killed_group = i32::try_from(child.id())
        .ok()
        .and_then(Pid::from_raw)
        .is_some_and(|pid| sys_kill_pg(pid, Signal::KILL).is_ok());
    if !killed_group {
        drop(child.kill());
    }
}

#[cfg(all(target_os = "macos", not(unix)))]
fn kill_process_group(child: &mut std::process::Child) {
    drop(child.kill());
}

#[cfg(target_os = "macos")]
struct ChildGroupGuard {
    child: Option<std::process::Child>,
}

#[cfg(target_os = "macos")]
impl ChildGroupGuard {
    fn new(child: std::process::Child) -> Self {
        Self { child: Some(child) }
    }

    fn as_mut(&mut self) -> Option<&mut std::process::Child> {
        self.child.as_mut()
    }

    fn disarm(&mut self) {
        self.child = None;
    }

    fn kill_and_wait(&mut self) {
        if let Some(mut child) = self.child.take() {
            kill_process_group(&mut child);
            drop(child.wait());
        }
    }
}

#[cfg(target_os = "macos")]
impl Drop for ChildGroupGuard {
    fn drop(&mut self) {
        self.kill_and_wait();
    }
}

/// Runs `program args...` with piped stdout/stderr and a strict wall-clock timeout.
///
/// Isolates the spawned process in its own Unix process group so timeout/abnormal cleanup kills
/// all descendants. Checks `try_wait()` before declaring timeout and performs a non-blocking
/// drain on exit so a command that exits 0 while launching a background daemon inheriting
/// stdout/stderr (e.g. `container system start`) succeeds without timing out.
#[cfg(target_os = "macos")]
#[expect(
    clippy::disallowed_methods,
    reason = "desktop client invokes local Apple container CLI under a bounded timeout"
)]
pub(crate) fn run_command_with_timeout(
    program: &Path,
    args: &[&str],
    path_env: &str,
    timeout: Duration,
) -> Result<String, String> {
    use rustix::event::Timespec;

    let mut cmd = Command::new(program);
    cmd.args(args)
        .env("PATH", path_env)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("failed to launch {}: {e}", program.display()))?;

    let mut stdout = child.stdout.take();
    let mut stderr = child.stderr.take();
    let mut guard = ChildGroupGuard::new(child);
    let mut out_buf = Vec::new();
    let mut err_buf = Vec::new();
    let mut scratch = [0u8; 4096];

    let deadline = now_instant() + timeout;
    let status = loop {
        // Always check if the child already exited before declaring timeout so a command whose
        // background daemon keeps stdout/stderr open is never misreported as timed out.
        let wait_res = match guard.as_mut() {
            Some(c) => c.try_wait(),
            None => break Err("child missing".to_owned()),
        };
        match wait_res {
            Ok(Some(status)) => {
                guard.disarm();
                break Ok(status);
            }
            Ok(None) => {}
            Err(e) => {
                guard.kill_and_wait();
                break Err(format!("failed waiting on {}: {e}", program.display()));
            }
        }

        let now = now_instant();
        if now >= deadline {
            guard.kill_and_wait();
            break Err(format!("timed out after {}s", timeout.as_secs()));
        }

        let remaining = deadline.saturating_duration_since(now);
        let slice = remaining.min(Duration::from_millis(50));
        if stdout.is_none() && stderr.is_none() {
            // Both pipes already hit EOF; wait briefly before re-checking `try_wait`.
            #[expect(
                clippy::disallowed_methods,
                reason = "short poll interval after child stdout/stderr EOF before exit"
            )]
            std::thread::sleep(slice.min(Duration::from_millis(25)));
            continue;
        }

        let ts = Timespec {
            tv_sec: slice.as_secs().try_into().unwrap_or(0),
            tv_nsec: slice.subsec_nanos().into(),
        };
        let (out_ready, err_ready) = poll_pipe_pair(stdout.as_ref(), stderr.as_ref(), &ts);
        if out_ready {
            drain_pipe(&mut stdout, &mut out_buf, &mut scratch);
        }
        if err_ready {
            drain_pipe(&mut stderr, &mut err_buf, &mut scratch);
        }
    }?;

    // Perform one bounded non-blocking drain pass after exit so already-buffered bytes are
    // captured without ever blocking on descendants that inherited stdout/stderr.
    let zero = Timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    for _ in 0..8 {
        if stdout.is_none() && stderr.is_none() {
            break;
        }
        let (out_ready, err_ready) = poll_pipe_pair(stdout.as_ref(), stderr.as_ref(), &zero);
        if !out_ready && !err_ready {
            break;
        }
        let mut progressed = false;
        if out_ready {
            progressed |= drain_pipe(&mut stdout, &mut out_buf, &mut scratch);
        }
        if err_ready {
            progressed |= drain_pipe(&mut stderr, &mut err_buf, &mut scratch);
        }
        if !progressed && (stdout.is_some() || stderr.is_some()) {
            break;
        }
    }
    drop(stdout);
    drop(stderr);

    let stdout_str = String::from_utf8_lossy(&out_buf).trim().to_owned();
    let stderr_str = String::from_utf8_lossy(&err_buf).trim().to_owned();
    if status.success() {
        return Ok(stdout_str);
    }
    let detail = if !stderr_str.is_empty() {
        stderr_str
    } else {
        stdout_str
    };
    if detail.is_empty() {
        Err(format!("{} exited with {status}", program.display()))
    } else {
        Err(detail)
    }
}

#[cfg(target_os = "macos")]
fn poll_pipe_pair(
    stdout: Option<&std::process::ChildStdout>,
    stderr: Option<&std::process::ChildStderr>,
    timeout: &rustix::event::Timespec,
) -> (bool, bool) {
    use rustix::event::{PollFd, PollFlags, poll};

    let mut fds = Vec::with_capacity(2);
    let out_idx = stdout.map(|pipe| {
        let idx = fds.len();
        fds.push(PollFd::new(pipe, PollFlags::IN));
        idx
    });
    let err_idx = stderr.map(|pipe| {
        let idx = fds.len();
        fds.push(PollFd::new(pipe, PollFlags::IN));
        idx
    });
    let Ok(ready) = poll(&mut fds, Some(timeout)) else {
        return (false, false);
    };
    if ready == 0 {
        return (false, false);
    }
    let readable = PollFlags::IN | PollFlags::HUP | PollFlags::ERR;
    let out_ready = out_idx.is_some_and(|idx| fds[idx].revents().intersects(readable));
    let err_ready = err_idx.is_some_and(|idx| fds[idx].revents().intersects(readable));
    (out_ready, err_ready)
}

#[cfg(target_os = "macos")]
fn drain_pipe<R: std::io::Read>(
    pipe: &mut Option<R>,
    out: &mut Vec<u8>,
    scratch: &mut [u8],
) -> bool {
    let Some(reader) = pipe.as_mut() else {
        return false;
    };
    match reader.read(scratch) {
        Ok(0) | Err(_) => {
            *pipe = None;
            false
        }
        Ok(n) => {
            let avail = MAX_CAPTURED_BYTES.saturating_sub(out.len());
            out.extend_from_slice(&scratch[..n.min(avail)]);
            true
        }
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn timeout_kills_child_and_reports_timeout_error() {
        let err = run_command_with_timeout(
            Path::new("/bin/sh"),
            &["-c", "sleep 5"],
            "/bin:/usr/bin",
            Duration::from_millis(150),
        )
        .expect_err("sleeping subprocess should time out");
        assert!(err.contains("timed out"), "unexpected error: {err}");
    }

    #[test]
    fn captures_stderr_on_nonzero_exit() {
        let err = run_command_with_timeout(
            Path::new("/bin/sh"),
            &["-c", "echo boom >&2; exit 7"],
            "/bin:/usr/bin",
            Duration::from_secs(5),
        )
        .expect_err("nonzero subprocess should fail");
        assert!(err.contains("boom"), "unexpected stderr: {err}");
    }

    #[test]
    fn timeout_kills_process_group_descendants() {
        let dir = tempfile::Builder::new()
            .prefix("sw-pg-")
            .tempdir_in("/tmp")
            .expect("tempdir in /tmp");
        let pidfile = dir.path().join("child.pid");
        let pidfile_str = pidfile.display().to_string();

        let err = run_command_with_timeout(
            Path::new("/bin/sh"),
            &["-c", "sleep 30 & echo $! > \"$1\"; wait", "_", &pidfile_str],
            "/bin:/usr/bin",
            Duration::from_millis(250),
        )
        .expect_err("subprocess waiting on descendant should time out");
        assert!(err.contains("timed out"), "unexpected error: {err}");

        let raw_pid: i32 = std::fs::read_to_string(&pidfile)
            .expect("descendant pidfile should be written")
            .trim()
            .parse()
            .expect("valid descendant pid");
        let pid = rustix::process::Pid::from_raw(raw_pid).expect("positive pid");

        let wait_deadline = now_instant() + Duration::from_millis(500);
        let dead = loop {
            match rustix::process::test_kill_process(pid) {
                Err(rustix::io::Errno::SRCH) => break true,
                _ if now_instant() >= wait_deadline => break false,
                _ => {
                    #[expect(
                        clippy::disallowed_methods,
                        reason = "brief wait for launchd/init to reap killed descendant"
                    )]
                    std::thread::sleep(Duration::from_millis(15));
                }
            }
        };
        if !dead {
            let _ok = rustix::process::kill_process(pid, rustix::process::Signal::KILL).is_ok();
        }
        assert!(
            dead,
            "descendant pid {raw_pid} survived process-group kill on timeout"
        );
    }

    #[test]
    fn exited_child_with_inherited_pipe_descendant_succeeds_without_timeout() {
        let dir = tempfile::Builder::new()
            .prefix("sw-inherit-")
            .tempdir_in("/tmp")
            .expect("tempdir in /tmp");
        let pidfile = dir.path().join("bg.pid");
        let pidfile_str = pidfile.display().to_string();

        let started = now_instant();
        let res = run_command_with_timeout(
            Path::new("/bin/sh"),
            &[
                "-c",
                "sleep 0.6 & echo $! > \"$1\"; sleep 0.05; echo ok; exit 0",
                "_",
                &pidfile_str,
            ],
            "/bin:/usr/bin",
            Duration::from_millis(180),
        );
        let elapsed = started.elapsed();

        // Clean up the short-lived background sleeper so no orphan lingers.
        if let Ok(raw) = std::fs::read_to_string(&pidfile)
            && let Ok(raw_pid) = raw.trim().parse::<i32>()
            && let Some(pid) = rustix::process::Pid::from_raw(raw_pid)
        {
            let _ok = rustix::process::kill_process(pid, rustix::process::Signal::KILL).is_ok();
        }

        let out = res.expect("exited child with inherited pipe descendant must not time out");
        assert!(out.contains("ok"), "unexpected stdout: {out:?}");
        assert!(
            elapsed < Duration::from_millis(450),
            "expected prompt return without waiting for 0.6s sleeper, took {elapsed:?}"
        );
    }
}
