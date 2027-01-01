import CoreText
import RustCanvasPluginKit
import SwiftUI

/// The only view in the app. It reports its size, forwards touches and keys to the Rust `UiApp`,
/// and paints the draw commands Rust returns. No layout, rules or state live here.
struct ContentView: View {
    @State private var app: UiApp
    /// Rust's bundled PNG icons, decoded once, plus the images the app made at run time (`Cx::put_image`).
    @State private var images: [String: UIImage]
    /// The `imagesRev` the run-time images were last read at.
    @State private var imagesRev: UInt32 = 0
    /// Cropped copies of those images for `Sprite` commands with a source rect, cut once.
    private let crops = SpriteCrops()
    /// Bumped when Rust says the scene changed, so the canvas repaints.
    @State private var frame = 0
    /// The touch layer, so a system back swipe can cancel the fingers it took over.
    @State private var touchHandle = TouchHandle()
    /// True while Rust is animating: drives the per-frame timeline.
    @State private var animating = false
    /// True when Rust picked the dark theme. Kept as state (not read from `frame` in `body`), so a new
    /// frame repaints the canvas without re-evaluating the whole view.
    @State private var dark = false
    /// True while a Rust text field has focus: the keyboard is up.
    @State private var keyboard = false
    /// The key where Return is on that keyboard: return, done or search, per field (`App::return_key`).
    @State private var returnKey: HostReturnKey = .return
    /// The focused field as the keyboard edits it, and the `editorRev` it was last read at.
    @State private var input = RustCanvasTextModel()
    /// The text fields as real platform views above the canvas, and the field Rust has the focus on.
    @State private var fields = RustCanvasFieldLayer()
    @State private var reader = RustCanvasTextLayer()
    /// The hardware keyboard's shortcuts, around the text views.
    @State private var keys = SendKeyView()
    @State private var focused: String?
    /// True: the focused field's own view holds the keyboard, and `KeyCatcher` stays out of it.
    @State private var ownKeyboard = false
    @State private var editorRev: UInt32 = 0
    @State private var waker = Waker()
    /// Where the on-screen keyboard ends up, in screen coordinates (SwiftUI does not count it as a safe-area inset here).
    @State private var keyboardFrame: CGRect = .zero
    /// Rust builds the accessibility tree only while VoiceOver is on.
    @Environment(\.accessibilityVoiceOverEnabled) private var voiceOver
    /// Device pixels per point: Rust rounds its touch slop up to whole device pixels with it.
    @Environment(\.displayScale) private var displayScale
    /// The project's font (from the app bundle), shared with Rust so it measures what is drawn here.
    private let fonts: HostFonts
    /// Runs plugin calls (haptics, clipboard, ...) on the native side; see `RustCanvasPlugins.swift` (generated).
    @State private var plugins: RustCanvasPluginHost

    init() {
        let app = UiApp(dataDir: ContentView.dataDir())
        fonts = HostFonts(for: app)
        _app = State(initialValue: app)
        _plugins = State(initialValue: RustCanvasPluginHost(app: app, plugins: rustCanvasPlugins))  // before the first scene()
        _images = State(initialValue: Dictionary(uniqueKeysWithValues: app.images().compactMap { asset in
            UIImage(data: asset.png).map { (asset.name, $0) }
        }))
    }

