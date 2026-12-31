import AVFoundation
import Foundation
import RustCanvasPluginKit

/// Swift half of the app's `stt` plugin (src/stt.rs): the microphone, turned into the 16 kHz mono float samples
/// the tinyasr model reads. The recognition itself runs in Rust; nothing of the audio leaves the phone.
///
/// A debug build can read a recorded file in place of the microphone, for the simulator (which has none): launch
/// with `-sttAudio <file>` (WAV, AIFF, M4A; converted here to 16 kHz mono float). Release builds have no such path.
final class SttPlugin: NSObject, RustCanvasPlugin {
    let ns = "stt"
    let api: UInt32 = 1
    private var ctx: RustCanvasContext?
    private var download: SttDownload?
    private let engine = AVAudioEngine()
    private let lock = NSLock()
    private var converter: AVAudioConverter?
    private var output = Data()
    private var recording = false
    private var wanted = false
    private var stopByItself: DispatchWorkItem?
    #if DEBUG
    private var debugFile: String?
    #endif
    /// The most kept: 120 s of 16 kHz mono float.
    private static let maxBytes = 120 * 16000 * 4
    private static let rate = 16000.0

    func start(_ ctx: RustCanvasContext) {
        self.ctx = ctx
        #if DEBUG
        let args = ProcessInfo.processInfo.arguments
        if let k = args.firstIndex(of: "-sttAudio"), k + 1 < args.count { debugFile = args[k + 1] }
        #endif
    }

    /// The plugin's own stop (the runtime is going away): drop the recording, no event.
    func stop() {
        cancel()
        download?.cancel()
        download = nil
    }

    private func finishRecording() {
        wanted = false
        stopByItself?.cancel()
        stopByItself = nil
        lock.lock()
        let was = recording
        recording = false
        lock.unlock()
        guard was else { return }
        #if DEBUG
        if let file = debugFile {
            guard let pcm = Self.readFile(file) else {
                ctx?.emit("failed", ["error": "the audio file could not be read"])
                return
            }
            emit(pcm)
            return
        }
        #endif
        let data = drain()
        stopEngine()
        emit(data)
    }

    func call(_ call: RustCanvasCall) {
        switch call.op {
        case "start": startRecording()
        case "stop": finishRecording()
        case "cancel": cancel()
        case "download":
            let args = call.args
            let dir = args["dir"] as? String ?? ""
            let name = args["name"] as? String ?? ""
            let url = args["url"] as? String ?? ""
            let bytes = (args["bytes"] as? NSNumber)?.int64Value ?? 0
            let gen = (args["gen"] as? NSNumber)?.uint64Value ?? 0
            download?.cancel()
            guard !dir.isEmpty, !name.isEmpty, !name.contains("/"), bytes > 0,
                  let task = SttDownload(dir: dir, name: name, url: url, bytes: bytes, gen: gen, emit: { [weak self] event, data in self?.ctx?.emit(event, data) }) else {
                ctx?.emit("download-failed", ["gen": NSNumber(value: gen), "file": name, "error": "bad download request"])
                return
            }
            download = task
            task.start()
        case "download-cancel":
            download?.cancel()
            download = nil
        default: ctx?.fail(call.token, "unknown op '\(call.op)'")
        }
    }

    private func startRecording() {
        wanted = true
        #if DEBUG
        if debugFile != nil {
            stopByItself?.cancel()
            lock.lock(); output = Data(); recording = true; lock.unlock()
            ctx?.emit("started", [:])
            return
        }
        #endif
        AVAudioApplication.requestRecordPermission { [weak self] granted in
            DispatchQueue.main.async { self?.permission(granted) }
        }
    }

    private func permission(_ granted: Bool) {
        guard wanted else { return }
        guard granted else {
            wanted = false
            ctx?.emit("denied", [:])
            return
        }
        do {
            let session = AVAudioSession.sharedInstance()
            try session.setCategory(.record, mode: .measurement, options: [])
            try session.setActive(true)
            engine.stop()
            engine.reset()
            let input = engine.inputNode
            let format = input.outputFormat(forBus: 0)
            guard format.sampleRate > 0, format.channelCount > 0,
                  let target = AVAudioFormat(commonFormat: .pcmFormatFloat32, sampleRate: Self.rate, channels: 1, interleaved: false),
                  let conv = AVAudioConverter(from: format, to: target) else {
                throw NSError(domain: "stt", code: 1, userInfo: [NSLocalizedDescriptionKey: "no microphone input"])
            }
            converter = conv
            lock.lock(); output = Data(); lock.unlock()
            input.removeTap(onBus: 0)
            input.installTap(onBus: 0, bufferSize: 4096, format: format) { [weak self] buffer, _ in
                self?.append(buffer, to: target, with: conv)
            }
            engine.prepare()
            try engine.start()
            lock.lock(); recording = true; lock.unlock()
            ctx?.emit("started", [:])
            let stop = DispatchWorkItem { [weak self] in self?.finishRecording() }
            stopByItself = stop
            DispatchQueue.main.asyncAfter(deadline: .now() + 120, execute: stop)
        } catch {
            lock.lock(); recording = false; lock.unlock()
            wanted = false
            stopEngine()
            ctx?.emit("failed", ["error": error.localizedDescription])
        }
    }

