//! Federated mesh fixture scene (`federated-mesh`) showcasing Linux Firecracker, macOS Apple,
//! US Boat, and EU Daytona across two Tailnet peers with resolved hostnames and cloud preview URLs.

use std::collections::BTreeMap;

use crate::ingress::IngressEndpointRow;
use crate::model::{
    DaemonInfoView, DaemonStatus, MachineEndpointInfo, MachineInfo, ProviderItem, ResolvedPreview,
};
use crate::platform::{Capabilities, HostOs};
use crate::state::{AppState, MachineDetailTab, Section};

impl AppState {
    /// Multi-peer federated mesh scene: Linux `firecracker` + Mac `apple` + US `boat` + EU `daytona`.
    #[must_use]
    pub(crate) fn scene_federated_mesh() -> Self {
        let mut s = Self {
            section: Section::Machines,
            ..Self::scene_machines()
        };
        s.machine_tab = MachineDetailTab::Access;
        s.capabilities = Capabilities::for_os(HostOs::Linux);
        s.context_name = "work".into();
        s.daemon_status = DaemonStatus::Connected;
        s.daemon_info = Some(DaemonInfoView {
            id: "dmn_01linux".into(),
            build: "somewhere 0.10.0-dev".into(),
            epoch: 5,
            api_min: Some(9),
            api_max: Some(9),
            cached: false,
            age_ms: 0,
        });
        s.peer_names = BTreeMap::from([
            ("dmn_01linux".into(), "actuallymaybe-linux".into()),
            ("dmn_02mac".into(), "michels-macbook-pro".into()),
        ]);
        s.peer_labels = BTreeMap::from([
            ("dmn_01linux".into(), "actuallymaybe-linux".into()),
            ("dmn_02mac".into(), "michels-macbook-pro".into()),
        ]);
        s.peer_reachable =
            BTreeMap::from([("dmn_01linux".into(), true), ("dmn_02mac".into(), true)]);
        s.providers = vec![
            ProviderItem {
                key: "dmn_01linux:local".into(),
                owner: "dmn_01linux".into(),
                source: "providers".into(),
                reachable: true,
                locality: Some("local".into()),
                instance: "local".into(),
                kind: "firecracker".into(),
                health: "ok".into(),
                primary: true,
                resources: 1,
                memory_label: "4096 / 32768 MiB".into(),
                cost_label: "local".into(),
            },
            ProviderItem {
                key: "dmn_02mac:local".into(),
                owner: "dmn_02mac".into(),
                source: "dmn_02mac/providers".into(),
                reachable: true,
                locality: Some("local".into()),
                instance: "local".into(),
                kind: "apple".into(),
                health: "ok".into(),
                primary: false,
                resources: 1,
                memory_label: "host managed".into(),
                cost_label: "local".into(),
            },
            ProviderItem {
                key: "dmn_01linux:boat-us".into(),
                owner: "dmn_01linux".into(),
                source: "providers".into(),
                reachable: true,
                locality: Some("US · iad".into()),
                instance: "boat-us".into(),
                kind: "boat".into(),
                health: "ok".into(),
                primary: false,
                resources: 1,
                memory_label: "8192 / 65536 MiB".into(),
                cost_label: "USD 0.080/h".into(),
            },
            ProviderItem {
                key: "dmn_01linux:daytona-eu".into(),
                owner: "dmn_01linux".into(),
                source: "providers".into(),
                reachable: true,
                locality: Some("EU · fra".into()),
                instance: "daytona-eu".into(),
                kind: "daytona".into(),
                health: "ok".into(),
                primary: false,
                resources: 1,
                memory_label: "4096 / 32768 MiB".into(),
                cost_label: "EUR 0.095/h".into(),
            },
        ];
        s.machines = vec![
            MachineInfo {
                key: "res_fc_api-worker".into(),
                source: "local".into(),
                machine: "firecracker/api-worker".into(),
                name: "api-worker".into(),
                provider: "firecracker".into(),
                provider_instance: "local".into(),
                host: "actuallymaybe-linux".into(),
                platform: "linux-amd64".into(),
                context: None,
                observed: "running".into(),
                owner: "dmn_01linux".into(),
                owner_freshness: "current".into(),
                reachable: true,
                last_seen: "2026-12-05T15:30:00Z".into(),
                generation: 3,
                can_wake: false,
                can_sleep: true,
                ticket: Some("INT-9501".into()),
                frontend_url: None,
                mis_url: None,
                endpoints: Vec::new(),
                emulators: Vec::new(),
                preview_capable: false,
                folder_root: None,
                folder_mode: None,
            },
            MachineInfo {
                key: "res_apple_ios-runner".into(),
                source: "dmn_02mac/local".into(),
                machine: "apple/ios-runner".into(),
                name: "ios-runner".into(),
                provider: "apple".into(),
                provider_instance: "local".into(),
                host: "mac".into(),
                platform: "linux-arm64".into(),
                context: None,
                observed: "running".into(),
                owner: "dmn_02mac".into(),
                owner_freshness: "current".into(),
                reachable: true,
                last_seen: "2026-12-05T15:29:50Z".into(),
                generation: 2,
                can_wake: false,
                can_sleep: true,
                ticket: Some("INT-9502".into()),
                frontend_url: None,
                mis_url: None,
                endpoints: vec![MachineEndpointInfo {
                    label: "preview".into(),
                    port: 3000,
                    url: "http://ios-runner.michels-macbook-pro.sw.localhost:3000/".into(),
                    access: "tailnet_ingress".into(),
                }],
                emulators: Vec::new(),
                preview_capable: false,
                folder_root: None,
                folder_mode: None,
            },
            MachineInfo {
                key: "res_boat_web-us".into(),
                source: "boat-us".into(),
                machine: "boat/web-us".into(),
                name: "web-us".into(),
                provider: "boat".into(),
                provider_instance: "boat-us".into(),
                host: "cloud-us".into(),
                platform: "linux-amd64".into(),
                context: None,
                observed: "running".into(),
                owner: "dmn_01linux".into(),
                owner_freshness: "current".into(),
                reachable: true,
                last_seen: "2026-12-05T15:29:40Z".into(),
                generation: 1,
                can_wake: false,
                can_sleep: true,
                ticket: Some("INT-9503".into()),
                frontend_url: None,
                mis_url: None,
                endpoints: vec![MachineEndpointInfo {
                    label: "web".into(),
                    port: 3000,
                    url: "https://web-us-3000.boat.dev".into(),
                    access: "resolve".into(),
                }],
                emulators: Vec::new(),
                preview_capable: true,
                folder_root: None,
                folder_mode: None,
            },
            MachineInfo {
                key: "res_daytona_eu-sandbox".into(),
                source: "daytona-eu".into(),
                machine: "daytona/eu-sandbox".into(),
                name: "eu-sandbox".into(),
                provider: "daytona".into(),
                provider_instance: "daytona-eu".into(),
                host: "cloud-eu".into(),
                platform: "linux-amd64".into(),
                context: None,
                observed: "running".into(),
                owner: "dmn_01linux".into(),
                owner_freshness: "current".into(),
                reachable: true,
                last_seen: "2026-12-05T15:29:35Z".into(),
                generation: 1,
                can_wake: false,
                can_sleep: true,
                ticket: Some("INT-9504".into()),
                frontend_url: None,
                mis_url: None,
                endpoints: vec![MachineEndpointInfo {
                    label: "vite".into(),
                    port: 5173,
                    url: "http://eu-sandbox.sw.localhost:5173/".into(),
                    access: "local_cloud_ingress".into(),
                }],
                emulators: Vec::new(),
                preview_capable: true,
                folder_root: None,
                folder_mode: None,
            },
        ];
        s.ingress_endpoints = vec![
            IngressEndpointRow {
                key: "dmn_01linux/api-worker/api".into(),
                source: "ingress".into(),
                authority: "actuallymaybe-linux".into(),
                provider_instance: "local".into(),
                machine: "api-worker".into(),
                machine_generation: Some("gen_3".into()),
                realm: None,
                service: "api".into(),
                port: 8080,
                protocol: "http".into(),
                host_rewrite: "preserve".into(),
                state: "running".into(),
                pinned_localhost: false,
                exposure: "local-only".into(),
                observed: false,
                incarnation: None,
                mux_port: None,
            },
            IngressEndpointRow {
                key: "dmn_02mac/ios-runner/app".into(),
                source: "dmn_02mac/endpoints".into(),
                authority: "dmn_02mac".into(),
                provider_instance: "local".into(),
                machine: "ios-runner".into(),
                machine_generation: Some("gen_2".into()),
                realm: None,
                service: "app".into(),
                port: 3000,
                protocol: "http".into(),
                host_rewrite: "preserve".into(),
                state: "running".into(),
                pinned_localhost: false,
                exposure: "tailnet".into(),
                observed: false,
                incarnation: None,
                mux_port: None,
            },
        ];
        s.ingress_shares.clear();
        s.ingress_grants.clear();
        s.ingress_personas.clear();
        s.selected_machine = Some("dmn_01linux:daytona/eu-sandbox".into());
        s.resolved_preview = Some(ResolvedPreview {
            machine_key: "dmn_01linux:daytona/eu-sandbox".into(),
            machine: "daytona/eu-sandbox".into(),
            instance: Some("daytona-eu".into()),
            port: 5173,
            url: "http://eu-sandbox.sw.localhost:5173/".into(),
            access: "local_cloud_ingress".into(),
        });
        s
    }
}