    var body: some View {
        // The outer reader keeps the real safe-area insets (the keyboard counts as one, so Rust
        // lays out above it); the inner one (which ignores the safe area) gives the full-screen
        // size Rust lays out in.
        GeometryReader { outer in
            let insets = outer.safeAreaInsets
            GeometryReader { geo in
                // Read by the view itself, not only inside the renderer or the timeline: their reads do not always make a
                // dependency, so at rest a new frame (a plugin's answer, a keystroke, a message from another thread)
                // stayed unpainted until the next touch.
                let revision = frame
                // While Rust animates, the timeline repaints every frame; when it is done it pauses.
                TimelineView(.animation(paused: !animating)) { timeline in
                    Canvas { ctx, _ in
                        _ = revision
                        _ = timeline.date
                        let cmds = app.scene()
                        place(natives: cmds)  // the real views of native widgets move with this very frame
                        fields.place(app.textFields().map(RustCanvasField.init))  // and so do the text views
                        reader.place(app.nativeText().map(RustCanvasText.init))
                        draw(cmds, in: ctx)
                        // `view()` declares its animation (`animate_until`) only while it is drawn, after the change that
                        // caused this draw was already asked about. While at rest, ask again once the draw is done: tied to
                        // the draw itself, not to a delay, so a slow or stalled main thread cannot slip in between.
                        if !animating { DispatchQueue.main.async { sync() } }
                    }
                    .onChange(of: timeline.date) { sync() }
                }
                // Every finger goes to Rust with a stable id; Rust decides what they mean (tap, scroll, pinch).
                .overlay { TouchSurface(handle: touchHandle) { id, phase, points in send(id, phase, points) } }
                // Native widgets (a web view, a map): their real views sit above the canvas, empty space stays the canvas's.
                .overlay { NativeOverlay(layer: plugins.native) }
                // The text fields are real text views: suggestions, cursor drag, selection and the edit menu are the system's.
                // The selectable text's views too: a selection there must not take the shortcuts away.
                .overlay {
                    FieldOverlay(keys: keys, fields: fields, reader: reader) {
                        // `key` has no modifiers: Shift is said around it
                        setShiftHeld(held: true)
                        input.onReturn()
                        setShiftHeld(held: false)
                    }
                }
                // VoiceOver: Rust's accessibility nodes as invisible native elements over the canvas.
                .overlay(alignment: .topLeading) {
                    if voiceOver || ProcessInfo.processInfo.arguments.contains("-rustCanvasA11y") { accessibilityLayer }  // `-rustCanvasA11y`: debug aid, the simulator has no VoiceOver
                }
                // The swipe back from the left edge is Rust's (`App::back_drag`): the touches above already carry it.
                // Pointer / trackpad scrolling = Rust's wheel.
                .background(WindowGestures(onWheel: { p, dx, dy in
                    if app.wheel(x: Float(p.x), y: Float(p.y), dx: Float(dx), dy: Float(dy)) { frame += 1 }
                    sync()
                }))
                // Hidden view that owns the keyboard: Rust decides when it is needed.
                .background(KeyCatcher(active: keyboard, returnKey: returnKey, input: input)
                    .frame(width: 1, height: 1).opacity(0.01))
                .onAppear {
                    plugins.onWake = { frame += 1; sync() }  // plugin events arrived: repaint
                    waker.onWake = { frame += 1; sync() }  // so did something from one of Rust's own threads
                    app.setWaker(waker: waker)
                    input.onEdit = { edited in
                        if app.editText(edit: HostEditor(edited)) { frame += 1 }
                        sync()
                        return app.editor().map(RustCanvasEditor.init)
                    }
                    input.onReturn = { if app.key(key: .enter) { frame += 1 }; sync() }
                    keys.shortcuts = { shortcutList(typing: $0).map { ($0.chord, $0.title) } }
                    keys.press = { chord in
                        userActive()
                        app.deliver(events: [PluginEvent(ns: "keyboard", name: "press", json: "{\"chord\":\(Self.quoted(chord))}", bytes: Data())])
                        frame += 1
                        sync()
                    }
                    app.setNativeFields(on: true)
                    app.setNativeText(on: true)
                    reader.font = { fonts.uiFont(size: $0, bold: $1, code: $2) }
                    reader.onEnd = { if app.endNativeText() { frame += 1 } }
                    ownKeyboard = app.showsNativeFields()
                    fields.font = { fonts.uiFont(size: $0) }
                    fields.onFocus = { if app.focusField(id: $0) { frame += 1 }; sync() }
                    fields.onBlur = { if app.blurField(id: $0) { frame += 1 }; sync() }
                    fields.onEdit = input.onEdit
                    fields.onReturn = input.onReturn
                    // a picture pasted into the message box is attached, as one from the picker
                    let photos = rustCanvasPlugins.compactMap { $0 as? PhotosPlugin }.first
                    fields.takesImages = { $0.hasPrefix("composer:") }
                    fields.onPasteImages = { _, images in photos?.attach(images) }
                    app.setDensity(pixelsPerPoint: Float(displayScale))
                    resize(geo.size, outer.safeAreaInsets)
                    sync()
                    // Debug aid for screenshots: launch with `-autoplay N`.
                    let args = ProcessInfo.processInfo.arguments
                    if let k = args.firstIndex(of: "-autoplay"), k + 1 < args.count, let n = UInt32(args[k + 1]) {
                        app.autoplay(n: n)
                        frame += 1
                    }
                }
                // Agent inbox: Rust runs commands an agent dropped in `agent-in.txt` (see README).
                .onReceive(Timer.publish(every: 0.25, on: .main, in: .common).autoconnect()) { _ in
                    if app.agentPump() {
                        frame += 1
                        sync()
                    }
                }
                .onReceive(NotificationCenter.default.publisher(for: UIResponder.keyboardWillChangeFrameNotification)) { note in
                    let end = (note.userInfo?[UIResponder.keyboardFrameEndUserInfoKey] as? CGRect) ?? .zero
                    keyboardFrame = end
                }
                .onOpenURL { plugins.deepLink($0) }
                .onChange(of: displayScale) { app.setDensity(pixelsPerPoint: Float(displayScale)) }
                .onChange(of: geo.size) { resize(geo.size, outer.safeAreaInsets) }
                .onChange(of: insets) { resize(geo.size, outer.safeAreaInsets) }
                .onChange(of: keyboardFrame) { resize(geo.size, outer.safeAreaInsets) }
            }
            .ignoresSafeArea()
        }
        .preferredColorScheme(dark ? .dark : .light)
    }

