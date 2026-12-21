//! Platform launcher for starting the single-owner local Plugged-In Agent from Somewhere Desktop.

/// Starts the local single-owner `Plugged-In Agent` without stealing window focus.
#[cfg(target_os = "macos")]
#[expect(
    clippy::disallowed_methods,
    reason = "desktop client launches independent single-owner Plugged-In Agent app"
)]
pub(super) fn launch_local_plugged_in_agent() -> Result<&'static str, String> {
    use std::path::PathBuf;
    use std::process::{Command, Stdio};

    let mut candidates = vec![PathBuf::from("/Applications/Plugged-In Agent.app")];
    if let Some(home) = std::env::var_os("HOME") {
        candidates.push(PathBuf::from(home).join("Applications/Plugged-In Agent.app"));
    }
    let mut cmd = Command::new("open");
    cmd.arg("-g");
    if let Some(bundle) = candidates.into_iter().find(|p| p.exists()) {
        cmd.arg(bundle);
    } else {
        cmd.args(["-a", "Plugged-In Agent"]);
    }
    let out = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("failed to run `open`: {e}"))?;
    if out.status.success() {
        Ok("Started Plugged-In Agent")
    } else {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        if stderr.is_empty() {
            Err("Plugged-In Agent.app could not be opened from /Applications".into())
        } else {
            Err(stderr)
        }
    }
}

/// Starts the local single-owner `plugged-in-agent` via systemd user service or binary fallback.
#[cfg(target_os = "linux")]
#[expect(
    clippy::disallowed_methods,
    reason = "desktop client launches independent single-owner plugged-in-agent user service or binary"
)]
pub(super) fn launch_local_plugged_in_agent() -> Result<&'static str, String> {
    use std::path::PathBuf;
    use std::process::{Command, Stdio};

    if let Ok(out) = Command::new("systemctl")
        .args(["--user", "start", "plugged-in-agent.service"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        && out.status.success()
    {
        return Ok("Started Plugged-In Agent");
    }

    let bin = std::env::var_os("HOME")
        .map(|h| PathBuf::from(h).join(".local/bin/plugged-in-agent"))
        .filter(|p| p.is_file())
        .unwrap_or_else(|| PathBuf::from("plugged-in-agent"));
    Command::new(&bin)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("failed to start {}: {e}", bin.display()))?;
    Ok("Started Plugged-In Agent")
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub(super) fn launch_local_plugged_in_agent() -> Result<&'static str, String> {
    Err("Starting Plugged-In Agent is only supported on macOS and Linux".into())
}
