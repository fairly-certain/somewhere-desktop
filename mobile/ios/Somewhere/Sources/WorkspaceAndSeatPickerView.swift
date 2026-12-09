import SwiftUI

/// The paired host and its federated peers (`GET /v1/devices/seats`), their running workspaces
/// (`GET /v1/views/machines`), new-session options, route, and Emergency Seat Lockdown.
struct WorkspaceAndSeatPickerView: View {
    @EnvironmentObject private var model: AppModel
    @State private var pairing = false
    @State private var confirmLockdown = false

    var body: some View {
        List {
            if model.pairedHost == nil {
                Section {
                    Button {
                        pairing = true
                    } label: {
                        Label("Pair with a host", systemImage: "qrcode.viewfinder")
                    }
                } footer: {
                    Text("Run `ssh <host> sw admin seat pair` and open, paste or scan the link it prints.")
                }
            }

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

            if let host = model.pairedHost {
                routeSection(host)
            }

            if let seats = model.seats {
                ForEach(seats.all) { seat in
                    seatSection(seat)
                }
                if seats.lockedDown {
                    Section {
                        Label("Seats are locked down. Clear it on the host's local socket.", systemImage: "lock.shield")
                            .foregroundStyle(.red)
                    }
                }
            }

            if model.pairedHost != nil {
                Section {
                    Button(role: .destructive) {
                        confirmLockdown = true
                    } label: {
                        if model.lockdownBusy {
                            ProgressView()
                        } else {
                            Label("Emergency Seat Lockdown", systemImage: "lock.shield")
                        }
                    }
                    .disabled(model.lockdownBusy)
                } footer: {
                    Text("Ends every screen session and revokes every unattended lease on the host, signed by this device's key.")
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
        .confirmationDialog("Lock down every seat on this host?", isPresented: $confirmLockdown, titleVisibility: .visible) {
            Button("Lock Down", role: .destructive) { Task { await model.lockdown() } }
        }
        .onChange(of: model.pendingPair) { pending in
            if pending != nil { pairing = true }
        }
        .onChange(of: model.transport) { _ in
            Task {
                await model.connect()
                await model.refresh()
            }
        }
    }

    private func routeSection(_ host: PairedHost) -> some View {
        Section {
            Picker("Route", selection: $model.transport) {
                ForEach(TransportPreference.allCases) { pref in
                    Text(pref.label).tag(pref)
                }
            }
            HStack {
                if model.busy {
                    ProgressView()
                    Text("Connecting…").foregroundStyle(.secondary)
                } else if let route = model.route {
                    Image(systemName: "checkmark.circle.fill").foregroundStyle(.green)
                    Text(route.label).font(.callout)
                } else {
                    Image(systemName: "xmark.circle").foregroundStyle(.orange)
                    Text("Not connected").foregroundStyle(.secondary)
                }
                Spacer()
                Button("Reconnect") { Task { await model.connect(); await model.refresh() } }
                    .disabled(model.busy)
            }
            Button("Forget This Host", role: .destructive) { Task { await model.forgetHost() } }
        } header: {
            Text("Host \(host.daemon)")
        } footer: {
            Text("Direct HTTPS pins the host's TLS key and binds every request to this device (RFC 9266). Iroh WAN goes through the host's own relays when you are off the Tailnet.")
        }
    }

    private func seatSection(_ seat: Seat) -> some View {
        Section {
            NavigationLink {
                LiveScreenSessionView(target: .host(seat, daemonOverride: model.targetDaemon(for: seat)))
            } label: {
                SeatRow(seat: seat)
            }
            .disabled(!seat.reachable || model.seats?.lockedDown == true)
            ForEach(model.workspaces(on: seat)) { machine in
                NavigationLink {
                    LiveScreenSessionView(target: .workspace(machine, on: model.targetDaemon(for: seat)))
                } label: {
                    VStack(alignment: .leading, spacing: 2) {
                        Label(machine.name, systemImage: "shippingbox")
                        Text([machine.provider, machine.platform, machine.previewURL].compactMap { $0 }.joined(separator: " · "))
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                    .badge(Text(machine.state))
                }
                .disabled(machine.state != "running" || model.seats?.lockedDown == true)
            }
        } header: {
            Text(seat.isSelf ? "\(seat.displayName) (paired host)" : seat.displayName)
        }
    }
}

private struct SeatRow: View {
    let seat: Seat

    private var readinessTint: Color {
        switch seat.readiness {
        case "ready": return .green
        case "display_asleep_auto_virtual": return .blue
        case "locked": return .red
        default: return seat.reachable ? .orange : .gray
        }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack {
                Image(systemName: seat.os == "macos" ? "desktopcomputer" : "server.rack")
                Text("Screen").font(.headline)
                Spacer()
                Text(seat.reachable ? (seat.readiness ?? "unknown") : "unreachable")
                    .font(.caption.weight(.semibold))
                    .padding(.horizontal, 8)
                    .padding(.vertical, 3)
                    .background(readinessTint.opacity(0.15), in: Capsule())
                    .foregroundStyle(readinessTint)
            }
            if !seat.sources.isEmpty {
                Text(seat.sources.map { "\($0.mode): \($0.readiness)\($0.tokenPersisted ? " · token kept" : "")" }.joined(separator: "  "))
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
        }
    }
}