    private var accessibilityLayer: some View {
        _ = frame
        return ZStack(alignment: .topLeading) {
            ForEach(Array(app.accessibility().enumerated()), id: \.offset) { _, n in element(n) }
        }
        .allowsHitTesting(false)
    }

    /// One Rust accessibility node as an invisible element at its rect. A paragraph is one element with
    /// the whole text as its label (Rust already merged its lines). Only nodes with an action get an
    /// action (an action makes VoiceOver call the element a button). Live regions are spoken through the
    /// `a11y` plugin (`announce`), so nothing extra is set here.
    @ViewBuilder private func element(_ n: A11yNode) -> some View {
        if n.role == .textField, let id = n.id, fields.shows(id) { EmptyView() } else { canvasElement(n) }  // the text view is its own element
    }

    @ViewBuilder private func canvasElement(_ n: A11yNode) -> some View {
        let base = Color.clear
            .frame(width: CGFloat(n.w), height: CGFloat(n.h))
            .offset(x: CGFloat(n.x), y: CGFloat(n.y))
            .accessibilityElement()
            .accessibilityLabel(n.label)
            .accessibilityValue(n.value ?? n.checked.map { $0 ? "on" : "off" } ?? "")
            .accessibilityAddTraits(n.role == .text ? .isStaticText : [])
            .accessibilityAddTraits(n.selected == true ? .isSelected : [])
        if let id = n.action, n.enabled {
            base.accessibilityAction { _ = app.perform(id: id); frame += 1; sync() }
        } else if n.role == .scrollArea, let id = n.id {
            base.accessibilityScrollAction { edge in
                _ = app.runCommand(line: "scroll \(id) by \(edge == .top ? -n.h * 0.8 : n.h * 0.8)")
                frame += 1
            }
        } else if n.role == .button {
            base.accessibilityAddTraits(.isButton).disabled(true)  // dimmed, not tappable
        } else {
            base
        }
    }

    private static func quoted(_ text: String) -> String {
        (try? JSONEncoder().encode(text)).map { String(decoding: $0, as: UTF8.self) } ?? "\"\""
    }

    /// Where Rust keeps settings and saves.
    private static func dataDir() -> String {
        let url = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
        return privateDataDir(url).path
    }

    /// Re-reads what Rust wants from the host: more frames, the keyboard.
    private func sync() {
        let status = app.status()
        if status.animating != animating { animating = status.animating }  // setting it redraws, and a draw at rest asks again
        if status.returnKey != returnKey { returnKey = status.returnKey }
        if status.editorRev != editorRev {
            editorRev = status.editorRev
            let editor = app.editor().map(RustCanvasEditor.init)
            focused = editor?.field
            fields.adopt(editor)
            input.adopt(editor)
        }
        // Two views after the keyboard would take it from each other: with text views, the hidden one is never used.
        fields.focus(status.keyboard ? focused : nil, returnKey: status.returnKey.uiKit)
        if (status.keyboard && !ownKeyboard) != keyboard { keyboard = status.keyboard && !ownKeyboard }
        if !status.keyboard { keys.claim() }
        if status.dark != dark { dark = status.dark }
        if status.imagesRev != imagesRev {
            for asset in app.imagesChanged(since: imagesRev) {
                images[asset.name] = UIImage(data: asset.png)  // empty bytes: removed, so nil
                crops.forget(asset.name)
            }
            imagesRev = status.imagesRev
            frame += 1
        }
        plugins.pump(status.calls)  // zero on idle frames: no extra call into Rust
    }

    private func resize(_ size: CGSize, _ safe: EdgeInsets) {
        // The insets go to Rust WITHOUT the keyboard (`Ui::bar_inset` keeps a tab bar behind it); the keyboard goes in
        // separately. SwiftUI's safe-area insets already include the keyboard, so with it up the bottom comes from the window.
        var i = safe
        let window = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
            .flatMap { $0.windows }.first { $0.isKeyWindow }
        let keyboard = keyboardOverlap(window)
        if keyboard > 0 {
            i.bottom = window?.safeAreaInsets.bottom ?? 0
        }
        setWindowLead(points: Float(windowLead(window)))
        app.setKeyboardHeight(height: Float(keyboard))
        app.resize(
            width: Float(size.width), height: Float(size.height),
            insets: Insets(top: Float(i.top), left: Float(i.leading), bottom: Float(i.bottom), right: Float(i.trailing))
        )
        frame += 1
    }

