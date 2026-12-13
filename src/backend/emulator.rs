//! Follow a specific live forward without blocking the backend event loop.
use std::sync::{Arc, mpsc};
use std::time::Duration;

use rune::AppHandle;
use sw_client_core::{Core, Outcome, Subscription};

use super::worker_submit::handle_submit_intent;
use super::{BackendCommand, update_operation_record};
use crate::emulator_viewer::{self, Request, Target};
use crate::state::AppState;

pub(super) fn start(
    core: Option<Arc<Core>>,
    app: &AppHandle<AppState>,
    worker: &mpsc::Sender<BackendCommand>,
    subs: &mut Vec<Arc<Subscription>>,
    request: Request,
) {
    let target = request.target.clone();
    let Some(core) = core else {
        return finish(
            app,
            target,
            Some("Reconnect to the daemon before viewing.".into()),
        );
    };
    // Operation GET and cancel use the core's active context, even for an explicit submit.
    if core.context().as_deref().unwrap_or("default") != target.context {
        let msg = format!(
            "Switch to the {} context to manage this ADB forward.",
            target.context
        );
        return finish(app, target, Some(msg));
    }
    let (id, owned) = if let Some(id) = &request.reuse {
        (id.clone(), false)
    } else {
        let Some(binding) = handle_submit_intent(
            &core,
            app,
            worker,
            subs,
            sw_names::MACHINE_FORWARD_V1.into(),
            target.arguments(),
            format!("Forward ADB for {}", target.machine),
            Some(target.key.clone()),
            Some(target.context.clone()),
            Some(target.port.get()),
            false,
            None,
        ) else {
            return finish(app, target, None);
        };
        binding
    };
    let ui = app.clone();
    let session = core.clone();
    let operation = id.clone();
    #[expect(
        clippy::disallowed_methods,
        reason = "viewer thread waits for scrcpy and releases only its own forward"
    )]
    let started = std::thread::Builder::new()
        .name("emulator-viewer".into())
        .spawn(move || {
            let result = launch(&session, &ui, &operation, &request);
            let error = cleanup(&session, &operation, owned, result.err());
            finish(&ui, request.target, error);
        });
    if let Err(err) = started {
        let error = cleanup(
            &core,
            &id,
            owned,
            Some(format!("Cannot start viewer worker: {err}")),
        );
        finish(app, target, error);
    }
}

fn cleanup(core: &Core, id: &str, owned: bool, error: Option<String>) -> Option<String> {
    if owned
        && !core
            .cancel(id.into())
            .is_ok_and(|status| status.outcome == Outcome::Accepted)
    {
        return Some(format!(
            "{} Check and stop ADB forward {id} in Operations.",
            error.unwrap_or_default()
        ));
    }
    error
}

fn finish(app: &AppHandle<AppState>, target: Target, error: Option<String>) {
    app.update(move |state, _| {
        state.viewing_emulators.remove(&target);
        if let Some(msg) = error {
            state.set_error(msg);
        }
    });
}

fn binding<'a>(
    body: &'a serde_json::Value,
    target: &Target,
) -> Result<Option<(&'a str, u16)>, String> {
    let args = &body["arguments"];
    if args["machine"] != target.machine
        || args["instance"] != target.instance
        || args["guest_port"] != target.port.get()
    {
        return Err("The forward targets another machine, instance or port.".into());
    }
    let result = &body["result"];
    if result.get("listen_port").is_none() {
        return Ok(None);
    }
    if result["raw_tcp"] != true {
        return Err("This viewer requires a raw TCP forward.".into());
    }
    let host = result["listen_host"]
        .as_str()
        .ok_or("Missing loopback address.")?;
    let port = result["listen_port"]
        .as_u64()
        .and_then(|p| u16::try_from(p).ok())
        .ok_or("Invalid forward port.")?;
    if host != "127.0.0.1" || port == 0 {
        return Err("Expected a loopback listener on 127.0.0.1 with a non-zero port.".into());
    }
    Ok(Some((host, port)))
}

fn launch(
    core: &Core,
    app: &AppHandle<AppState>,
    id: &str,
    request: &Request,
) -> Result<(), String> {
    let port = wait_for_forward(core, app, id, &request.target, || false)?;
    let target = request.target.clone();
    let (tx, rx) = mpsc::sync_channel(1);
    app.update(move |state, _| {
        let _sent = tx.send(target.available(state) && state.viewing_emulators.contains(&target));
    });
    if rx.recv_timeout(Duration::from_secs(3)) != Ok(true) {
        return Err("The machine or emulator changed. Refresh before viewing.".into());
    }
    emulator_viewer::run(request, "127.0.0.1", port)
}

pub(super) fn wait_for_forward(
    core: &Core,
    app: &AppHandle<AppState>,
    id: &str,
    target: &Target,
    cancelled: impl Fn() -> bool,
) -> Result<u16, String> {
    for _ in 0..100 {
        if cancelled() {
            return Err("Viewer closed.".into());
        }
        let op = core
            .operation_raw(id.into())
            .map_err(|e| format!("Cannot check the forward: {e}"))?;
        if op.id != id
            || op.capability.as_deref() != Some(sw_names::MACHINE_FORWARD_V1)
            || op.terminal
            || op.cancel_requested
        {
            return Err("The forward is no longer active. Check Operations.".into());
        }
        let body: serde_json::Value =
            serde_json::from_str(&op.body).map_err(|_| "Invalid forward record.")?;
        if let Some((_, port)) = binding(&body, target)? {
            update_operation_record(app, &op);
            return Ok(port);
        }
        // Binding is ephemeral and emits no journal event. Poll only during startup.
        #[expect(
            clippy::disallowed_methods,
            reason = "bounded live listener check on the viewer thread"
        )]
        std::thread::sleep(Duration::from_millis(200));
    }
    Err("Forward timed out. Check pending approvals and update swd for live port reporting.".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn waits_for_a_live_tcp_listener_on_the_requested_machine_and_port() {
        let scene = AppState::scene_machines_mobile();
        let m = &scene.machines[0];
        let target = Target::new(m, &m.emulators[0]).expect("Android target");
        let args: serde_json::Value = serde_json::from_str(&target.arguments()).expect("arguments");
        let mut body = json!({"arguments":args});
        assert_eq!(binding(&body, &target), Ok(None));
        body["result"] = json!({"listen_host":"127.0.0.1","listen_port":45678,"raw_tcp":true});
        assert_eq!(binding(&body, &target), Ok(Some(("127.0.0.1", 45678))));
        for field in ["machine", "instance", "guest_port"] {
            let mut other = body.clone();
            other["arguments"][field] = json!("wrong");
            assert!(binding(&other, &target).is_err());
        }
        for host in ["localhost", "0.0.0.0", "127.0.0.2", "::1"] {
            body["result"]["listen_host"] = json!(host);
            assert!(binding(&body, &target).is_err());
        }
        body["result"]["listen_host"] = json!("127.0.0.1");
        body["result"]["listen_port"] = json!(0);
        assert!(binding(&body, &target).is_err());
        body["result"]["listen_port"] = json!(45678);
        body["result"]["raw_tcp"] = json!(false);
        assert!(binding(&body, &target).is_err());
    }
}
