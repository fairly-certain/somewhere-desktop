//! Fixture scenes for enrolled host folders (`hostdir`), attached ports (`_observed`),
//! fan-in service bindings, and stale pinned bindings.

use crate::bindings::{
    ATTACHED_SELECTION_PREFIX, IncarnationTransitionRow, ServiceBindingRow, ServiceWitnessView,
};
use crate::ingress::IngressEndpointRow;
use crate::model::{IssueItem, MachineInfo};
use crate::state::{AppState, MachineDetailTab};

fn hostdir_folder(name: &str, root: &str) -> MachineInfo {
    MachineInfo {
        key: format!("res_hostdir_{name}"),
        source: "local".into(),
        machine: format!("hostdir/{name}"),
        name: name.into(),
        provider: "hostdir".into(),
        provider_instance: "hostdir".into(),
        host: "actuallymaybe-linux".into(),
        context: None,
        platform: "linux-amd64".into(),
        observed: "running".into(),
        owner: "dmn_01mac".into(),
        owner_freshness: "current".into(),
        reachable: true,
        last_seen: "2026-12-29T02:20:00Z".into(),
        generation: 1,
        can_wake: false,
        can_sleep: false,
        ticket: None,
        frontend_url: None,
        mis_url: None,
        endpoints: Vec::new(),
        emulators: Vec::new(),
        preview_capable: false,
        folder_root: Some(root.into()),
        folder_mode: Some("enrolled".into()),
    }
}

fn lane_endpoint(
    machine: &str,
    service: &str,
    port: u16,
    provider_instance: &str,
    observed: bool,
    incarnation: Option<&str>,
) -> IngressEndpointRow {
    IngressEndpointRow {
        key: format!("dmn_01mac/{machine}/{service}"),
        source: "ingress".into(),
        authority: "dmn_01mac".into(),
        provider_instance: provider_instance.into(),
        machine: machine.into(),
        machine_generation: (!observed).then(|| "gen_1".into()),
        realm: None,
        service: service.into(),
        port,
        protocol: "http".into(),
        host_rewrite: "localhost".into(),
        state: "running".into(),
        pinned_localhost: false,
        exposure: "local-only".into(),
        observed,
        incarnation: incarnation.map(str::to_owned),
        mux_port: Some(7480),
    }
}

#[allow(clippy::too_many_arguments)]
fn mis_binding(
    binding_id: &str,
    consumer_scope: &str,
    listen_port: u16,
    mode: &str,
    status: &str,
    pinned_incarnation: Option<&str>,
    observed_incarnation: Option<&str>,
    shared_target: bool,
    consumer_count: usize,
    last_error: Option<&str>,
    transitions: Vec<IncarnationTransitionRow>,
) -> ServiceBindingRow {
    ServiceBindingRow {
        key: format!("dmn_01mac/bindings/{binding_id}"),
        source: "bindings".into(),
        authority: "dmn_01mac".into(),
        binding_id: binding_id.into(),
        consumer_scope: consumer_scope.into(),
        consumer_generation: Some("gen_1".into()),
        listen_port,
        listen_url: format!("http://127.0.0.1:{listen_port}/"),
        provider_instance: "hostdir".into(),
        machine: "mis-host".into(),
        machine_generation: Some("gen_1".into()),
        service: "mis".into(),
        target_port: 8080,
        host_rewrite: "localhost".into(),
        mode: mode.into(),
        pinned_incarnation: pinned_incarnation.map(str::to_owned),
        observed_incarnation: observed_incarnation.map(str::to_owned),
        status: status.into(),
        last_error: last_error.map(str::to_owned),
        shared_target,
        consumer_count,
        tap_enabled: false,
        fixture_ref: None,
        created_at: "2026-12-29T01:00:00Z".into(),
        expires_at: "2026-12-29T05:00:00Z".into(),
        transitions,
    }
}

impl AppState {
    /// Enrolled local `hostdir` folder with a declared route and a same-name observed port.
    #[must_use]
    pub(crate) fn scene_machines_folder() -> Self {
        let mut s = Self::scene_machines();
        s.machine_tab = MachineDetailTab::Access;
        s.local_tailscale_peer = Some("actuallymaybe-linux".into());

        let folder = hostdir_folder("fe-9758", "/home/dev/fe-9758");
        let selected_key = folder.unique_key();
        s.machines.push(folder);
        s.selected_machine = Some(selected_key);
        s.selected_attached_port = None;

        s.ingress_endpoints.push(lane_endpoint(
            "fe-9758", "web", 5173, "hostdir", false, None,
        ));
        s.ingress_endpoints.push(lane_endpoint(
            "fe-9758",
            "storybook",
            6006,
            "_observed",
            true,
            Some("boot-1:pid:14201:88210"),
        ));
        s
    }

    /// Standalone `_observed` endpoint with no matching machine/folder row and one active binding.
    #[must_use]
    pub(crate) fn scene_machines_attached_port() -> Self {
        let mut s = Self::scene_machines();
        s.machine_tab = MachineDetailTab::Access;
        s.local_tailscale_peer = Some("actuallymaybe-linux".into());

        s.ingress_endpoints.push(lane_endpoint(
            "fe-master",
            "web",
            30000,
            "_observed",
            true,
            Some("boot-1:pid:2050886:91362848"),
        ));
        s.selected_machine = None;
        s.selected_attached_port = Some(format!("{ATTACHED_SELECTION_PREFIX}dmn_01mac:fe-master"));

        s.bindings.push(mis_binding(
            "bnd_1",
            "fe-master",
            45935,
            "follow",
            "active",
            None,
            Some("boot-1:pid:30120:44100"),
            false,
            1,
            None,
            Vec::new(),
        ));
        s
    }