    private func stopEngine() {
        engine.inputNode.removeTap(onBus: 0)
        engine.stop()
        try? AVAudioSession.sharedInstance().setActive(false)
    }

    private func cancel() {
        wanted = false
        stopByItself?.cancel()
        stopByItself = nil
        lock.lock()
        let was = recording
        recording = false
        output = Data()
        lock.unlock()
        guard was else { return }
        #if DEBUG
        if debugFile != nil { return }
        #endif
        stopEngine()
    }

    private func drain() -> Data {
        lock.lock()
        defer { lock.unlock() }
        let data = output
        output = Data()
        return data
    }

    /// One microphone buffer: resampled to 16 kHz mono float and kept.
    private func append(_ buffer: AVAudioPCMBuffer, to target: AVAudioFormat, with conv: AVAudioConverter) {
        lock.lock(); let live = recording; lock.unlock()
        guard live else { return }
        let ratio = Self.rate / buffer.format.sampleRate
        let frames = AVAudioFrameCount(Double(buffer.frameLength) * ratio) + 32
        guard let out = AVAudioPCMBuffer(pcmFormat: target, frameCapacity: frames) else { return }
        var supplied = false
        var error: NSError?
        conv.convert(to: out, error: &error) { _, status in
            if supplied {
                status.pointee = .noDataNow
                return nil
            }
            supplied = true
            status.pointee = .haveData
            return buffer
        }
        guard error == nil, out.frameLength > 0, let samples = out.floatChannelData?[0] else { return }
        let bytes = UnsafeBufferPointer<UInt8>(start: UnsafeRawPointer(samples).assumingMemoryBound(to: UInt8.self), count: Int(out.frameLength) * MemoryLayout<Float>.size)
        lock.lock()
        if recording && output.count < Self.maxBytes {
            output.append(contentsOf: bytes.prefix(Self.maxBytes - output.count))
        }
        lock.unlock()
    }

    private func emit(_ data: Data) {
        guard !data.isEmpty, data.count >= 4 else {
            ctx?.emit("failed", ["error": "nothing was recorded"])
            return
        }
        let seconds = Double(data.count / 4) / Self.rate
        ctx?.emit("audio", ["seconds": seconds], bytes: data)
    }

    #if DEBUG
    /// Reads a recorded file (WAV, AIFF, M4A, ...) as 16 kHz mono float samples, little-endian.
    private static func readFile(_ path: String) -> Data? {
        guard let file = try? AVAudioFile(forReading: URL(fileURLWithPath: path)) else { return nil }
        let format = file.processingFormat
        guard format.sampleRate > 0,
              let target = AVAudioFormat(commonFormat: .pcmFormatFloat32, sampleRate: rate, channels: 1, interleaved: false),
              let conv = AVAudioConverter(from: format, to: target) else { return nil }
        let frames = AVAudioFrameCount(file.length)
        guard frames > 0, let input = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: frames) else { return nil }
        do { try file.read(into: input) } catch { return nil }
        var out = Data()
        var pending: AVAudioPCMBuffer? = input
        var error: NSError?
        while out.count < maxBytes {
            guard let chunk = AVAudioPCMBuffer(pcmFormat: target, frameCapacity: 8192) else { return nil }
            error = nil
            let status = conv.convert(to: chunk, error: &error) { _, state in
                if let buffer = pending {
                    pending = nil
                    state.pointee = .haveData
                    return buffer
                }
                state.pointee = .endOfStream
                return nil
            }
            if error != nil { return nil }
            if chunk.frameLength > 0, let samples = chunk.floatChannelData?[0] {
                let bytes = UnsafeBufferPointer<UInt8>(start: UnsafeRawPointer(samples).assumingMemoryBound(to: UInt8.self), count: Int(chunk.frameLength) * MemoryLayout<Float>.size)
                out.append(contentsOf: bytes.prefix(maxBytes - out.count))
            }
            if status == .endOfStream || status == .error || chunk.frameLength == 0 { break }
        }
        return out.isEmpty ? nil : out
    }
    #endif
}
