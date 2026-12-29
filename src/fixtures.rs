//! Deterministic headless fixture scenes matching `contract/samples/kernel-view-*.json`.

use std::collections::BTreeMap;

use rune::ColorScheme;

use crate::ingress::{
    IngressEndpointRow, IngressGrantRow, IngressPersonaBinding, IngressPersonaSpec,
    IngressRuntimeInfo, IngressShareRow,
};
use crate::model::{
    DaemonInfoView, DaemonStatus, DecisionInteraction, DecisionItem, InteractionKindView, LogLine,
    LogStreamState, MachineEndpointInfo, MachineInfo, OperationItem, ProviderItem, ProxyStatusView,
    ReadinessFix, ReadinessStep,
};
use crate::platform::{Capabilities, HostOs};
use crate::secrets::sample_secrets_state;
use crate::state::{AppState, MachineDetailTab, Section};
use crate::vpn_gateway::{sample_vpn_gateway_split_dns, sample_vpn_packs};
use crate::vpn_profiles::sample_vpn_profiles;

impl AppState {
    fn sample_base() -> Self {
        let machines = vec![
            MachineInfo {
                key: "res_apple_int-9313".into(),
                source: "local".into(),
                machine: "apple/int-9313".into(),
                name: "int-9313".into(),
                provider: "apple".into(),
                provider_instance: "local".into(),
                host: "mac".into(),
                context: Some("vsware".into()),
                platform: "linux-arm64".into(),
                observed: "running".into(),
                owner: "dmn_01mac".into(),
                owner_freshness: "current".into(),
                reachable: true,
                last_seen: "2026-11-27T15:30:00Z".into(),
                generation: 2,
                can_wake: false,
                can_sleep: true,
                ticket: Some("INT-9313".into()),
                frontend_url: Some("http://int-9313.localhost:30000/".into()),
                mis_url: Some("http://int-9313.localhost:8080/mis/".into()),
                endpoints: Vec::new(),
                emulators: Vec::new(),
                preview_capable: false,
                folder_root: None,
                folder_mode: None,
            },
            MachineInfo {
                key: "res_firecracker_linux-01".into(),
                source: "dmn_02linux/local".into(),
                machine: "firecracker/linux-builder-01".into(),
                name: "linux-builder-01".into(),
                provider: "firecracker".into(),
                provider_instance: "local".into(),
                host: "host-linux".into(),
                context: Some("vsware".into()),
                platform: "linux-amd64".into(),
                observed: "running".into(),
                owner: "dmn_02linux".into(),
                owner_freshness: "current".into(),
                reachable: true,
                last_seen: "2026-11-27T15:29:54Z".into(),
                generation: 4,
                can_wake: false,
                can_sleep: true,
                ticket: None,
                frontend_url: None,
                mis_url: None,
                endpoints: Vec::new(),
                emulators: Vec::new(),
                preview_capable: false,
                folder_root: None,
                folder_mode: None,
            },
            MachineInfo {
                key: "res_boat_sandbox-04".into(),
                source: "boat-forge-dev".into(),
                machine: "boat/boat-sandbox-04".into(),
                name: "boat-sandbox-04".into(),
                provider: "boat".into(),
                provider_instance: "boat-forge-dev".into(),
                host: "cloud".into(),
                context: None,
                platform: "linux-amd64".into(),
                observed: "running".into(),
                owner: "dmn_01mac".into(),
                owner_freshness: "current".into(),
                reachable: true,
                last_seen: "2026-11-27T15:28:10Z".into(),
                generation: 1,
                can_wake: false,
                can_sleep: true,
                ticket: Some("INT-9401".into()),
                frontend_url: None,
                mis_url: None,
                endpoints: vec![MachineEndpointInfo {
                    label: "preview".into(),
                    port: 3000,
                    url: "https://sbx04-3000.boat.dev".into(),
                    access: "resolve".into(),
                }],
                emulators: Vec::new(),
                preview_capable: true,
                folder_root: None,
                folder_mode: None,
            },
        ];

        Self {
            section: Section::Overview,
            appearance: ColorScheme::System,
            capabilities: Capabilities::for_os(HostOs::MacOs),
            context_name: "default".into(),
            socket_path: "~/.local/state/somewhere/sw-api.sock".into(),
            daemon_status: DaemonStatus::Connected,
            daemon_info: Some(DaemonInfoView {
                id: "dmn_01mac".into(),
                build: "somewhere 0.9.0-dev".into(),
                epoch: 3,
                api_min: Some(8),
                api_max: Some(8),
                cached: false,
                age_ms: 0,
            }),
            selected_machine: Some("dmn_01mac:apple/int-9313".into()),
            machines,
            vpn_profiles: sample_vpn_profiles(),
            vpn_gateway: sample_vpn_gateway_split_dns(),
            vpn_packs: sample_vpn_packs(),
            secrets: sample_secrets_state(),
            vpn_readiness: vec![
                ReadinessStep {
                    step: "profile".into(),
                    subject: "vpn".into(),
                    holds: true,
                    detail: "~/.local/state/somewhere/vpn-native/profile".into(),
                    freshness: "current".into(),
                    checked_at: "2026-11-27T15:25:00Z".into(),
                    fix: None,
                },
                ReadinessStep {
                    step: "root helper".into(),
                    subject: "vpn".into(),
                    holds: true,
                    detail: "sw-vpnd active".into(),
                    freshness: "current".into(),
                    checked_at: "2026-11-27T15:25:00Z".into(),
                    fix: None,
                },
                ReadinessStep {
                    step: "resolver guard".into(),
                    subject: "vpn".into(),
                    holds: false,
                    detail: "/etc/resolver guard missing for corp.example".into(),
                    freshness: "current".into(),
                    checked_at: "2026-11-27T15:25:00Z".into(),
                    fix: Some(ReadinessFix {
                        kind: "copy".into(),
                        title: "Copy sw vpn gateway verify".into(),
                        args: vec!["sw vpn gateway verify".into()],
                    }),
                },
            ],
            machine_readiness: vec![
                ReadinessStep {
                    step: "hypervisor".into(),
                    subject: "machine".into(),
                    holds: true,
                    detail: "Apple Virtualization framework ready".into(),
                    freshness: "current".into(),
                    checked_at: "2026-11-27T15:25:00Z".into(),
                    fix: None,
                },
                ReadinessStep {
                    step: "web proxy".into(),
                    subject: "machine".into(),
                    holds: true,
                    detail: "listening on 127.0.0.1:80 / .localhost".into(),
                    freshness: "current".into(),
                    checked_at: "2026-11-27T15:25:00Z".into(),
                    fix: None,
                },
            ],
            daemon_readiness: vec![
                ReadinessStep {
                    step: "socket".into(),
                    subject: "daemon".into(),
                    holds: true,
                    detail: "swd v8 responding on Unix socket".into(),
                    freshness: "current".into(),
                    checked_at: "2026-11-27T15:25:00Z".into(),
                    fix: None,
                },
                ReadinessStep {
                    step: "tailscale".into(),
                    subject: "daemon".into(),
                    holds: true,
                    detail: "Tailscale running (v1.82.0); key healthy and default route normal."
                        .into(),
                    freshness: "current".into(),
                    checked_at: "2026-11-27T15:25:00Z".into(),
                    fix: None,
                },
                ReadinessStep {
                    step: "clock sync".into(),
                    subject: "daemon".into(),
                    holds: true,
                    detail: "System clock synchronized via time.apple.com (offset -0.002s).".into(),
                    freshness: "current".into(),
                    checked_at: "2026-11-27T15:25:00Z".into(),
                    fix: None,
                },
                ReadinessStep {
                    step: "power policy".into(),
                    subject: "daemon".into(),
                    holds: true,
                    detail: "macOS AC sleep is disabled (sleep 0); running local VMs will not be frozen by idle sleep.".into(),
                    freshness: "current".into(),
                    checked_at: "2026-11-27T15:25:00Z".into(),
                    fix: None,
                },
            ],
            providers: vec![
                ProviderItem {
                    key: "dmn_01mac:local".into(),
                    owner: "dmn_01mac".into(),
                    source: "providers".into(),
                    reachable: true,
                    locality: Some("local".into()),
                    instance: "local".into(),
                    kind: "apple".into(),
                    health: "ok".into(),
                    primary: true,
                    resources: 1,
                    memory_label: "host managed".into(),
                    cost_label: "local".into(),
                },
                ProviderItem {
                    key: "dmn_01mac:boat-forge-dev".into(),
                    owner: "dmn_01mac".into(),
                    source: "providers".into(),
                    reachable: true,
                    locality: Some("US".into()),
                    instance: "boat-forge-dev".into(),
                    kind: "boat".into(),
                    health: "ok".into(),
                    primary: false,
                    resources: 1,
                    memory_label: "4096 / 32768 MiB".into(),
                    cost_label: "USD 0.080/h".into(),
                },
            ],
            operations: vec![
                OperationItem {
                    id: "op_01M6GZ0NM81S1D9JQ8GS4GHR5Z".into(),
                    capability: sw_names::MACHINE_FORWARD_V1.into(),
                    state: "running".into(),
                    terminal: false,
                    cancel_requested: false,
                    summary: "Forward apple/int-9313 :3000".into(),
                    stages: vec!["accepted".into(), "running".into()],
                    error: None,
                    machine: Some("dmn_01mac:apple/int-9313".into()),
                    forward_port: Some(3000),
                    context: Some("vsware".into()),
                    owner_label: Some("mac".into()),
                    forward_listen: Some("http://127.0.0.1:13000/".into()),
                    open_when_ready: false,
                },
                OperationItem {
                    id: "op_01M6GZ0NM81S1D9JQ8GS4GHR44".into(),
                    capability: sw_names::VPN_GATEWAY_RECONCILE_V1.into(),
                    state: "succeeded".into(),
                    terminal: true,
                    cancel_requested: false,
                    summary: "Reconcile Tailscale Split DNS (corp.example)".into(),
                    stages: vec!["accepted".into(), "running".into(), "succeeded".into()],
                    error: None,
                    machine: None,
                    forward_port: None,
                    context: Some("vsware".into()),
                    owner_label: Some("host-linux".into()),
                    forward_listen: None,
                    open_when_ready: false,
                },
            ],
            proxy_status: ProxyStatusView {
                checked: true,
                running: true,
                detail: "*.sw.localhost · mux :18080".into(),
            },
            ingress_runtime: IngressRuntimeInfo {
                observed: true,
                serving: true,
                bound_ports: vec![30000, 8080, 3000],
                mux_port: Some(18080),
                mux_conflict: None,
                conflict_count: 0,
            },
            peer_labels: BTreeMap::from([("dmn_02linux".into(), "linux-dev".into())]),
            peer_names: BTreeMap::from([
                ("dmn_01mac".into(), "michels-macbook-pro".into()),
                ("dmn_02linux".into(), "linux-dev".into()),
            ]),
            peer_reachable: BTreeMap::from([
                ("dmn_01mac".into(), true),
                ("dmn_02linux".into(), true),
            ]),
            ingress_endpoints: vec![
                IngressEndpointRow {
                    key: "dmn_01mac/int-9313/frontend".into(),
                    source: "local".into(),
                    authority: "dmn_01mac".into(),
                    provider_instance: "local".into(),
                    machine: "int-9313".into(),
                    machine_generation: Some("gen_2".into()),
                    realm: None,
                    service: "frontend".into(),
                    port: 30000,
                    protocol: "http".into(),
                    host_rewrite: "preserve".into(),
                    state: "running".into(),
                    pinned_localhost: true,
                    exposure: "local-only".into(),
                    ..IngressEndpointRow::default()
                },
                IngressEndpointRow {
                    key: "dmn_01mac/int-9313/mis".into(),
                    source: "local".into(),
                    authority: "dmn_01mac".into(),
                    provider_instance: "local".into(),
                    machine: "int-9313".into(),
                    machine_generation: Some("gen_2".into()),
                    realm: None,
                    service: "mis".into(),
                    port: 8080,
                    protocol: "http".into(),
                    host_rewrite: "localhost".into(),
                    state: "running".into(),
                    pinned_localhost: false,
                    exposure: "local-only".into(),
                    ..IngressEndpointRow::default()
                },
                IngressEndpointRow {
                    key: "dmn_02linux/linux-builder-01/frontend".into(),
                    source: "dmn_02linux/endpoints".into(),
                    authority: "dmn_02linux".into(),
                    provider_instance: "local".into(),
                    machine: "linux-builder-01".into(),
                    machine_generation: Some("gen_4".into()),
                    realm: None,
                    service: "frontend".into(),
                    port: 3000,
                    protocol: "http".into(),
                    host_rewrite: "preserve".into(),
                    state: "running".into(),
                    pinned_localhost: false,
                    exposure: "tailnet".into(),
                    ..IngressEndpointRow::default()
                },
            ],
            ingress_shares: vec![IngressShareRow {
                key: "dmn_01mac/shr_01demo".into(),
                share_id: "shr_01demo".into(),
                authority: "dmn_01mac".into(),
                machine: "int-9313".into(),
                machine_generation: Some("gen_2".into()),
                service: "frontend".into(),
                port: 30000,
                provider: "tailscale-serve".into(),
                scope: "tailnet".into(),
                url: "https://micheals-mac.tail01.ts.net:8444/".into(),
                https_port: Some(8444),
                created_at: "2026-12-02T15:00:00Z".into(),
                expires_at: "2026-12-02T16:00:00Z".into(),
                block_dev_paths: true,
                stale: false,
            }],
            ingress_grants: vec![IngressGrantRow {
                key: "dmn_01mac/grt_01demo".into(),
                grant_id: "grt_01demo".into(),
                authority: "dmn_01mac".into(),
                machine: "int-9313".into(),
                machine_generation: Some("gen_2".into()),
                service: "frontend".into(),
                port: 30000,
                agent_principal: "agent:claude/session-1".into(),
                methods: vec!["GET".into(), "HEAD".into()],
                path_prefixes: vec!["/".into()],
                persona: Some("readonly".into()),
                token_sha256: "sha256:0123456789abcdef".into(),
                created_at: "2026-12-02T15:15:00Z".into(),
                expires_at: "2026-12-02T15:30:00Z".into(),
                stale: false,
            }],
            ingress_personas: vec![IngressPersonaBinding {
                key: "dmn_01mac/int-9313".into(),
                authority: "dmn_01mac".into(),
                machine: "int-9313".into(),
                machine_generation: Some("gen_2".into()),
                persona: "admin".into(),
                sub: "dev-admin-01".into(),
                email: Some("admin@dev.local".into()),
                roles: vec!["admin".into(), "staff".into()],
                acting_principal: "micheal@mac".into(),
                created_at: "2026-12-02T14:00:00Z".into(),
                expires_at: "2026-12-02T18:00:00Z".into(),
                stale: false,
            }],
            ingress_persona_catalog: vec![
                IngressPersonaSpec {
                    name: "admin".into(),
                    sub: "dev-admin-01".into(),
                    email: Some("admin@dev.local".into()),
                    display_name: Some("Admin".into()),
                    roles: vec!["admin".into(), "staff".into()],
                    agent_allowed: false,
                },
                IngressPersonaSpec {
                    name: "readonly".into(),
                    sub: "dev-ro-01".into(),
                    email: Some("readonly@dev.local".into()),
                    display_name: Some("Read-only".into()),
                    roles: vec!["viewer".into()],
                    agent_allowed: true,
                },
            ],
            logs: LogStreamState {
                machine: Some("dmn_01mac:apple/int-9313".into()),
                active: true,
                follow: true,
                status_note: "Streaming mis, fe".into(),
                lines: vec![
                    LogLine {
                        component: "mis".into(),
                        timestamp: "15:29:51Z".into(),
                        text: "Started Application in 4.12 seconds".into(),
                    },
                    LogLine {
                        component: "fe".into(),
                        timestamp: "15:29:53Z".into(),
                        text: "VITE ready on http://0.0.0.0:3000/".into(),
                    },
                ],
                first_seq: 0,
            },
            ..Self::default()
        }
    }

