//! Worker-side handlers for zero-trust seat custody commands (ADR-006, Wave 6), on
//! `sw-client-core`'s `devices_seat_*` calls and `seat_auth` signing.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use plugged_in_protocol::StressDirective;
use rune::AppHandle;
use sw_client_core::seat_auth::SoftwareP256Identity;
use sw_client_core::{ControllerKey, Core, SeatPairRedeemRequest, SeatPairUri};

use crate::backend::devices::DeviceWorker;
use crate::errors::format_core_error;
use crate::seat_custody::{
    LockdownOutcome, MintedPair, access_request_submit_json, decode_seat_list_json,
    dismiss_access_request_json, grant_device_request_json, now_unix_s, pair_request_json,
    revoke_request_json,
};
use crate::state::AppState;

/// Seat custody and live stress commands, routed by [`handle`].
#[derive(Debug, Clone)]
pub(crate) enum SeatCommand {
    /// Emergency Seat Lockdown (`locked: true`): close every seat and screen session on this
    /// host and revoke unattended leases; `false` clears it (`POST /v1/devices/seat/lockdown`).
    Lockdown { locked: bool },
    /// Mint a single-use `sw://pair?...` link on this host (`POST /v1/devices/seat/pair`).
    Pair { caps_preset: String },
    /// Redeem a verified `sw://pair?...` link with this desktop's signed P-256 controller key
    /// (`POST /v1/devices/seat/redeem`).
    Redeem { uri: SeatPairUri, label: String },
    /// Revoke one grant on this host (`POST /v1/devices/seat/revoke`).
    Revoke { grant_id: String },
    /// Grant a paired controller device access on this host (`POST /v1/devices/seat/grant`).
    GrantDevice {
        controller_key_id: String,
        controller_spki_b64: String,
        label: String,
        caps_preset: String,
    },
    /// Ask a federated peer to record a pending access request (`POST /v1/devices/seat/access-request`).
    RequestPeerAccess {
        peer_daemon: String,
        peer_label: String,
        controller_key_id: String,
        label: String,
    },
    /// Dismiss a pending local access request (`POST /v1/devices/seat/access-request/dismiss`).
    DismissAccessRequest { controller_key_id: String },
    /// Send a `STRS` stress directive to the live screen session's host.
    Stress(StressDirective),
    /// Write the live screen session's flight-recorder bundle to disk.
    ExportFlightBundle,
}

/// Runs one [`SeatCommand`] on the backend worker.
pub(super) fn handle(
    cmd: SeatCommand,
    device_worker: &DeviceWorker,
    core: Option<Arc<Core>>,
    app: &AppHandle<AppState>,
    store_path: &str,
) {
    match cmd {
        SeatCommand::Lockdown { locked } => device_worker.urgent.lockdown(locked),
        SeatCommand::Pair { caps_preset } => pair(core.as_deref(), app, &caps_preset),
        SeatCommand::Redeem { uri, label } => {
            pair_redeem(core.as_deref(), app, store_path, &uri, &label);
            if let Some(core) = core {
                device_worker.refresh_after_action(core);
            }
        }
        SeatCommand::Revoke { grant_id } => {
            revoke(core.as_deref(), app, &grant_id);
            if let Some(core) = core {
                device_worker.refresh_after_action(core);
            }
        }
        SeatCommand::GrantDevice {
            controller_key_id,
            controller_spki_b64,
            label,
            caps_preset,
        } => {
            grant_device(
                core.as_deref(),
                app,
                &controller_key_id,
                &controller_spki_b64,
                &label,
                &caps_preset,
            );
            if let Some(core) = core {
                device_worker.refresh_after_action(core);
            }
        }
        SeatCommand::RequestPeerAccess {
            peer_daemon,
            peer_label,
            controller_key_id,
            label,
        } => {
            request_peer_access(
                core.as_deref(),
                app,
                &peer_daemon,
                &peer_label,
                &controller_key_id,
                &label,
            );
            if let Some(core) = core {
                device_worker.refresh_after_action(core);
            }
        }
        SeatCommand::DismissAccessRequest { controller_key_id } => {
            dismiss_access_request(core.as_deref(), app, &controller_key_id);
            if let Some(core) = core {
                device_worker.refresh_after_action(core);
            }
        }
        SeatCommand::Stress(directive) => device_worker.enqueue_screen_stress(directive),
        SeatCommand::ExportFlightBundle => device_worker.enqueue_screen_export_flight_bundle(),
    }
}

