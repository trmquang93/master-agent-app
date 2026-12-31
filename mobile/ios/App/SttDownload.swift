import Foundation

/// One dictation model pack on its way into `<dir>/<name>.part` (src/stt.rs `fetch`). A `.part` already there is
/// resumed with a Range request; a server that answers 200 instead starts the pack over. Events: `download`
/// {gen, file, done}, `download-done` {gen, file} or `download-failed` {gen, file, error}. Rust checks the size and
/// sha256 and moves the finished pack into place.
final class SttDownload: NSObject, URLSessionDataDelegate {
    private let dir: String
    private let name: String
    private let url: URL
    private let expected: Int64
    private let gen: UInt64
    private let emitEvent: (String, [String: Any]) -> Void
    private let part: URL
    private let lock = NSLock()
    private var session: URLSession?
    private var task: URLSessionDataTask?
    private var handle: FileHandle?
    private var received: Int64 = 0
    private var reportedAt: TimeInterval = 0
    private var offset: Int64 = 0
    private var cancelled = false
    private var finished = false

    init?(dir: String, name: String, url: String, bytes: Int64, gen: UInt64, emit: @escaping (String, [String: Any]) -> Void) {
        // https only (or a local test server on this machine, for a debug build)
        guard let u = URL(string: url), let scheme = u.scheme?.lowercased(),
              scheme == "https" || (scheme == "http" && (u.host == "127.0.0.1" || u.host == "localhost")) else { return nil }
        self.dir = dir
        self.name = name
        self.url = u
        self.expected = bytes
        self.gen = gen
        self.emitEvent = emit
        self.part = URL(fileURLWithPath: dir).appendingPathComponent(name + ".part")
        super.init()
    }

    func start() {
        let fm = FileManager.default
        try? fm.createDirectory(atPath: dir, withIntermediateDirectories: true)
        let have = ((try? fm.attributesOfItem(atPath: part.path))?[.size] as? NSNumber)?.int64Value ?? 0
        // bytes past the end (a different server, a changed pack) are not a resume point
        if have > expected {
            try? fm.removeItem(at: part)
        }
        offset = have > 0 && have < expected ? have : 0
        if offset == 0, fm.fileExists(atPath: part.path) {
            try? fm.removeItem(at: part)
        }
        var request = URLRequest(url: url, cachePolicy: .reloadIgnoringLocalCacheData, timeoutInterval: 60)
        request.setValue("application/octet-stream", forHTTPHeaderField: "Accept")
        if offset > 0 {
            request.setValue("bytes=\(offset)-", forHTTPHeaderField: "Range")
        }
        let config = URLSessionConfiguration.ephemeral
        config.timeoutIntervalForRequest = 30
        config.timeoutIntervalForResource = 600
        let queue = OperationQueue()
        queue.maxConcurrentOperationCount = 1
        let s = URLSession(configuration: config, delegate: self, delegateQueue: queue)
        lock.lock()
        session = s
        let t = s.dataTask(with: request)
        task = t
        lock.unlock()
        t.resume()
    }

    func cancel() {
        lock.lock()
        cancelled = true
        let t = task
        let s = session
        let h = handle
        handle = nil
        task = nil
        session = nil
        lock.unlock()
        t?.cancel()
        try? h?.close()
        s?.invalidateAndCancel()
    }

    private func failed(_ error: String) {
        lock.lock()
        let already = finished || cancelled
        finished = true
        let h = handle
        let s = session
        handle = nil
        task = nil
        session = nil
        lock.unlock()
        try? h?.close()
        s?.finishTasksAndInvalidate()
        guard !already else { return }
        emitEvent("download-failed", ["gen": NSNumber(value: gen), "file": name, "error": error])
    }

    func urlSession(_ session: URLSession, dataTask: URLSessionDataTask, didReceive response: URLResponse, completionHandler: @escaping (URLSession.ResponseDisposition) -> Void) {
        guard let http = response as? HTTPURLResponse else {
            completionHandler(.cancel)
            failed("HTTP no answer")
            return
        }
        let fm = FileManager.default
        switch http.statusCode {
        case 206:
            guard let h = try? FileHandle(forUpdating: part) else {
                completionHandler(.cancel)
                failed("the download could not be saved")
                return
            }
            _ = try? h.seekToEnd()
            lock.lock()
            handle = h
            received = offset
            lock.unlock()
        case 200:
            // the server sent the whole pack: start over
            fm.createFile(atPath: part.path, contents: nil)
            guard let h = try? FileHandle(forWritingTo: part) else {
                completionHandler(.cancel)
                failed("the download could not be saved")
                return
            }
            lock.lock()
            handle = h
            received = 0
            lock.unlock()
        default:
            completionHandler(.cancel)
            failed("HTTP \(http.statusCode)")
            return
        }
        completionHandler(.allow)
    }

    func urlSession(_ session: URLSession, dataTask: URLSessionDataTask, didReceive data: Data) {
        lock.lock()
        let h = handle
        let live = !cancelled
        lock.unlock()
        guard live, let h else { return }
        do {
            try h.write(contentsOf: data)
        } catch {
            failed("the download could not be saved")
            return
        }
        lock.lock()
        received += Int64(data.count)
        let done = received
        let now = Date().timeIntervalSinceReferenceDate
        // about ten reports a second: a fast network does not flood the app with redraws
        if reportedAt > 0 && now - reportedAt < 0.1 && done != expected {
            lock.unlock()
            return
        }
        reportedAt = now
        lock.unlock()
        emitEvent("download", ["gen": NSNumber(value: gen), "file": name, "done": NSNumber(value: done)])
    }

    func urlSession(_ session: URLSession, task: URLSessionTask, didCompleteWithError error: Error?) {
        if let error {
            failed(error.localizedDescription)
            return
        }
        lock.lock()
        let total = received
        let live = !cancelled && !finished
        lock.unlock()
        guard live else { return }
        if total != expected {
            failed("HTTP incomplete")
            return
        }
        lock.lock()
        finished = true
        let h = handle
        let s = self.session
        handle = nil
        self.task = nil
        self.session = nil
        lock.unlock()
        try? h?.close()
        s?.finishTasksAndInvalidate()
        emitEvent("download-done", ["gen": NSNumber(value: gen), "file": name])
    }
}