    #[must_use]
    pub(crate) fn scene_overview() -> Self {
        Self::sample_base()
    }

    #[must_use]
    pub(crate) fn scene_machines() -> Self {
        Self {
            section: Section::Machines,
            machine_tab: MachineDetailTab::Access,
            ..Self::sample_base()
        }
    }

    #[must_use]
    pub(crate) fn scene_vpn() -> Self {
        Self {
            section: Section::Vpn,
            ..Self::sample_base()
        }
    }

    #[must_use]
    pub(crate) fn scene_vpn_code_entry() -> Self {
        let mut s = Self {
            section: Section::Vpn,
            ..Self::sample_base()
        };
        if let Some(prof) = s.vpn_profiles.first_mut() {
            prof.state = "needs_code".into();
        }
        s.decisions = vec![DecisionItem {
            operation: "op_01M6GZ0NM81S1D9JQ8GS4GHR68".into(),
            tree_root: "op_01M6GZ0NM81S1D9JQ8GS4GHR68".into(),
            action: sw_names::VPN_PROFILE_CONNECT_V1.into(),
            subject: "vpn:work".into(),
            summary: "VPN profile 'work' asked for a fresh code to connect.".into(),
            answer_key: "attempt-1".into(),
            asked_at: "2026-11-27T15:30:00Z".into(),
            deadline: "2026-11-27T15:35:00Z".into(),
            on_expiry: "fail".into(),
            replies: Vec::new(),
            save_pattern: None,
            addressed_to: None,
            interaction: Some(DecisionInteraction {
                kind: InteractionKindView::CodeEntry,
                place: "app".into(),
                account: "vpn".into(),
                purpose: "Enter the 6-digit MFA code from your authenticator app.".into(),
                attempt: "attempt-1".into(),
                secret_path: Some("stdin_once".into()),
            }),
        }];
        s
    }