/// This desktop's software P-256 controller key, next to the client store.
const CONTROLLER_KEY_FILE: &str = "seat-controller-p256.pk8";

const NO_DAEMON: &str = "The Somewhere daemon is not running";

/// Emergency Seat Lockdown (`locked: true`) or its clear (`false`) through
/// `devices_seat_lockdown_json`. An engage also closes this desktop's own viewer and KVM
/// sessions, even when the daemon call fails.
pub(super) fn lockdown(
    urgent: &super::devices::Urgent,
    core: Option<Arc<Core>>,
    app: AppHandle<AppState>,
    locked: bool,
) {
    urgent.lockdown_rpc(
        locked,
        move || {
            core.ok_or_else(|| NO_DAEMON.to_owned())?
                .devices_seat_lockdown_json(locked)
                .map_err(|e| format_core_error("Couldn't change emergency lockdown", &e).0)
        },
        move |answer| {
            let outcome = answer.and_then(|raw| LockdownOutcome::from_answer(&raw));
            // ast-grep-ignore: no-unconditional-ui-update -- lockdown result updates custody state and shows toast
            app.update(move |s, _tx| match outcome {
                Ok(outcome) => {
                    s.devices.custody.apply_lockdown(outcome);
                    s.set_toast(outcome.summary());
                }
                Err(err) => {
                    s.devices.custody.fail_lockdown(err.clone());
                    s.set_toast(err);
                }
            });
            app.update_if(|s, _| {
                if let Some(worker) = &s.backend {
                    worker.send(super::BackendCommand::RefreshDeviceSeats);
                }
                false
            });
        },
    );
}

/// Mints a single-use pairing link on this host.
fn pair(core: Option<&Core>, app: &AppHandle<AppState>, caps_preset: &str) {
    let minted = match core {
        Some(core) => core
            .devices_seat_pair_json(pair_request_json(caps_preset))
            .map_err(|e| format_core_error("Couldn't create a pairing link", &e).0)
            .and_then(|raw| MintedPair::from_answer(&raw)),
        None => Err(NO_DAEMON.to_owned()),
    };
    // ast-grep-ignore: no-unconditional-ui-update -- pairing mint action transitions busy/minted/error state
    app.update(move |s, _tx| {
        let pairing = &mut s.devices.custody.pairing;
        pairing.busy = false;
        match minted {
            Ok(minted) => {
                pairing.error = None;
                pairing.minted = Some(minted);
                s.clear_copied(crate::seat_custody::PAIRING_COPY_MINTED_KEY);
            }
            Err(err) => pairing.error = Some(err),
        }
    });
}

/// Redeems a verified pairing link with a signed `sw-seat-pair-v1` body.
fn pair_redeem(
    core: Option<&Core>,
    app: &AppHandle<AppState>,
    store_path: &str,
    uri: &SeatPairUri,
    label: &str,
) {
    let result = core.ok_or_else(|| NO_DAEMON.to_owned()).and_then(|core| {
        let key = load_or_create_controller_key(&controller_key_path(Path::new(store_path)))?;
        let ts = i64::try_from(now_unix_s()).unwrap_or(i64::MAX);
        let signed = SeatPairRedeemRequest::sign(&key, &uri.token, label, ts)
            .map_err(|e| format!("Couldn't sign the pairing redemption: {e}"))?;
        let body = serde_json::to_string(&signed)
            .map_err(|e| format!("Couldn't encode the pairing redemption: {e}"))?;
        let raw = core.devices_seat_redeem_json(body).map_err(|e| {
            format_core_error(&format!("Couldn't redeem the link for {}", uri.daemon), &e).0
        })?;
        let v: serde_json::Value = serde_json::from_str(&raw).unwrap_or_default();
        let grant = v
            .get("grant_id")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("a new grant");
        Ok(format!(
            "Paired as {} on {} ({grant})",
            key.key_id(),
            uri.daemon
        ))
    });
    // ast-grep-ignore: no-unconditional-ui-update -- pairing redeem action transitions busy/notice/error state and shows toast
    app.update(move |s, _tx| {
        let pairing = &mut s.devices.custody.pairing;
        pairing.busy = false;
        match result {
            Ok(note) => {
                pairing.error = None;
                pairing.notice = Some(note.clone());
                s.set_toast(note);
            }
            Err(err) => pairing.error = Some(err),
        }
    });
}

