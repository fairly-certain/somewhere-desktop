//! Mobile fleet. Fixture actions never open a socket or start a process.
use crate::model::{MachineEmulatorInfo, MachineInfo};
use crate::state::AppState;

impl AppState {
    pub(crate) fn scene_machines_mobile_embedded() -> Self {
        let mut scene = Self::scene_machines_mobile();
        let machine = &mut scene.machines[0];
        machine.emulators[0].stream_port = std::num::NonZeroU16::new(7001);
        if let Some(target) = crate::emulator_viewer::Target::new(machine, &machine.emulators[0]) {
            scene.view_emulator(target);
        }
        scene
            .peer_names
            .insert("dmn_02mac".into(), "mac-lab".into());
        scene.peer_reachable.insert("dmn_02mac".into(), true);
        scene.machines.push(MachineInfo {
            key: "res_apple_ios-sim-01".into(),
            source: "dmn_02mac/local".into(),
            machine: "apple/ios-sim-01".into(),
            name: "ios-sim-01".into(),
            provider: "apple".into(),
            provider_instance: "local".into(),
            host: "mac-lab".into(),
            platform: "darwin-arm64".into(),
            owner: "dmn_02mac".into(),
            preview_capable: false,
            emulators: vec![MachineEmulatorInfo {
                id: "ios-sim-01".into(),
                platform: "ios".into(),
                serial: "A1B2C3D4-1111-4222-8333-444455556666".into(),
                boot_id: "8472e7fa-8783-4f66-8878-d10424475489".into(),
                state: "ready".into(),
                headless: true,
                controller: "agent".into(),
                adb_port: None,
                stream_port: std::num::NonZeroU16::new(27183),
                app_package: Some("com.example.ios".into()),
                apk_sha256: None,
                js_revision: None,
                updated_at: Some("2026-12-13T02:00:00Z".into()),
            }],
            ..scene.machines[0].clone()
        });
        scene
    }

    pub(crate) fn scene_machines_mobile() -> Self {
        let mut scene = Self::scene_machines();
        let base = scene.machines[2].clone();
        scene.machines = [("ready", "agent"), ("booting", "idle"), ("ready", "idle")]
            .into_iter()
            .enumerate()
            .map(|(index, (state, controller))| {
                let mut m = base.clone();
                m.name = format!("android-0{}", index + 1);
                m.machine = format!("boat/{}", m.name);
                m.key = format!("res_boat_{}", m.name);
                m.endpoints.clear();
                m.ticket = None;
                m.emulators.push(MachineEmulatorInfo {
                    id: "emu-5554".into(),
                    platform: "android".into(),
                    serial: "emulator-5554".into(),
                    boot_id: if state == "ready" {
                        format!("a4c02{index}dd-922d-4113-af78-a18f0b495031")
                    } else {
                        String::new()
                    },
                    state: state.into(),
                    headless: true,
                    controller: controller.into(),
                    adb_port: std::num::NonZeroU16::new(5555),
                    stream_port: None,
                    app_package: (state == "ready").then(|| "com.example.mobile".into()),
                    apk_sha256: (state == "ready").then(|| "7de645e92da93f02".repeat(4)),
                    js_revision: (state == "ready").then(|| "14d94bc81ac3".into()),
                    updated_at: Some("2026-12-13T02:00:00Z".into()),
                });
                m
            })
            .collect();
        scene.selected_machine = Some(scene.machines[0].unique_key());
        scene.operations.clear();
        scene.decisions.clear();
        scene
    }
}
