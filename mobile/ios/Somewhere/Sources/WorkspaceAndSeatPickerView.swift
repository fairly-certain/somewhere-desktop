import SwiftUI

/// Enrolled hosts and their running workspaces, the source mode toggle, and Emergency Lockdown.
struct WorkspaceAndSeatPickerView: View {
    @EnvironmentObject private var model: AppModel
    @State private var pairing = false

    var body: some View {
        List {
            Section {
                Picker("Source", selection: $model.sourceMode) {
                    ForEach(SourceMode.allCases) { mode in
                        Text(mode.label).tag(mode)
                    }
                }
                .pickerStyle(.segmented)
                Toggle("Interactive control", isOn: $model.interactive)
            } header: {
                Text("New sessions")
            } footer: {
                Text("Auto uses the physical display when awake and a virtual display when it sleeps, with no clicks on the host.")
            }

            ForEach(model.hosts) { host in
                Section {
                    NavigationLink {
                        LiveScreenSessionView(host: host, workspace: nil)
                    } label: {
                        HostRow(host: host)
                    }
                    .disabled(host.readiness == .locked)
                    ForEach(host.workspaces) { workspace in
                        NavigationLink {
                            LiveScreenSessionView(host: host, workspace: workspace)
                        } label: {
                            Label(workspace.id, systemImage: "shippingbox")
                                .badge(Text(workspace.state))
                        }
                        .disabled(host.readiness == .locked)
                    }
                    Button(role: .destructive) {
                        Task { await model.lockdown(host: host) }
                    } label: {
                        Label("Emergency Lockdown", systemImage: "lock.shield")
                    }
                    .disabled(model.lockdownBusy)
                } header: {
                    Text(host.name)
                }
            }

            if let summary = model.lockdownSummary {
                Section("Lockdown") {
                    Text(summary).font(.system(.footnote, design: .monospaced))
                }
            }
            if let error = model.lastError {
                Section { Label(error, systemImage: "exclamationmark.triangle").foregroundStyle(.red) }
            }
            Section {
                LabeledContent("Controller", value: model.controllerSummary)
                LabeledContent("Build", value: AppModel.buildDescription)
            }
        }
        .navigationTitle("Somewhere")
        .refreshable { await model.refresh() }
        .toolbar {
            ToolbarItem(placement: .primaryAction) {
                Button {
                    pairing = true
                } label: {
                    Label("Pair", systemImage: "qrcode.viewfinder")
                }
            }
        }
        .sheet(isPresented: $pairing) {
            NavigationStack { PairUriScannerView() }
        }
        .onChange(of: model.pendingPair) { pending in
            if pending != nil { pairing = true }
        }
    }
}

private struct HostRow: View {
    let host: EnrolledHost

    private var readinessTint: Color {
        switch host.readiness {
        case .ready: return .green
        case .displayAsleepAutoVirtual: return .blue
        case .needsConsent: return .orange
        case .locked: return .red
        }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack {
                Image(systemName: host.os == "macos" ? "desktopcomputer" : "server.rack")
                Text(host.name).font(.headline)
                Spacer()
                Text(host.readiness.label)
                    .font(.caption.weight(.semibold))
                    .padding(.horizontal, 8)
                    .padding(.vertical, 3)
                    .background(readinessTint.opacity(0.15), in: Capsule())
                    .foregroundStyle(readinessTint)
            }
            HStack(spacing: 8) {
                Text(host.grant.label)
                if host.networkPath == "tailscale_derp" || host.networkPath == "tailscale_peer_relay" {
                    Text(LinkRoute.relayedLowBandwidthLabel).foregroundStyle(.orange)
                }
            }
            .font(.caption)
            .foregroundStyle(.secondary)
        }
    }
}
