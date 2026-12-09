import Foundation
import SwiftUI

@main
struct SomewhereMobileApp: App {
    @StateObject private var model = AppModel()

    var body: some Scene {
        WindowGroup {
            NavigationStack {
                WorkspaceAndSeatPickerView()
            }
            .environmentObject(model)
            .onOpenURL { url in model.handleIncoming(url: url) }
            .task { await model.refresh() }
        }
    }
}

/// App-wide state: controller identity, enrolled hosts, pairing and lockdown.
@MainActor
final class AppModel: ObservableObject {
    @Published var hosts: [EnrolledHost] = []
    @Published var sourceMode: SourceMode = .auto
    @Published var interactive = true
    @Published var pendingPair: PairURI?
    @Published var pairingError: String?
    @Published var lockdownSummary: String?
    @Published var lastError: String?
    @Published var lockdownBusy = false

    let signer: SecureEnclaveP256Signer?
    let api: SomewhereAPI

    static var buildDescription: String {
        let info = Bundle.main.infoDictionary ?? [:]
        let version = info["CFBundleShortVersionString"] as? String ?? "?"
        let build = info["CFBundleVersion"] as? String ?? "?"
        let sha = info["SWBuildSHA"] as? String ?? "?"
        return "Somewhere \(version) (\(build), \(sha))"
    }

    init(api: SomewhereAPI? = nil) {
        if let api {
            self.api = api
        } else if let raw = UserDefaults.standard.string(forKey: "gatewayURL"), let url = URL(string: raw) {
            self.api = HTTPSomewhereAPI(gateway: url)
        } else {
            self.api = FixtureSomewhereAPI()
        }
        do {
            signer = try SecureEnclaveP256Signer()
        } catch {
            signer = nil
            lastError = "Controller key unavailable: \(error.localizedDescription)"
        }
    }

    var controllerSummary: String {
        guard let signer else { return "No controller key" }
        let custody = signer.custody == .secureEnclave ? "Secure Enclave" : "Software (Simulator)"
        return "\(signer.controllerId.prefix(21))… · \(custody)"
    }

    func refresh() async {
        do {
            hosts = try await api.hosts()
            lastError = nil
        } catch {
            lastError = error.localizedDescription
        }
    }

    /// `sw://pair?...` deep links and pasted links both land here.
    func handleIncoming(url: URL) {
        acceptPairLink(url.absoluteString)
    }

    func acceptPairLink(_ raw: String) {
        do {
            pendingPair = try PairURI.parse(raw)
            pairingError = nil
        } catch {
            pendingPair = nil
            pairingError = error.localizedDescription
        }
    }

    func redeemPendingPair() async {
        guard let uri = pendingPair, let signer else { return }
        do {
            _ = try await api.redeemPairing(uri, controllerId: signer.controllerId, spki: signer.publicKeySPKI)
            pendingPair = nil
            await refresh()
        } catch {
            pairingError = error.localizedDescription
        }
    }

    /// Emergency Seat Lockdown on `host` (`POST /v1/devices/seat/lockdown`).
    func lockdown(host: EnrolledHost) async {
        guard let signer else { return }
        lockdownBusy = true
        defer { lockdownBusy = false }
        do {
            let request = try signer.signedSeatRequest(
                hostDeviceId: host.id,
                workspaceId: nil,
                sourceMode: sourceMode,
                interactive: true,
                sessionBindingToken: SecureEnclaveP256Signer.randomHex(bytes: 16)
            )
            lockdownSummary = try await api.lockdown(hostDeviceId: host.id, request: request)
            await refresh()
        } catch {
            lastError = "Lockdown failed: \(error.localizedDescription)"
        }
    }
}