    /// How much of the window the keyboard covers from below. A window need not fill the screen, and a floating keyboard
    /// that does not reach its bottom edge covers no column of it.
    private func keyboardOverlap(_ window: UIWindow?) -> CGFloat {
        guard let window, !keyboardFrame.isEmpty else { return 0 }
        let end = window.convert(keyboardFrame, from: window.screen.coordinateSpace)
        return end.maxY < window.bounds.maxY - 1 ? 0 : max(0, window.bounds.maxY - end.minY)
    }

    /// The width the window's own buttons take at the leading end of its top edge (iPadOS 26 windows).
    private func windowLead(_ window: UIWindow?) -> CGFloat {
        guard #available(iOS 26.0, *), let window, UIDevice.current.userInterfaceIdiom == .pad else { return 0 }
        let plain = window.layoutGuide(for: .safeArea())
        let adapted = window.layoutGuide(for: .safeArea(cornerAdaptation: .horizontal))
        window.layoutIfNeeded()
        // full screen rounds the corner by a few points; only a window's buttons take real room
        let lead = adapted.layoutFrame.minX - plain.layoutFrame.minX
        return lead > 24 ? lead : 0
    }

    /// The samples of one finger's event, oldest first.
    private func send(_ id: UInt32, _ phase: PointerPhase, _ points: [CGPoint]) {
        var changed = false
        for p in points where app.touch(id: id, phase: phase, x: Float(p.x), y: Float(p.y)) { changed = true }
        if changed { frame += 1 }
        sync()
    }

    /// The `Native` entries ride at the end of `scene()`: hand them to the widget layer (no extra call into Rust).
    private func place(natives cmds: [DrawCmd]) {
        var slots: [RustCanvasSlot] = []
        for cmd in cmds.reversed() {
            guard case let .native(id, ns, kind, x, y, w, h, vx, vy, vw, vh, radius, alpha, live, interactive) = cmd else { break }
            slots.append(RustCanvasSlot(id: id, ns: ns, kind: kind, x: Double(x), y: Double(y), w: Double(w), h: Double(h),
                                  vx: Double(vx), vy: Double(vy), vw: Double(vw), vh: Double(vh),
                                  radius: Double(radius), alpha: Double(alpha), live: live, interactive: interactive))
        }
        plugins.place(slots.reversed())
    }

    private func draw(_ cmds: [DrawCmd], in root: GraphicsContext) {
        // Clips nest: each PushClip derives a clipped copy of the context, PopClip drops it.
        var stack = [root]
        for (i, cmd) in cmds.enumerated() {
            switch cmd {
            case let .pushClip(x, y, w, h):
                var clipped = stack[stack.count - 1]
                clipped.clip(to: Path(CGRect(x: CGFloat(x), y: CGFloat(y), width: CGFloat(w), height: CGFloat(h))))
                stack.append(clipped)
            case .popClip:
                if stack.count > 1 { stack.removeLast() }
            case let .backdrop(x, y, w, h, radius, blur, tint, edge, _):
                drawBackdrop(CGRect(x: CGFloat(x), y: CGFloat(y), width: CGFloat(w), height: CGFloat(h)), radius: CGFloat(radius), blur: CGFloat(blur), tint: tint, edge: edge, below: cmds[..<i], in: stack[stack.count - 1])
            default:
                draw(cmd, in: stack[stack.count - 1])
            }
        }
    }

    /// `DrawCmd.Backdrop`: the commands before it that reach into the (grown) rect are replayed into a layer that
    /// the GPU blurs (Gaussian, `blur` pt) and saturates, the layer is drawn through the rounded rect, then the tint and the rim.
    /// The same on every iOS version (no system material).
    private func drawBackdrop(_ rect: CGRect, radius: CGFloat, blur: CGFloat, tint: UInt32, edge: UInt32, below: ArraySlice<DrawCmd>, in ctx: GraphicsContext) {
        let shape = Path(roundedRect: rect, cornerRadius: radius)
        var clipped = ctx
        clipped.clip(to: shape)
        let area = rect.insetBy(dx: -blur * 3, dy: -blur * 3)
        // filters set on the parent apply to the layer as a whole (set inside, each replayed item would be blurred on its own)
        clipped.addFilter(.saturation(1.5))
        clipped.addFilter(.blur(radius: blur))
        clipped.drawLayer { layer in
            var stack = [layer]
            for cmd in below {
                switch cmd {
                case let .pushClip(x, y, w, h):
                    var c = stack[stack.count - 1]
                    c.clip(to: Path(CGRect(x: CGFloat(x), y: CGFloat(y), width: CGFloat(w), height: CGFloat(h))))
                    stack.append(c)
                case .popClip:
                    if stack.count > 1 { stack.removeLast() }
                case .native, .backdrop:
                    break
                default:
                    if let b = ContentView.bounds(of: cmd), b.intersects(area) { draw(cmd, in: stack[stack.count - 1]) }
                }
            }
        }
        ctx.fill(shape, with: .color(Color(argb: tint)))
        if edge >> 24 != 0 {
            ctx.stroke(Path(roundedRect: rect.insetBy(dx: 0.5, dy: 0.5), cornerRadius: max(radius - 0.5, 0)), with: .color(Color(argb: edge)), lineWidth: 1)
        }
    }

