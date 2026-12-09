import SwiftUI
import UIKit
import VisionKit

/// Pair this device with a host: paste a `sw://pair?...` link or scan its QR code.
struct PairUriScannerView: View {
    @EnvironmentObject private var model: AppModel
    @Environment(\.dismiss) private var dismiss
    @State private var input = ""
    @State private var scanning = false

    private var canScan: Bool {
        DataScannerViewController.isSupported && DataScannerViewController.isAvailable
    }

    var body: some View {
        Form {
            Section {
                TextField("sw://pair?daemon=…&token=…&tls_pin=…&addrs=…", text: $input, axis: .vertical)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .font(.system(.body, design: .monospaced))
                    .onSubmit { model.acceptPairLink(input) }
                HStack {
                    Button("Paste") {
                        if let text = UIPasteboard.general.string {
                            input = text
                            model.acceptPairLink(text)
                        }
                    }
                    Spacer()
                    if canScan {
                        Button("Scan QR") { scanning = true }
                    }
                    Button("Check") { model.acceptPairLink(input) }
                        .disabled(input.isEmpty)
                }
            } header: {
                Text("Pairing link")
            } footer: {
                Text("On a machine that can reach the host, run `ssh <host> sw admin seat pair` and paste or scan the single-use link it prints.")
            }

            if let error = model.pairingError {
                Section { Label(error, systemImage: "exclamationmark.triangle").foregroundStyle(.red) }
            }

            if let uri = model.pendingPair {
                Section("Host") {
                    LabeledContent("Daemon", value: uri.daemon)
                    if let pin = uri.tlsPin {
                        LabeledContent("TLS pin", value: String(pin.prefix(16)) + "…")
                    }
                    if !uri.addrs.isEmpty {
                        LabeledContent("Direct", value: uri.addrs.joined(separator: ", "))
                    }
                    if let iroh = uri.iroh {
                        LabeledContent("Iroh", value: String(iroh.prefix(16)) + "…")
                    }
                    if !uri.relays.isEmpty {
                        LabeledContent("Relays", value: uri.relays.joined(separator: ", "))
                    }
                    LabeledContent("Controller", value: model.controllerSummary)
                    Button {
                        Task {
                            await model.redeemPendingPair()
                            if model.pairingError == nil { dismiss() }
                        }
                    } label: {
                        if model.busy { ProgressView() } else { Text("Pair This Device") }
                    }
                    .buttonStyle(.borderedProminent)
                    .disabled(model.busy)
                }
            }
        }
        .navigationTitle("Pair Device")
        .sheet(isPresented: $scanning) {
            QRScanner { payload in
                scanning = false
                input = payload
                model.acceptPairLink(payload)
            }
            .ignoresSafeArea()
        }
    }
}

/// VisionKit live QR scanner that reports the first `sw://pair` payload.
private struct QRScanner: UIViewControllerRepresentable {
    let onFound: (String) -> Void

    func makeCoordinator() -> Coordinator { Coordinator(onFound: onFound) }

    func makeUIViewController(context: Context) -> DataScannerViewController {
        let scanner = DataScannerViewController(
            recognizedDataTypes: [.barcode(symbologies: [.qr])],
            qualityLevel: .balanced,
            isHighlightingEnabled: true
        )
        scanner.delegate = context.coordinator
        try? scanner.startScanning()
        return scanner
    }

    func updateUIViewController(_ controller: DataScannerViewController, context: Context) {}

    static func dismantleUIViewController(_ controller: DataScannerViewController, coordinator: Coordinator) {
        controller.stopScanning()
    }

    final class Coordinator: NSObject, DataScannerViewControllerDelegate {
        let onFound: (String) -> Void
        private var delivered = false

        init(onFound: @escaping (String) -> Void) { self.onFound = onFound }

        func dataScanner(_ scanner: DataScannerViewController, didAdd items: [RecognizedItem], allItems: [RecognizedItem]) {
            guard !delivered else { return }
            for case .barcode(let code) in items {
                if let payload = code.payloadStringValue, payload.hasPrefix("sw://pair?") {
                    delivered = true
                    onFound(payload)
                    return
                }
            }
        }
    }
}
