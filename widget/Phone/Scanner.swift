import AVFoundation
import SwiftUI

/// The camera, reading codes.
///
/// One job, done plainly: point it at a code, get the string back once, and
/// stop. It deliberately does not keep firing while a code stays in frame,
/// because holding a phone steady over a battery for a second would otherwise
/// file the same scan a dozen times.
struct Scanner: UIViewControllerRepresentable {
    /// Called once per code, with whatever it said.
    var found: (String) -> Void

    func makeUIViewController(context: Context) -> ScannerController {
        let controller = ScannerController()
        controller.found = found
        return controller
    }

    func updateUIViewController(_ controller: ScannerController, context: Context) {
        controller.found = found
    }
}

/// The capture session behind [`Scanner`].
final class ScannerController: UIViewController, AVCaptureMetadataOutputObjectsDelegate {
    var found: ((String) -> Void)?

    private let session = AVCaptureSession()
    private var preview: AVCaptureVideoPreviewLayer?
    /// What was last read, so the same code in frame is not read again.
    private var alreadySaid: String?
    private var saidAt = Date.distantPast

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .black

        guard let camera = AVCaptureDevice.default(for: .video),
              let input = try? AVCaptureDeviceInput(device: camera),
              session.canAddInput(input)
        else {
            show("No camera available.")
            return
        }
        session.addInput(input)

        let output = AVCaptureMetadataOutput()
        guard session.canAddOutput(output) else {
            show("The camera will not read codes.")
            return
        }
        session.addOutput(output)
        output.setMetadataObjectsDelegate(self, queue: .main)
        // QR for the labels, and the linear codes somebody might already have
        // on a shelf of packs.
        output.metadataObjectTypes = [.qr, .code128, .dataMatrix, .ean13]

        let layer = AVCaptureVideoPreviewLayer(session: session)
        layer.videoGravity = .resizeAspectFill
        layer.frame = view.bounds
        view.layer.addSublayer(layer)
        preview = layer

        start()
    }

    override func viewDidLayoutSubviews() {
        super.viewDidLayoutSubviews()
        preview?.frame = view.bounds
    }

    override func viewWillAppear(_ animated: Bool) {
        super.viewWillAppear(animated)
        start()
    }

    override func viewWillDisappear(_ animated: Bool) {
        super.viewWillDisappear(animated)
        if session.isRunning {
            // Off the main thread: stopping blocks, and blocking the main
            // thread while a sheet dismisses is a visible stutter.
            DispatchQueue.global(qos: .userInitiated).async { [session] in
                session.stopRunning()
            }
        }
    }

    private func start() {
        guard !session.isRunning else { return }
        DispatchQueue.global(qos: .userInitiated).async { [session] in
            session.startRunning()
        }
    }

    func metadataOutput(
        _ output: AVCaptureMetadataOutput,
        didOutput objects: [AVMetadataObject],
        from connection: AVCaptureConnection
    ) {
        guard let code = objects
            .compactMap({ $0 as? AVMetadataMachineReadableCodeObject })
            .compactMap(\.stringValue)
            .first
        else { return }

        // The same code is only news once every couple of seconds.
        if code == alreadySaid, Date().timeIntervalSince(saidAt) < 2 { return }
        alreadySaid = code
        saidAt = Date()

        UINotificationFeedbackGenerator().notificationOccurred(.success)
        found?(code)
    }

    private func show(_ message: String) {
        let label = UILabel()
        label.text = message
        label.textColor = .white
        label.numberOfLines = 0
        label.textAlignment = .center
        label.frame = view.bounds.insetBy(dx: 24, dy: 24)
        view.addSubview(label)
    }
}
