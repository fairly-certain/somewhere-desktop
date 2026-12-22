import SwiftUI

/// The paired host, its direct-failover peers, and federated seats (`GET /v1/devices/seats`),
/// running workspaces (`GET /v1/views/machines`), new-session options, route, and Emergency Seat
/// Lockdown.
struct WorkspaceAndSeatPickerView: View {
    @EnvironmentObject private var model: AppModel
    @State private var pairing = false
    @State private var lockdownTarget: PairedHost?
    @State private var confirmForgetHosts = false
    @State private var activeSessionTarget: SeatTarget?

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
                        lockdownTarget = model.connectedHost ?? model.pairedHost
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
                LabeledContent("Verification code") {
                    Text(model.controllerShortCode)
                        .font(.body.monospaced().weight(.semibold))
                        .textSelection(.enabled)
                }
                LabeledContent("Controller", value: model.controllerSummary)
                LabeledContent("Build", value: AppModel.buildDescription)
            }
        }
        .navigationTitle("Somewhere")
        .refreshable { await model.refresh(forceRefresh: true) }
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
        .fullScreenCover(item: $activeSessionTarget) { target in
            LiveScreenSessionView(target: target)
                .environmentObject(model)
        }
        .confirmationDialog(
            lockdownTarget.map { "Lock down \($0.label) (\($0.daemon))?" } ?? "Emergency Seat Lockdown",
            isPresented: Binding(
                get: { lockdownTarget != nil },
                set: { if !$0 { lockdownTarget = nil } }
            ),
            titleVisibility: .visible,
            presenting: lockdownTarget
        ) { target in
            Button("Lock Down \(target.label)", role: .destructive) {
                lockdownTarget = nil
                Task { await model.lockdown(targetDaemon: target.daemon) }
            }
        } message: { target in
            Text("This ends every screen session and revokes all unattended access on \(target.daemon). Only the host's local socket clears it.")
        }
        .confirmationDialog("Forget saved host", isPresented: $confirmForgetHosts, titleVisibility: .visible) {
            ForEach(Array(model.savedHosts.enumerated()), id: \.element.id) { index, saved in
                Button(
                    "Forget \(saved.label)\(index == 0 ? " (primary)" : "")",
                    role: .destructive
                ) {
                    Task { await model.forgetHost(saved.daemon) }
                }
            }
            if model.savedHosts.count > 1 {
                Button("Forget All Hosts", role: .destructive) {
                    Task { await model.forgetAllHosts() }
                }
            }
        }
        .onChange(of: model.pendingPair) { pending in
            if pending != nil { pairing = true }
        }
        .onChange(of: model.transport) { _ in
            Task {
                await model.connect()
                await model.refresh(forceRefresh: true)
            }
        }
    }

    private func routeSection(_ primary: PairedHost) -> some View {
        let active = model.connectedHost ?? primary
        return Section {
            Picker("Route", selection: $model.transport) {
                ForEach(TransportPreference.allCases) { pref in
                    Text(pref.label).tag(pref)
                }
            }
            HStack {
                if model.busy {
                    ProgressView()
                    Text("Connecting…").foregroundStyle(.secondary)
                } else if let routeLabel = model.routeDisplayLabel {
                    Image(systemName: model.isUsingFailover ? "arrow.triangle.branch" : "checkmark.circle.fill")
                        .foregroundStyle(model.isUsingFailover ? .orange : .green)
                    Text(routeLabel).font(.callout)
                } else {
                    Image(systemName: "xmark.circle").foregroundStyle(.orange)
                    Text("Not connected").foregroundStyle(.secondary)
                }
                Spacer()
                Button("Reconnect") {
                    Task {
                        await model.connect()
                        await model.refresh(forceRefresh: true)
                    }
                }
                .disabled(model.busy)
            }
            if model.savedHosts.count > 1 {
                VStack(alignment: .leading, spacing: 2) {
                    Text("Direct failover hosts")
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(.secondary)
                    Text(model.savedHosts.map(\.label).joined(separator: ", ") + " (auto-connects if primary sleeps)")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }
            if model.savedHosts.count > 1 {
                Button("Forget Saved Host…", role: .destructive) {
                    confirmForgetHosts = true
                }
            } else {
                Button("Forget This Host", role: .destructive) {
                    Task { await model.forgetAllHosts() }
                }
            }
        } header: {
            if model.isUsingFailover {
                Text("Host \(active.label) (failover)")
            } else {
                Text("Host \(active.label)")
            }
        } footer: {
            Text("Direct HTTPS pins the host's TLS key and binds every request to this device (RFC 9266). Iroh WAN goes through the host's own relays when you are off the Tailnet.")
        }
    }

    private func seatSection(_ seat: Seat) -> some View {
        let ungrantedPeer = !seat.isSelf && seat.reachable && seat.callerGranted == false
        let inFlight = model.inFlightAccessRequests.contains(seat.daemon)
        let pending = model.isAccessRequestPending(for: seat.daemon)
        let requestError = model.requestAccessErrors[seat.daemon]

        return Section {
            if ungrantedPeer {
                VStack(alignment: .leading, spacing: 6) {
                    SeatRow(seat: seat)
                    Text(pending
                         ? "Access requested · tap Allow on \(seat.displayName)"
                         : "Needs approval on \(seat.displayName)")
                        .font(.caption)
                        .foregroundStyle(.orange)
                    if let requestError {
                        Text("Access request failed: \(requestError)")
                            .font(.caption)
                            .foregroundStyle(.red)
                    }
                }
                Button {
                    Task { await model.requestPeerAccess(for: seat) }
                } label: {
                    if inFlight {
                        HStack {
                            ProgressView()
                            Text("Requesting access…")
                        }
                    } else if pending {
                        Label("Access requested", systemImage: "clock")
                    } else {
                        Label("Request access", systemImage: "person.badge.key")
                    }
                }
                .disabled(model.seats?.lockedDown == true || inFlight || pending)
            } else {
                Button {
                    activeSessionTarget = .host(seat, daemonOverride: model.targetDaemon(for: seat))
                } label: {
                    SeatRow(seat: seat)
                        .foregroundStyle(.primary)
                }
                .disabled(!seat.reachable || model.seats?.lockedDown == true)
            }

            ForEach(model.workspaces(on: seat)) { machine in
                Button {
                    activeSessionTarget = .workspace(machine, on: model.targetDaemon(for: seat))
                } label: {
                    VStack(alignment: .leading, spacing: 2) {
                        Label(machine.name, systemImage: "shippingbox")
                            .foregroundStyle(.primary)
                        Text([machine.provider, machine.platform, machine.previewURL].compactMap { $0 }.joined(separator: " · "))
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                    .badge(Text(machine.state))
                }
                .disabled(!seat.reachable || machine.state != "running" || model.seats?.lockedDown == true || ungrantedPeer)
            }
        } header: {
            if seat.isSelf {
                Text("\(seat.displayName) (\(model.isUsingFailover ? "failover host" : "connected host"))")
            } else {
                Text(seat.displayName)
            }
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

    private var subtitle: String {
        guard seat.reachable else {
            return "Offline / unreachable"
        }
        let sourcesText = seat.sources
            .map { "\($0.mode): \($0.readiness)\($0.tokenPersisted ? " · token kept" : "")" }
            .joined(separator: "  ")
        if seat.hasDirectRoute && (seat.isSelf || seat.callerGranted == true) {
            return sourcesText.isEmpty ? "Direct failover ready" : "\(sourcesText) · direct failover ready"
        }
        return sourcesText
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
            if !subtitle.isEmpty {
                Text(subtitle)
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
        }
    }
}