    #[must_use]
    pub(crate) fn scene_operations() -> Self {
        let mut s = Self {
            section: Section::Operations,
            ..Self::scene_vpn_code_entry()
        };
        s.decisions.push(DecisionItem {
            operation: "op_01M6GZ0NM81S1D9JQ8GS4GHR99".into(),
            tree_root: "op_01M6GZ0NM81S1D9JQ8GS4GHR99".into(),
            action: sw_names::MACHINE_DELETE_V1.into(),
            subject: "boat/boat-sandbox-04".into(),
            summary: "Approve deleting stopped sandbox boat/boat-sandbox-04?".into(),
            answer_key: "attempt-1".into(),
            asked_at: "2026-11-27T15:31:00Z".into(),
            deadline: "2026-11-27T15:36:00Z".into(),
            on_expiry: "deny".into(),
            replies: vec!["once".into(), "reject".into()],
            save_pattern: None,
            addressed_to: None,
            interaction: None,
        });
        s
    }

    #[must_use]
    pub(crate) fn scene_linux_settings() -> Self {
        Self {
            section: Section::Settings,
            capabilities: Capabilities::for_os(HostOs::Linux),
            ..Self::sample_base()
        }
    }

    #[must_use]
    pub(crate) fn scene_windows_settings() -> Self {
        Self {
            section: Section::Settings,
            capabilities: Capabilities::for_os(HostOs::Windows),
            socket_path: r"\\.\pipe\sw-api (or remote tailnet daemon)".into(),
            ..Self::sample_base()
        }
    }

