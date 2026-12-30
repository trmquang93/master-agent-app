import Photos
import PhotosUI
import QuickLook
import RustCanvasPluginKit
import UIKit
import UniformTypeIdentifiers

/// Swift half of the app's `photos` plugin (src/photos.rs): the system's pickers, Quick Look and saving a picture to Photos (add only). Each
/// picture, picked or pasted, goes to Rust as a small JPEG in base64; a video or another file goes as a copy in the app's temporary folder.
final class PhotosPlugin: NSObject, RustCanvasPlugin, PHPickerViewControllerDelegate, UIDocumentPickerDelegate, QLPreviewControllerDataSource {
    let ns = "photos"
    let api: UInt32 = 1
    private var ctx: RustCanvasContext?
    /// how many files the file picker may give
    private var most = 1
    private var shown: PreviewedFile?
    /// A file over this is not copied: no Mac takes it, and Rust says so from its size.
    private static let mostBytes = 100 << 20

    func start(_ ctx: RustCanvasContext) { self.ctx = ctx }

    func call(_ call: RustCanvasCall) {
        switch call.op {
        case "pick":
            var config = PHPickerConfiguration()
            config.filter = call.args["videos"] as? Bool == true ? .any(of: [.images, .videos]) : .images
            config.selectionLimit = max(1, call.args["max"] as? Int ?? 1)
            // the video as it is stored: no long transcoding before it is sent
            config.preferredAssetRepresentationMode = .current
            let picker = PHPickerViewController(configuration: config)
            picker.delegate = self
            present(picker)
        case "files":
            most = max(1, call.args["max"] as? Int ?? 1)
            let picker = UIDocumentPickerViewController(forOpeningContentTypes: [.item], asCopy: true)
            picker.allowsMultipleSelection = most > 1
            picker.delegate = self
            present(picker)
        case "open":
            open(call.args["path"] as? String ?? "", call.args["name"] as? String ?? "file", call.args["kind"] as? String ?? "")
        case "save":
            save(call.args["d"] as? String ?? "")
        default:
            ctx?.fail(call.token, "unknown op '\(call.op)'")
        }
    }

    /// Saves a picture to Photos. Only adding is asked for; the library is never read. Answers `saved`, `save_denied` or `save_failed`.
    private func save(_ d: String) {
        guard let data = Data(base64Encoded: d), !data.isEmpty else {
            ctx?.emit("save_failed", ["error": "it is not a picture"])
            return
        }
        PHPhotoLibrary.requestAuthorization(for: .addOnly) { [weak self] status in
            guard status == .authorized || status == .limited else {
                DispatchQueue.main.async { self?.ctx?.emit("save_denied", [:]) }
                return
            }
            PHPhotoLibrary.shared().performChanges({
                PHAssetCreationRequest.forAsset().addResource(with: .photo, data: data, options: nil)
            }) { ok, error in
                DispatchQueue.main.async {
                    if ok {
                        self?.ctx?.emit("saved", [:])
                    } else {
                        self?.ctx?.emit("save_failed", ["error": error?.localizedDescription ?? ""])
                    }
                }
            }
        }
    }

    private func present(_ controller: UIViewController) {
        var top = UIApplication.shared.connectedScenes.compactMap { ($0 as? UIWindowScene)?.keyWindow }.first?.rootViewController
        while let next = top?.presentedViewController { top = next }
        top?.present(controller, animated: true)
    }