/// Revokes one grant on this host and ends its sessions.
fn revoke(core: Option<&Core>, app: &AppHandle<AppState>, grant_id: &str) {
    let result = match core {
        Some(core) => core
            .devices_seat_revoke_json(revoke_request_json(grant_id))
            .map_err(|e| format_core_error("Couldn't remove device access", &e).0),
        None => Err(NO_DAEMON.to_owned()),
    };
    let decoded_list = core
        .and_then(|c| c.devices_seat_list_json().ok())
        .and_then(|raw| decode_seat_list_json(&raw).ok());
    let grant_id = grant_id.to_owned();
    // ast-grep-ignore: no-unconditional-ui-update -- revoke action applies refreshed seat list and shows toast
    app.update(move |s, _tx| {
        if let Some(list) = decoded_list {
            let _ = s.devices.custody.apply_seat_list_decoded(list);
        }
        match result {
            Ok(_) => s.set_toast(format!("Revoked {grant_id}")),
            Err(err) => s.set_toast(err),
        }
    });
}

fn display_device_label<'a>(label: &'a str, controller_key_id: &'a str) -> &'a str {
    let trimmed = label.trim();
    if trimmed.is_empty() {
        controller_key_id
    } else {
        trimmed
    }
}

/// Grants a paired hardware controller access on this host (`POST /v1/devices/seat/grant`).
fn grant_device(
    core: Option<&Core>,
    app: &AppHandle<AppState>,
    controller_key_id: &str,
    controller_spki_b64: &str,
    label: &str,
    caps_preset: &str,
) {
    let result = match core {
        Some(core) => core
            .devices_seat_grant_json(grant_device_request_json(
                controller_key_id,
                controller_spki_b64,
                label,
                caps_preset,
            ))
            .map_err(|e| format_core_error("Couldn't allow device", &e).0),
        None => Err(NO_DAEMON.to_owned()),
    };
    let decoded_list = core
        .and_then(|c| c.devices_seat_list_json().ok())
        .and_then(|raw| decode_seat_list_json(&raw).ok());
    let toast = match result {
        Ok(_) => {
            let name = display_device_label(label, controller_key_id);
            if caps_preset == "view" {
                format!("Allowed {name} (view only)")
            } else {
                format!("Allowed {name} for 90 days")
            }
        }
        Err(err) => err,
    };
    // ast-grep-ignore: no-unconditional-ui-update -- grant action applies refreshed seat list and shows toast
    app.update(move |s, _tx| {
        if let Some(list) = decoded_list {
            let _ = s.devices.custody.apply_seat_list_decoded(list);
        }
        s.set_toast(toast);
    });
}

/// Asks a federated peer to record a pending access request (`POST /v1/devices/seat/access-request`).
fn request_peer_access(
    core: Option<&Core>,
    app: &AppHandle<AppState>,
    peer_daemon: &str,
    peer_label: &str,
    controller_key_id: &str,
    label: &str,
) {
    let result = match core {
        Some(core) => core
            .devices_seat_access_request_json(access_request_submit_json(
                peer_daemon,
                controller_key_id,
            ))
            .map_err(|e| {
                format_core_error(&format!("Couldn't request access on {peer_label}"), &e).0
            }),
        None => Err(NO_DAEMON.to_owned()),
    };
    let toast = match result {
        Ok(raw) => {
            let name = display_device_label(label, controller_key_id);
            let status = serde_json::from_str::<serde_json::Value>(&raw)
                .ok()
                .and_then(|v| {
                    v.get("status")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_owned)
                });
            if status.as_deref() == Some("already_granted") {
                format!("{name} already has access on {peer_label}")
            } else {
                format!(
                    "Requested access on {peer_label} for {name}. Approve it in Somewhere on {peer_label}."
                )
            }
        }
        Err(err) => err,
    };
    // ast-grep-ignore: no-unconditional-ui-update -- access request action shows result toast
    app.update(move |s, _tx| {
        s.set_toast(toast);
    });
}