    #[must_use]
    pub(crate) fn scene_machines_controls() -> Self {
        let mut s = Self::scene_machines();
        s.machine_tab = MachineDetailTab::Controls;
        s.machines[0].observed = "stopped".into();
        s.operations.insert(
            0,
            OperationItem {
                id: "op_01M6GZ0NM81S1D9JQ8GS4GHR77".into(),
                capability: sw_names::MACHINE_START_V1.into(),
                state: "waiting".into(),
                terminal: false,
                cancel_requested: false,
                summary: "Start apple/int-9313".into(),
                stages: vec!["accepted".into(), "waiting".into()],
                error: None,
                machine: Some("dmn_01mac:apple/int-9313".into()),
                forward_port: None,
                context: Some("vsware".into()),
                owner_label: Some("mac".into()),
                forward_listen: None,
                open_when_ready: false,
            },
        );
        s.decisions = vec![DecisionItem {
            operation: "op_01M6GZ0NM81S1D9JQ8GS4GHR77".into(),
            tree_root: "op_01M6GZ0NM81S1D9JQ8GS4GHR77".into(),
            action: sw_names::MACHINE_START_V1.into(),
            subject: "apple/int-9313".into(),
            summary: "Approve starting apple/int-9313?".into(),
            answer_key: "attempt-1".into(),
            asked_at: "2026-11-27T15:30:00Z".into(),
            deadline: "2026-11-27T15:35:00Z".into(),
            on_expiry: "deny".into(),
            replies: vec!["once".into(), "always".into(), "reject".into()],
            save_pattern: Some("machine.start.v1 on apple/*".into()),
            addressed_to: None,
            interaction: None,
        }];
        s
    }

    #[must_use]
    pub(crate) fn scene_offline() -> Self {
        let mut s = Self {
            section: Section::Overview,
            ..Self::sample_base()
        };
        s.daemon_status = DaemonStatus::Offline;
        s.machines_cached = true;
        s.machines_age_ms = 142_000;
        s.vpn_age_ms = 142_000;
        if let Some(info) = &mut s.daemon_info {
            info.cached = true;
            info.age_ms = 142_000;
        }
        s
    }
}