    /// The box a paint command can reach (rotated sprites generously); nil for clips and native slots.
    private static func bounds(of cmd: DrawCmd) -> CGRect? {
        func r(_ x: Float, _ y: Float, _ w: Float, _ h: Float) -> CGRect { CGRect(x: CGFloat(x), y: CGFloat(y), width: CGFloat(w), height: CGFloat(h)) }
        switch cmd {
        case let .roundRect(x, y, w, h, _, _), let .text(_, x, y, w, h, _, _, _, _), let .image(_, x, y, w, h, _): return r(x, y, w, h)
        case let .sprite(_, x, y, w, h, _, _, _, _, _, _, _):
            let m = max(w, h)
            return r(x - m, y - m, w + 2 * m, h + 2 * m)
        case let .line(x1, y1, x2, y2, width, _):
            let k = width / 2
            return r(min(x1, x2) - k, min(y1, y2) - k, abs(x2 - x1) + width, abs(y2 - y1) + width)
        case let .path(points, closed, _, _, width):
            return path(points, closed: closed).boundingRect.insetBy(dx: -CGFloat(width) / 2, dy: -CGFloat(width) / 2)
        default: return nil
        }
    }


    /// The outline of `DrawCmd.path` (`points` is x, y, x, y, ...).
    private static func path(_ points: [Float], closed: Bool) -> Path {
        var p = Path()
        for i in stride(from: 0, to: points.count - 1, by: 2) {
            let at = CGPoint(x: CGFloat(points[i]), y: CGFloat(points[i + 1]))
            if i == 0 { p.move(to: at) } else { p.addLine(to: at) }
        }
        if closed { p.closeSubpath() }
        return p
    }

    private func draw(_ cmd: DrawCmd, in ctx: GraphicsContext) {
        switch cmd {
        case let .roundRect(x, y, w, h, radius, color):
            let rect = CGRect(x: CGFloat(x), y: CGFloat(y), width: CGFloat(w), height: CGFloat(h))
            ctx.fill(Path(roundedRect: rect, cornerRadius: CGFloat(radius)), with: .color(Color(argb: color)))
        case let .image(name, x, y, w, h, tint):
            // Template image: only its alpha is used, painted with the tint.
            guard let image = images[name] else { return }
            var resolved = ctx.resolve(Image(uiImage: image).renderingMode(.template))
            resolved.shading = .color(Color(argb: tint))
            ctx.draw(resolved, in: CGRect(x: CGFloat(x), y: CGFloat(y), width: CGFloat(w), height: CGFloat(h)))
        case let .sprite(name, x, y, w, h, src, rot, px, py, flipX, flipY, tint):
            // Own colors: crop, scale into the box, flip around its center, rotate around the pivot, tint.
            guard let image = images[name].flatMap({ crops.image($0, name: name, src: src) }) else { return }
            var c = ctx
            let rect = CGRect(x: CGFloat(x), y: CGFloat(y), width: CGFloat(w), height: CGFloat(h))
            let pivot = CGPoint(x: CGFloat(x + px * w), y: CGFloat(y + py * h))
            c.translateBy(x: pivot.x, y: pivot.y)
            c.rotate(by: .radians(Double(rot)))
            c.translateBy(x: -pivot.x, y: -pivot.y)
            c.translateBy(x: rect.midX, y: rect.midY)
            c.scaleBy(x: flipX ? -1 : 1, y: flipY ? -1 : 1)
            c.translateBy(x: -rect.midX, y: -rect.midY)
            if tint != 0xFFFF_FFFF {
                c.opacity = Double(tint >> 24) / 255
                c.addFilter(.colorMultiply(Color(argb: tint | 0xFF00_0000)))
            }
            c.draw(Image(uiImage: image).interpolation(.high), in: rect)
        case let .line(x1, y1, x2, y2, width, color):
            var path = Path()
            path.move(to: CGPoint(x: CGFloat(x1), y: CGFloat(y1)))
            path.addLine(to: CGPoint(x: CGFloat(x2), y: CGFloat(y2)))
            ctx.stroke(path, with: .color(Color(argb: color)), style: StrokeStyle(lineWidth: CGFloat(width), lineCap: .round))
        case let .path(points, closed, fill, stroke, width):
            let path = ContentView.path(points, closed: closed)
            if fill >> 24 != 0 { ctx.fill(path, with: .color(Color(argb: fill))) }
            if stroke >> 24 != 0, width > 0 {
                ctx.stroke(path, with: .color(Color(argb: stroke)), style: StrokeStyle(lineWidth: CGFloat(width), lineCap: .round, lineJoin: .round))
            }
        case let .text(text, x, y, w, h, size, bold, color, align):
            // Code (`Ui::code`) is text that starts with U+FDD0, a noncharacter no real text holds.
            let code = text.unicodeScalars.first?.value == 0xFDD0  // Swift refuses the noncharacter in a literal
            let label = Text(code ? String(text.unicodeScalars.dropFirst()) : text)
                .font(fonts.font(size: CGFloat(size), bold: bold, code: code))
                .foregroundColor(Color(argb: color))
            let midY = CGFloat(y + h / 2)
            switch align {
            case .center: ctx.draw(label, at: CGPoint(x: CGFloat(x + w / 2), y: midY), anchor: .center)
            case .left: ctx.draw(label, at: CGPoint(x: CGFloat(x), y: midY), anchor: .leading)
            case .right: ctx.draw(label, at: CGPoint(x: CGFloat(x + w), y: midY), anchor: .trailing)
            }
        case .pushClip, .popClip:
            break  // handled by the caller
        case .backdrop:
            break  // handled by the caller (it needs the commands before it)
        case .native:
            break  // a real view, placed by `place(natives:)`; the placeholder was drawn by the commands before it
        }
    }
}