/// Dismisses one pending local access request (`POST /v1/devices/seat/access-request/dismiss`).
fn dismiss_access_request(core: Option<&Core>, app: &AppHandle<AppState>, controller_key_id: &str) {
    let result = match core {
        Some(core) => core
            .devices_seat_dismiss_access_request_json(dismiss_access_request_json(
                controller_key_id,
            ))
            .map_err(|e| format_core_error("Couldn't dismiss access request", &e).0),
        None => Err(NO_DAEMON.to_owned()),
    };
    let decoded_list = core
        .and_then(|c| c.devices_seat_list_json().ok())
        .and_then(|raw| decode_seat_list_json(&raw).ok());
    let toast = match result {
        Ok(_) => "Dismissed access request".to_owned(),
        Err(err) => err,
    };
    // ast-grep-ignore: no-unconditional-ui-update -- dismiss action applies refreshed seat list and shows toast
    app.update(move |s, _tx| {
        if let Some(list) = decoded_list {
            let _ = s.devices.custody.apply_seat_list_decoded(list);
        }
        s.set_toast(toast);
    });
}

fn controller_key_path(store_path: &Path) -> PathBuf {
    store_path.with_file_name(CONTROLLER_KEY_FILE)
}

/// Loads this desktop's P-256 controller key, or makes one (PKCS#8 DER, owner-only).
fn load_or_create_controller_key(path: &Path) -> Result<ControllerKey, String> {
    let identity = match std::fs::read(path) {
        Ok(der) => SoftwareP256Identity::from_pkcs8_der(&der).map_err(|e| {
            format!(
                "The controller key at {} is unreadable: {e}",
                path.display()
            )
        })?,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            let identity = SoftwareP256Identity::generate()
                .map_err(|e| format!("Couldn't make a controller key: {e}"))?;
            let der = identity
                .to_pkcs8_der()
                .map_err(|e| format!("Couldn't encode the controller key: {e}"))?;
            write_private(path, &der)
                .map_err(|e| format!("Couldn't save the controller key: {e}"))?;
            identity
        }
        Err(err) => {
            return Err(format!(
                "Couldn't read the controller key at {}: {err}",
                path.display()
            ));
        }
    };
    ControllerKey::new(Arc::new(identity)).map_err(|e| format!("Bad controller key: {e}"))
}

#[expect(
    clippy::disallowed_methods,
    reason = "debt(files): desktop client creates its 0600 P-256 controller key once with create_new + sync_all"
)]
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    let mut file = opts.open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

#[cfg(test)]
mod tests {
    use sw_client_core::SystemClock;
    use sw_client_core::fake::FakeDaemon;
    use sw_client_core::fixture::load_client_fixture;

    use super::*;
    use crate::backend::make_core_config;
    use crate::seat_custody::SeatCustodyState;

    #[test]
    fn seat_custody_calls_round_trip_through_core() {
        let fixture_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        let fixture =
            load_client_fixture(fixture_root.join("client-s1.yaml").display().to_string())
                .expect("load client-s1 fixture");
        let dir = tempfile::Builder::new()
            .prefix("sw-seat-")
            .tempdir_in("/tmp")
            .expect("tempdir");
        let sock = dir.path().join("sw.sock");
        let store = dir.path().join("desktop-core.db");
        let fake = FakeDaemon::start(
            sock.display().to_string(),
            fixture_root.display().to_string(),
            fixture.setup,
            Arc::new(SystemClock),
        )
        .expect("start fake daemon");
        let core =
            Core::new(make_core_config(sock.display().to_string(), &store)).expect("open core");

        let mut custody = SeatCustodyState::default();
        let list = core.devices_seat_list_json().expect("seat list");
        custody.apply_seat_list_json(&list).expect("decodes");
        assert!(!custody.lockdown.locked);

        let minted = MintedPair::from_answer(
            &core
                .devices_seat_pair_json(pair_request_json("interactive"))
                .expect("seat pair"),
        )
        .expect("minted link parses");
        let uri = sw_client_core::seat_auth::parse_seat_pair_uri(minted.uri).expect("uri");

        let key = load_or_create_controller_key(&controller_key_path(&store)).expect("key");
        let signed = SeatPairRedeemRequest::sign(&key, &uri.token, "desk", 1).expect("sign");
        let body = serde_json::to_string(&signed).expect("encode");
        let redeemed: serde_json::Value =
            serde_json::from_str(&core.devices_seat_redeem_json(body).expect("redeem"))
                .expect("json");
        assert_eq!(redeemed["request"]["controller_key_id"], key.key_id());

        let revoked: serde_json::Value = serde_json::from_str(
            &core
                .devices_seat_revoke_json(revoke_request_json("sgr_x"))
                .expect("revoke"),
        )
        .expect("json");
        assert_eq!(revoked["request"]["grant_id"], "sgr_x");

        let outcome =
            LockdownOutcome::from_answer(&core.devices_seat_lockdown_json(true).expect("lockdown"))
                .expect("lockdown answer");
        assert!(outcome.locked);
        custody.apply_lockdown(outcome);
        assert!(custody.lockdown.locked);
        let cleared =
            LockdownOutcome::from_answer(&core.devices_seat_lockdown_json(false).expect("clear"))
                .expect("clear answer");
        assert!(!cleared.locked);
        drop(fake);
    }