    func picker(_ picker: PHPickerViewController, didFinishPicking results: [PHPickerResult]) {
        picker.dismiss(animated: true)
        let group = DispatchGroup()
        var images = [String?](repeating: nil, count: results.count)
        var files = [[String: Any]?](repeating: nil, count: results.count)
        var failed: [String] = []
        for (i, result) in results.enumerated() {
            let item = result.itemProvider
            if item.hasItemConformingToTypeIdentifier(UTType.movie.identifier) {
                group.enter()
                let called = item.suggestedName ?? "video"
                _ = item.loadFileRepresentation(forTypeIdentifier: UTType.movie.identifier) { url, _ in
                    // the file is gone when this returns: the copy is made here
                    let file = url.flatMap { PhotosPlugin.keep($0, name: "\(called).\($0.pathExtension.lowercased())") }
                    DispatchQueue.main.async {
                        if let file { files[i] = file } else { failed.append(called) }
                        group.leave()
                    }
                }
            } else if item.canLoadObject(ofClass: UIImage.self) {
                group.enter()
                item.loadObject(ofClass: UIImage.self) { object, _ in
                    let data = (object as? UIImage).flatMap(PhotosPlugin.jpeg)
                    DispatchQueue.main.async {
                        images[i] = data?.base64EncodedString()
                        group.leave()
                    }
                }
            }
        }
        group.notify(queue: .main) { [weak self] in
            let pictures = images.compactMap { $0 }
            if !pictures.isEmpty { self?.ctx?.emit("picked", ["images": pictures]) }
            let kept = files.compactMap { $0 }
            if !kept.isEmpty || !failed.isEmpty { self?.ctx?.emit("files", ["files": kept, "failed": failed]) }
        }
    }

    func documentPicker(_ controller: UIDocumentPickerViewController, didPickDocumentsAt urls: [URL]) {
        let urls = Array(urls.prefix(most))
        DispatchQueue.global(qos: .userInitiated).async { [weak self] in
            var files: [[String: Any]] = []
            var failed: [String] = []
            for url in urls {
                if let file = PhotosPlugin.keep(url, name: url.lastPathComponent) { files.append(file) } else { failed.append(url.lastPathComponent) }
                // the picker's own copy
                try? FileManager.default.removeItem(at: url)
            }
            DispatchQueue.main.async { self?.ctx?.emit("files", ["files": files, "failed": failed]) }
        }
    }

    /// A copy in a folder of its own, under its own name, and what Rust is told of it.
    private static func keep(_ url: URL, name: String) -> [String: Any]? {
        let manager = FileManager.default
        guard let size = (try? url.resourceValues(forKeys: [.fileSizeKey]))?.fileSize else { return nil }
        if size > mostBytes { return ["path": "", "name": name, "size": size] }
        let folder = manager.temporaryDirectory.appendingPathComponent("attach/\(UUID().uuidString)", isDirectory: true)
        let file = folder.appendingPathComponent(name)
        do {
            try manager.createDirectory(at: folder, withIntermediateDirectories: true)
            try manager.copyItem(at: url, to: file)
        } catch {
            return nil
        }
        return ["path": file.path, "name": name, "size": size]
    }

    /// Quick Look plays video and sound and shows PDF, pictures and office files, with the system's share button.
    private func open(_ path: String, _ name: String, _ kind: String) {
        var url = URL(fileURLWithPath: path)
        // Quick Look draws as text only what it knows to be text: code is shown through a copy named as plain text
        if kind == "text", !(UTType(filenameExtension: url.pathExtension)?.conforms(to: .plainText) ?? false) {
            let folder = FileManager.default.temporaryDirectory.appendingPathComponent("view/\(url.deletingLastPathComponent().lastPathComponent)", isDirectory: true)
            let copy = folder.appendingPathComponent(url.lastPathComponent + ".txt")
            try? FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
            try? FileManager.default.removeItem(at: copy)
            if (try? FileManager.default.copyItem(at: url, to: copy)) != nil { url = copy }
        }
        guard FileManager.default.fileExists(atPath: url.path) else {
            ctx?.emit("failed", ["error": "That file is not there any more."])
            return
        }
        shown = PreviewedFile(url: url, title: name)
        let preview = QLPreviewController()
        preview.dataSource = self
        present(preview)
    }

    func numberOfPreviewItems(in controller: QLPreviewController) -> Int { shown == nil ? 0 : 1 }

    func previewController(_ controller: QLPreviewController, previewItemAt index: Int) -> QLPreviewItem { shown! }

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

private final class PreviewedFile: NSObject, QLPreviewItem {
    let previewItemURL: URL?
    let previewItemTitle: String?

    init(url: URL, title: String) {
        previewItemURL = url
        previewItemTitle = title
    }
}