/// Cuts the `src` rect (pixels) out of an image once per (name, rect), for `Sprite` commands.
final class SpriteCrops {
    private var cache: [String: UIImage] = [:]

    /// The image behind `name` changed: its crops are stale.
    func forget(_ name: String) { cache = cache.filter { !$0.key.hasPrefix("\(name)@") } }

    func image(_ image: UIImage, name: String, src: [Float]?) -> UIImage? {
        guard let src, src.count == 4 else { return image }
        let key = "\(name)@\(src)"
        if let hit = cache[key] { return hit }
        let rect = CGRect(x: CGFloat(src[0].rounded()), y: CGFloat(src[1].rounded()), width: CGFloat(src[2].rounded()), height: CGFloat(src[3].rounded()))
        guard let cg = image.cgImage?.cropping(to: rect) else { return nil }
        let crop = UIImage(cgImage: cg, scale: 1, orientation: .up)
        cache[key] = crop
        return crop
    }
}

/// The project's fonts, from the app bundle: any `.ttf` / `.otf` the build copied next to the app. A file named
/// `*Mono*` is the code font, a file named `*Bold*` the bold face of its kind (one file serves for both; the same
/// rules as `rustcanvas/src/text.rs`). Rust gets the bytes to measure with (`UiApp.setFonts`, `setMonoFonts`) and
/// this view draws with the same faces, so a device matches the headless PNG. No font file, or an unreadable one:
/// the system font and Rust's approximate metrics.
struct HostFonts {
    private var regular: String?
    private var bold: String?
    private var mono: String?
    private var monoBold: String?

    init(for app: UiApp) {
        let urls = ["otf", "ttf"]
            .flatMap { Bundle.main.urls(forResourcesWithExtension: $0, subdirectory: nil) ?? [] }
            .sorted { $0.lastPathComponent < $1.lastPathComponent }
        let isMono = { (u: URL) in u.lastPathComponent.lowercased().contains("mono") }
        (regular, bold) = HostFonts.load(urls.filter { !isMono($0) }) { app.setFonts(regular: $0, bold: $1) }
        (mono, monoBold) = HostFonts.load(urls.filter(isMono)) { app.setMonoFonts(regular: $0, bold: $1) }
    }

    /// Hands a family's bytes to Rust and, when Rust can read them, registers it for drawing.
    private static func load(_ urls: [URL], into set: (Data, Data?) -> Bool) -> (String?, String?) {
        let isBold = { (u: URL) in u.lastPathComponent.lowercased().contains("bold") }
        guard let r = urls.first(where: { !isBold($0) }) ?? urls.first, let data = try? Data(contentsOf: r) else { return (nil, nil) }
        let b = urls.first(where: isBold)
        guard set(data, b.flatMap { try? Data(contentsOf: $0) }) else { return (nil, nil) }
        let regular = register(r)
        return (regular, b.flatMap(register) ?? regular)
    }

    /// Makes the file usable by name in this process and returns its PostScript name.
    private static func register(_ url: URL) -> String? {
        CTFontManagerRegisterFontsForURL(url as CFURL, .process, nil)  // false if already registered: fine
        let d = (CTFontManagerCreateFontDescriptorsFromURL(url as CFURL) as? [CTFontDescriptor])?.first
        return d.flatMap { CTFontDescriptorCopyAttribute($0, kCTFontNameAttribute) as? String }
    }

    /// The faces for the text views of fields and of selected text, as `font` picks them.
    func uiFont(size: CGFloat, bold isBold: Bool = false, code: Bool = false) -> UIFont {
        let name = code ? (isBold ? monoBold : mono) : (isBold ? bold : regular)
        if let name, let font = UIFont(name: name, size: size) { return font }
        let weight: UIFont.Weight = isBold ? .bold : .regular
        // SF Mono advances 0.618 em; Rust lays code out in 0.6 em cells.
        return code ? .monospacedSystemFont(ofSize: size * 0.6 / 0.618, weight: weight) : .systemFont(ofSize: size, weight: weight)
    }