    #[test]
    fn controller_key_is_made_once_then_reloaded() {
        let dir = tempfile::Builder::new()
            .prefix("sw-ctl-key-")
            .tempdir_in("/tmp")
            .expect("tempdir");
        let path = controller_key_path(&dir.path().join("desktop-core.db"));
        assert!(path.ends_with(CONTROLLER_KEY_FILE));
        let first = load_or_create_controller_key(&path).expect("create");
        assert!(first.key_id().starts_with("p256:"));
        let second = load_or_create_controller_key(&path).expect("reload");
        assert_eq!(first.key_id(), second.key_id());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&path).expect("meta").permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let signed = SeatPairRedeemRequest::sign(&second, "tok", "desk", 1).expect("sign");
        signed.verify().expect("verifies");
    }

    #[test]
    fn federated_custody_commands_round_trip_through_fake_daemon() {
        let fixture_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        let fixture =
            load_client_fixture(fixture_root.join("client-s1.yaml").display().to_string())
                .expect("load client-s1 fixture");
        let dir = tempfile::Builder::new()
            .prefix("sw-seat-fed-")
            .tempdir_in("/tmp")
            .expect("tempdir");
        let sock = dir.path().join("sw.sock");
        let store = dir.path().join("desktop-core.db");
        let fake = FakeDaemon::start(
            sock.display().to_string(),
            fixture_root.display().to_string(),
            fixture.setup,
            Arc::new(SystemClock),
        )
        .expect("start fake daemon");
        let core =
            Core::new(make_core_config(sock.display().to_string(), &store)).expect("open core");

        let app = rune::App::new(rune::AppSpec::new(
            "test-custody-fed",
            (800.0, 600.0),
            AppState::default,
            crate::ui::view,
        ));
        let handle = app.handle();

        // 1. GrantDevice interactive + view-only
        let granted: serde_json::Value = serde_json::from_str(
            &core
                .devices_seat_grant_json(grant_device_request_json(
                    "p256:0123456789abcdef",
                    "SPKI_TEST",
                    "iPhone",
                    "interactive",
                ))
                .expect("grant"),
        )
        .expect("json");
        assert_eq!(granted["request"]["principal_kind"], "device");
        assert_eq!(granted["request"]["principal_id"], "p256:0123456789abcdef");
        assert_eq!(granted["request"]["principal_spki_b64"], "SPKI_TEST");
        assert_eq!(granted["request"]["caps_preset"], "interactive");

        grant_device(
            Some(&core),
            &handle,
            "p256:0123456789abcdef",
            "SPKI_TEST",
            "iPhone",
            "interactive",
        );
        grant_device(
            Some(&core),
            &handle,
            "p256:0123456789abcdef",
            "SPKI_TEST",
            "iPhone",
            "view",
        );

        // 2. RequestPeerAccess
        let requested: serde_json::Value = serde_json::from_str(
            &core
                .devices_seat_access_request_json(access_request_submit_json(
                    "dmn_peer",
                    "p256:0123456789abcdef",
                ))
                .expect("access request"),
        )
        .expect("json");
        assert_eq!(requested["status"], "pending");
        assert_eq!(requested["request"]["peer"], "dmn_peer");
        assert_eq!(
            requested["request"]["controller_key_id"],
            "p256:0123456789abcdef"
        );
        request_peer_access(
            Some(&core),
            &handle,
            "dmn_peer",
            "studio-mac",
            "p256:0123456789abcdef",
            "iPhone",
        );

        // 3. DismissAccessRequest
        let dismissed: serde_json::Value = serde_json::from_str(
            &core
                .devices_seat_dismiss_access_request_json(dismiss_access_request_json(
                    "p256:0123456789abcdef",
                ))
                .expect("dismiss"),
        )
        .expect("json");
        assert_eq!(dismissed["dismissed"], true);
        assert_eq!(
            dismissed["request"]["controller_key_id"],
            "p256:0123456789abcdef"
        );
        dismiss_access_request(Some(&core), &handle, "p256:0123456789abcdef");

        drop(fake);
    }
}
