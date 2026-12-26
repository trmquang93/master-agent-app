import PhotosUI
import RustCanvasPluginKit
import UIKit

/// Swift half of the app's `photos` plugin (src/photos.rs): the system picker, which needs no permission; each
/// picture, picked or pasted, goes to Rust as a small JPEG in base64.
final class PhotosPlugin: NSObject, RustCanvasPlugin, PHPickerViewControllerDelegate {
    let ns = "photos"
    let api: UInt32 = 1
    private var ctx: RustCanvasContext?

    func start(_ ctx: RustCanvasContext) { self.ctx = ctx }

    func call(_ call: RustCanvasCall) {
        guard call.op == "pick" else { ctx?.fail(call.token, "unknown op '\(call.op)'"); return }
        var config = PHPickerConfiguration()
        config.filter = .images
        config.selectionLimit = max(1, call.args["max"] as? Int ?? 1)
        let picker = PHPickerViewController(configuration: config)
        picker.delegate = self
        var top = UIApplication.shared.connectedScenes.compactMap { ($0 as? UIWindowScene)?.keyWindow }.first?.rootViewController
        while let next = top?.presentedViewController { top = next }
        top?.present(picker, animated: true)
    }

    func picker(_ picker: PHPickerViewController, didFinishPicking results: [PHPickerResult]) {
        picker.dismiss(animated: true)
        let group = DispatchGroup()
        var images = [String?](repeating: nil, count: results.count)
        for (i, result) in results.enumerated() where result.itemProvider.canLoadObject(ofClass: UIImage.self) {
            group.enter()
            result.itemProvider.loadObject(ofClass: UIImage.self) { object, _ in
                let data = (object as? UIImage).flatMap(PhotosPlugin.jpeg)
                DispatchQueue.main.async {
                    images[i] = data?.base64EncodedString()
                    group.leave()
                }
            }
        }
        group.notify(queue: .main) { [weak self] in
            self?.ctx?.emit("picked", ["images": images.compactMap { $0 }])
        }
    }

    /// Pictures pasted into the message box: the same JPEGs, the same event as the picker's.
    func attach(_ pasted: [UIImage]) {
        DispatchQueue.global(qos: .userInitiated).async { [weak self] in
            let images = pasted.compactMap { PhotosPlugin.jpeg($0)?.base64EncodedString() }
            DispatchQueue.main.async { self?.ctx?.emit("picked", ["images": images]) }
        }
    }

    /// At most 2048 points on a side: far under the hub's 5 MB a picture.
    private static func jpeg(_ image: UIImage) -> Data? {
        let scale = min(1, 2048 / max(image.size.width, image.size.height, 1))
        let size = CGSize(width: image.size.width * scale, height: image.size.height * scale)
        let format = UIGraphicsImageRendererFormat()
        format.scale = 1
        return UIGraphicsImageRenderer(size: size, format: format).jpegData(withCompressionQuality: 0.8) { _ in
            image.draw(in: CGRect(origin: .zero, size: size))
        }
    }
}