    func font(size: CGFloat, bold isBold: Bool, code: Bool = false) -> Font {
        let name = code ? (isBold ? monoBold : mono) : (isBold ? bold : regular)
        if let name { return .custom(name, fixedSize: size) }
        // SF Mono advances 0.618 em; Rust lays code out in 0.6 em cells when the app ships no code font.
        return .system(size: code ? size * 0.6 / 0.618 : size, weight: isBold ? .bold : .regular, design: code ? .monospaced : .default)
    }
}

/// Mounts the widget layer (`RustCanvasPluginHost.native`) above the canvas.
struct NativeOverlay: UIViewRepresentable {
    let layer: RustCanvasNativeLayer
    func makeUIView(context: Context) -> RustCanvasNativeLayer { layer }
    func updateUIView(_ view: RustCanvasNativeLayer, context: Context) {}
}

/// Lets the host reach the touch layer (to cancel its fingers).
final class TouchHandle {
    weak var view: TouchView?
}

/// A transparent view over the canvas that forwards raw touches: one `(id, phase, point)` per finger and
/// event, the id stable from the finger's down to its up. No gesture recognizers: Rust decides what
/// the fingers mean (tap, scroll, drag, long press, pinch).
struct TouchSurface: UIViewRepresentable {
    let handle: TouchHandle
    var onTouch: (UInt32, PointerPhase, [CGPoint]) -> Void

    func makeUIView(context: Context) -> TouchView {
        let v = TouchView()
        handle.view = v
        return v
    }
    func updateUIView(_ view: TouchView, context: Context) { view.onTouch = onTouch }
}

final class TouchView: UIView {
    var onTouch: (UInt32, PointerPhase, [CGPoint]) -> Void = { _, _, _ in }
    private var ids: [ObjectIdentifier: UInt32] = [:]
    private var nextId: UInt32 = 0

    init() {
        super.init(frame: .zero)
        isMultipleTouchEnabled = true
        backgroundColor = .clear
    }
    required init?(coder: NSCoder) { fatalError() }

    override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent?) {
        for t in touches {
            ids[ObjectIdentifier(t)] = nextId
            onTouch(nextId, .down, [t.location(in: self)])
            nextId &+= 1
        }
    }

    override func touchesMoved(_ touches: Set<UITouch>, with event: UIEvent?) {
        for t in touches {
            guard let id = ids[ObjectIdentifier(t)] else { continue }
            // Every sample the panel took since the last event (up to 240 Hz), so a fast stroke stays a curve.
            // Together: the host asks Rust for its status once for them, which builds a frame.
            onTouch(id, .move, (event?.coalescedTouches(for: t) ?? [t]).map { $0.location(in: self) })
        }
    }

    override func touchesEnded(_ touches: Set<UITouch>, with event: UIEvent?) {
        for t in touches {
            if let id = ids.removeValue(forKey: ObjectIdentifier(t)) { onTouch(id, .up, [t.location(in: self)]) }
        }
    }

    override func touchesCancelled(_ touches: Set<UITouch>, with event: UIEvent?) {
        for t in touches {
            if let id = ids.removeValue(forKey: ObjectIdentifier(t)) { onTouch(id, .cancel, [.zero]) }
        }
    }
}

/// Window-level gestures the canvas cannot see: pointer / trackpad scrolling (wheel). The recognizer lives
/// on the window (a SwiftUI background gets no touches) and does not cancel the canvas's own touches.
struct WindowGestures: UIViewRepresentable {
    var onWheel: (CGPoint, CGFloat, CGFloat) -> Void

    func makeUIView(context: Context) -> GestureView { GestureView() }
    func updateUIView(_ view: GestureView, context: Context) {
        view.onWheel = onWheel
    }
}

final class GestureView: UIView {
    var onWheel: (CGPoint, CGFloat, CGFloat) -> Void = { _, _, _ in }
    /// Only scroll events (mouse wheel, trackpad), never touches.
    private lazy var wheel: UIPanGestureRecognizer = {
        let g = UIPanGestureRecognizer(target: self, action: #selector(scrolled(_:)))
        g.allowedScrollTypesMask = .all
        g.allowedTouchTypes = []
        g.cancelsTouchesInView = false
        return g
    }()

    /// Every touch in the window, the text views' and sheets' too, which the canvas's touch layer does not see.
    private let touches = TouchWatcher()

    override func willMove(toWindow window: UIWindow?) {
        wheel.view?.removeGestureRecognizer(wheel)
        window?.addGestureRecognizer(wheel)
        touches.view?.removeGestureRecognizer(touches)
        window?.addGestureRecognizer(touches)
    }

    /// The pan's translation is where the content went; Rust wants where to scroll to, so it is negated.
    @objc private func scrolled(_ g: UIPanGestureRecognizer) {
        guard g.state == .began || g.state == .changed else { return }
        userActive()
        let t = g.translation(in: nil)
        g.setTranslation(.zero, in: nil)
        onWheel(g.location(in: nil), -t.x, -t.y)
    }
}

/// Says that the person is at the app (`idle` in Rust) and takes no touch from anyone.
final class TouchWatcher: UIGestureRecognizer {
    init() {
        super.init(target: nil, action: nil)
        cancelsTouchesInView = false
        delaysTouchesEnded = false
    }