    /// Three frontends sharing one `mis-host/mis` backend with an inline observed witness.
    #[must_use]
    pub(crate) fn scene_machines_fan_in() -> Self {
        let mut s = Self::scene_machines_folder();
        s.machine_tab = MachineDetailTab::Access;
        s.local_tailscale_peer = Some("actuallymaybe-linux".into());

        let fe_a = hostdir_folder("fe-a", "/home/dev/fe-a");
        let fe_a_key = fe_a.unique_key();
        s.machines.push(fe_a);
        s.machines.push(hostdir_folder("fe-b", "/home/dev/fe-b"));
        s.machines.push(hostdir_folder("fe-c", "/home/dev/fe-c"));
        s.machines
            .push(hostdir_folder("mis-host", "/home/dev/mis-host"));
        s.selected_machine = Some(fe_a_key);
        s.selected_attached_port = None;

        s.ingress_endpoints.push(lane_endpoint(
            "mis-host", "mis", 8080, "hostdir", false, None,
        ));

        let live_inc = "boot-1:pid:30120:44100";
        for (id, consumer, port) in [
            ("bnd_1", "fe-a", 45935),
            ("bnd_2", "fe-b", 45936),
            ("bnd_3", "fe-c", 45937),
        ] {
            s.bindings.push(mis_binding(
                id,
                consumer,
                port,
                "follow",
                "active",
                None,
                Some(live_inc),
                true,
                3,
                None,
                Vec::new(),
            ));
        }

        s.binding_witnesses.insert(
            "bnd_1".into(),
            ServiceWitnessView {
                epistemic_status: "observed".into(),
                reason: "upstream answered HTTP 200 without echoing X-Somewhere-Witness-Nonce"
                    .into(),
                binding_id: Some("bnd_1".into()),
                consumer_scope: Some("fe-a".into()),
                target_endpoint: Some("mis-host/mis".into()),
                mode: Some("follow".into()),
                pinned_incarnation: None,
                observed_incarnation: Some(live_inc.into()),
                incarnation_match: Some(true),
                shared_target: true,
                consumer_count: 3,
                request_nonce: "nonce-fan-in-001".into(),
                probe_status: Some(200),
                responding_revision: None,
                echoed_nonce: None,
                expected_revision: None,
                revision_match: None,
                fixture_ref: None,
                responding_fixture_ref: None,
                fixture_match: None,
                observed_at: "2026-12-29T02:22:00Z".into(),
                source: "witness".into(),
            },
        );
        s
    }

    /// Broken pinned binding whose backend restarted, paired with a 410 witness and drift issue.
    #[must_use]
    pub(crate) fn scene_machines_binding_stale() -> Self {
        let mut s = Self::scene_machines_folder();
        s.machine_tab = MachineDetailTab::Access;

        let pinned_inc = "boot-1:pid:1001:100";
        let live_inc = "boot-1:pid:2044:900";
        let reason = format!("pinned incarnation {pinned_inc} does not match live {live_inc}");

        s.bindings.push(mis_binding(
            "bnd_4",
            "fe-9758",
            45940,
            "pin",
            "incarnation_mismatch",
            Some(pinned_inc),
            Some(live_inc),
            false,
            1,
            Some(&reason),
            vec![IncarnationTransitionRow {
                from: Some(pinned_inc.into()),
                to: Some(live_inc.into()),
                at: "2026-12-29T02:24:10Z".into(),
            }],
        ));

        s.binding_witnesses.insert(
            "bnd_4".into(),
            ServiceWitnessView {
                epistemic_status: "observed".into(),
                reason,
                binding_id: Some("bnd_4".into()),
                consumer_scope: Some("fe-9758".into()),
                target_endpoint: Some("mis-host/mis".into()),
                mode: Some("pin".into()),
                pinned_incarnation: Some(pinned_inc.into()),
                observed_incarnation: Some(live_inc.into()),
                incarnation_match: Some(false),
                shared_target: false,
                consumer_count: 1,
                request_nonce: "nonce-stale-004".into(),
                probe_status: Some(410),
                responding_revision: None,
                echoed_nonce: None,
                expected_revision: None,
                revision_match: None,
                fixture_ref: None,
                responding_fixture_ref: None,
                fixture_match: None,
                observed_at: "2026-12-29T02:24:15Z".into(),
                source: "witness".into(),
            },
        );

        s.issues.push(IssueItem {
            id: "binding:local:bnd_4:incarnation_mismatch".into(),
            category: "drift".into(),
            severity: "warn".into(),
            host: Some("actuallymaybe-linux".into()),
            instance: Some("hostdir".into()),
            machine: Some("fe-9758".into()),
            context: None,
            title: "Backend restarted for fe-9758 -> mis-host/mis".into(),
            detail: "Pinned binding bnd_4 (http://127.0.0.1:45940/) is refusing requests because mis-host/mis restarted with a new process.".into(),
            hint: Some("sw ingress rebind bnd_4".into()),
            remediation: Some("open_access".into()),
            technical_detail: None,
            stale: false,
        });
        s
    }
}
