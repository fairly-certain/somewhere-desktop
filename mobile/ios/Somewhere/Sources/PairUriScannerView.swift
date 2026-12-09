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
                TextField("sw://pair?host=…&code=…&exp=…&fp=…", text: $input, axis: .vertical)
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
                Text("Links are single-use and expire within 10 minutes. On the host, run `sw devices pair --ssh <host>` to mint one.")
            }

            if let error = model.pairingError {
                Section { Label(error, systemImage: "exclamationmark.triangle").foregroundStyle(.red) }
            }

            if let uri = model.pendingPair {
                Section("Verified") {
                    LabeledContent("Host", value: uri.host)
                    LabeledContent("Fingerprint", value: String(uri.fingerprint.prefix(16)) + "…")
                    LabeledContent("Expires", value: uri.expiresAt.formatted(date: .omitted, time: .shortened))
                    LabeledContent("Controller", value: model.controllerSummary)
                    Button("Pair This Device") {
                        Task {
                            await model.redeemPendingPair()
                            if model.pairingError == nil { dismiss() }
                        }
                    }
                    .buttonStyle(.borderedProminent)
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