    override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent) {
        userActive()
        state = .failed
    }
}

/// The 1-pt invisible view that is first responder while Rust wants the keyboard (see `RustCanvasTextInputView`).
struct KeyCatcher: UIViewRepresentable {
    var active: Bool
    var returnKey: HostReturnKey
    var input: RustCanvasTextModel

    func makeUIView(context: Context) -> RustCanvasTextInputView { RustCanvasTextInputView(model: input) }

    func updateUIView(_ view: RustCanvasTextInputView, context: Context) {
        let type = returnKey.uiKit
        if view.returnKeyType != type {
            view.returnKeyType = type
            if view.isFirstResponder { view.reloadInputViews() }  // the label of the key on a keyboard that is already up
        }
        if active && !view.isFirstResponder {
            DispatchQueue.main.async { _ = view.becomeFirstResponder() }
        } else if !active && view.isFirstResponder {
            DispatchQueue.main.async { _ = view.resignFirstResponder() }
        }
    }
}


struct FieldOverlay: UIViewRepresentable {
    let keys: SendKeyView
    let fields: UIView
    /// The selectable text, above the fields.
    let reader: UIView
    let shiftReturn: () -> Void
    func makeUIView(context: Context) -> SendKeyView {
        keys.addSubview(fields)
        keys.addSubview(reader)
        return keys
    }
    func updateUIView(_ view: SendKeyView, context: Context) { view.send = shiftReturn }
}

private extension HostReturnKey {
    var uiKit: UIReturnKeyType {
        switch self {
        case .return: .default
        case .done: .done
        case .search: .search
        }
    }
}

private extension RustCanvasField {
    init(_ f: HostField) {
        self.init(id: f.id, text: f.text, label: f.label, x: Double(f.x), y: Double(f.y), w: Double(f.w), h: Double(f.h),
                  vx: Double(f.vx), vy: Double(f.vy), vw: Double(f.vw), vh: Double(f.vh),
                  padX: Double(f.padX), padY: Double(f.padY), size: Double(f.size), lineHeight: Double(f.lineH),
                  color: f.color, accent: f.accent, multiline: f.multiline, interactive: f.interactive,
                  autocorrect: f.autocorrect, capitalize: f.capitalize, smartPunctuation: f.smartPunctuation)
    }
}

private extension RustCanvasText {
    init(_ t: HostText) {
        self.init(id: t.id, x: Double(t.x), y: Double(t.y), w: Double(t.w), h: Double(t.h),
                  vx: Double(t.vx), vy: Double(t.vy), vw: Double(t.vw), vh: Double(t.vh),
                  atX: Double(t.atX), atY: Double(t.atY), accent: t.accent,
                  runs: t.runs.map {
                      RustCanvasRun(text: $0.text, x: Double($0.x), y: Double($0.y), w: Double($0.w), h: Double($0.h),
                                    size: Double($0.size), bold: $0.bold, mono: $0.mono, color: $0.color,
                                    line: Int($0.line), join: $0.join)
                  })
    }
}

/// Rust's own threads (`Env::mailbox`) ask for a repaint through this, from whatever thread they run on.
final class Waker: HostWaker, @unchecked Sendable {
    var onWake: () -> Void = {}  // set and called on the main thread only

    func wake() { DispatchQueue.main.async { self.onWake() } }
}

private extension HostEditor {
    init(_ e: RustCanvasEditor) {
        self.init(field: e.field, text: e.text, selStart: UInt32(e.selection.location), selEnd: UInt32(e.selection.location + e.selection.length))
    }
}

private extension RustCanvasEditor {
    init(_ e: HostEditor) {
        self.init(field: e.field, text: e.text, selection: NSRange(location: Int(e.selStart), length: Int(e.selEnd - e.selStart)))
    }
}

private extension Color {
    init(argb: UInt32) {
        self.init(
            .sRGB,
            red: Double((argb >> 16) & 0xFF) / 255,
            green: Double((argb >> 8) & 0xFF) / 255,
            blue: Double(argb & 0xFF) / 255,
            opacity: Double((argb >> 24) & 0xFF) / 255
        )
    }
}
