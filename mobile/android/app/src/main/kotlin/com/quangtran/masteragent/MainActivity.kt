// The RustCanvas host view (rustcanvas hosts/android/MainActivity.kt), without its debug aids.
package com.quangtran.masteragent

import android.net.Uri
import android.app.Activity
import android.content.Context
import android.graphics.BitmapFactory
import android.graphics.Typeface
import android.content.pm.ActivityInfo
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.ViewConfiguration
import android.view.WindowManager
import android.view.inputmethod.EditorInfo
import androidx.activity.ComponentActivity
import androidx.activity.compose.BackHandler
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.size
import androidx.compose.ui.semantics.*
import androidx.compose.ui.state.ToggleableState
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.displayCutout
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.systemBars
import androidx.compose.foundation.layout.union
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.BlendMode
import androidx.compose.ui.graphics.BlurEffect
import androidx.compose.ui.graphics.ColorFilter
import androidx.compose.ui.graphics.ColorMatrix
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.TileMode
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.clipPath
import androidx.compose.ui.graphics.layer.GraphicsLayer
import androidx.compose.ui.graphics.layer.drawLayer
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.geometry.RoundRect
import androidx.compose.ui.platform.LocalGraphicsContext
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.drawscope.withTransform
import androidx.compose.ui.graphics.drawscope.DrawScope
import androidx.compose.ui.graphics.drawscope.drawIntoCanvas
import androidx.compose.ui.graphics.nativeCanvas
import androidx.compose.ui.input.pointer.PointerEventType
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalLayoutDirection
import android.view.accessibility.AccessibilityManager
import androidx.compose.ui.platform.LocalView
import androidx.core.view.WindowCompat
import kotlin.math.roundToInt
import io.github.trmquang93.rustcanvas.plugin.RustCanvasEditor
import io.github.trmquang93.rustcanvas.plugin.RustCanvasPluginHost
import io.github.trmquang93.rustcanvas.plugin.RustCanvasSlot
import io.github.trmquang93.rustcanvas.plugin.RustCanvasTextInput
import uniffi.ma_mobile.A11yLive
import uniffi.ma_mobile.A11yRole
import uniffi.ma_mobile.HostEditor
import uniffi.ma_mobile.HostKey
import uniffi.ma_mobile.HostReturnKey
import uniffi.ma_mobile.HostWaker
import uniffi.ma_mobile.UiApp
import uniffi.ma_mobile.DrawCmd
import uniffi.ma_mobile.Insets
import uniffi.ma_mobile.PointerPhase
import uniffi.ma_mobile.TextAlign
import uniffi.ma_mobile.userActive

class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        // Rust lays out against the insets and the keyboard height it is given: the system must not pan the window as well.
        window.setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_ADJUST_NOTHING)
        // phones are portrait, as on the iPhone; a tablet turns
        if (resources.configuration.smallestScreenWidthDp < 600) requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_PORTRAIT
        setContent { RustView(filesDir.absolutePath) }
    }

    override fun onRequestPermissionsResult(requestCode: Int, permissions: Array<String>, grantResults: IntArray) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults)
        PhotosPlugin.onPermissionResult(requestCode, grantResults)
        SttPlugin.onPermissionResult(requestCode, grantResults)
    }

    // Every touch, key and wheel step says that the person is at the app (`idle` in Rust). Not `onUserInteraction`: Android also
    // calls that on the way out of the app.
    override fun dispatchTouchEvent(ev: MotionEvent): Boolean {
        if (ev.actionMasked == MotionEvent.ACTION_DOWN) userActive()
        return super.dispatchTouchEvent(ev)
    }

    override fun dispatchKeyEvent(event: KeyEvent): Boolean {
        userActive()
        return super.dispatchKeyEvent(event)
    }

    override fun dispatchGenericMotionEvent(ev: MotionEvent): Boolean {
        if (ev.actionMasked == MotionEvent.ACTION_SCROLL) userActive()
        return super.dispatchGenericMotionEvent(ev)
    }
}

/**
 * The only view in the app. It reports its size, forwards touches to the Rust `UiApp`,
 * and paints the draw commands Rust returns. No layout, rules or state live here.
 * Rust works in dp, so every coordinate is divided / multiplied by the screen density.
 */
@Composable
fun RustView(dataDir: String) {
    val app = remember { UiApp(dataDir) }
    // Runs plugin calls (haptics, clipboard, ...) on the native side; see RustCanvasPlugins.kt (generated). Before the first scene().
    val context = LocalContext.current
    val plugins = remember { RustCanvasPluginHost(context as Activity, rustCanvasApp(app), rustCanvasPlugins) }
    // Rust's bundled PNG icons, decoded once, plus the images the app made at run time (`Cx::put_image`).
    val images = remember {
        HashMap(app.images().associate { it.name to BitmapFactory.decodeByteArray(it.png, 0, it.png.size).asImageBitmap() })
    }
    // The `imagesRev` the run-time images were last read at.
    val imagesRev = remember { uintArrayOf(0u) }
    // The project's font (assets/fonts), shared with Rust so it measures what is drawn here.
    val fonts = remember { loadFonts(context, app) }
    // One paint for all text: allocating one per text command per frame is what made frames slow.
    val textPaint = remember { android.graphics.Paint(android.graphics.Paint.ANTI_ALIAS_FLAG) }
    // The native widgets of this frame (the `Native` entries at the end of `scene()`): reused, so a frame allocates nothing for them.
    val natives = remember { ArrayList<RustCanvasSlot>() }
    // One GPU layer per `DrawCmd.Backdrop` of a frame: the commands under it are replayed into it and blurred by RenderEffect.
    val graphicsContext = LocalGraphicsContext.current
    val glass = remember { ArrayList<GraphicsLayer>() }
    DisposableEffect(Unit) { onDispose { glass.forEach { graphicsContext.releaseGraphicsLayer(it) }; glass.clear() } }
    // The size and insets Rust was last told (not state: only the draw pass reads it).
    val lastLayout = remember { object { var value = FloatArray(0) } }
    // Bumped when Rust says the scene changed, so the canvas repaints.
    var frame by remember { mutableIntStateOf(0) }
    val density = LocalDensity.current
    // The system insets WITHOUT the keyboard (`Ui::bar_inset` keeps a tab bar behind it); the keyboard goes to Rust separately.
    val insets = WindowInsets.systemBars.union(WindowInsets.displayCutout)
    val ime = WindowInsets.ime
    val layoutDir = LocalLayoutDirection.current

    val d = density.density
    // Rust rounds its touch slop up to whole device pixels with this (runs at start and when it changes).
    remember(d) { app.setDensity(d) }
    // dp scrolled per mouse-wheel / trackpad notch (Compose reports those deltas in notches).
    val wheelDp = remember(d) {
        (if (Build.VERSION.SDK_INT >= 26) ViewConfiguration.get(context).scaledVerticalScrollFactor else 64f * d) / d
    }

    // True while a Rust text field has focus: the keyboard is up.
    var keyboard by remember { mutableStateOf(false) }
    // The key where Return is on that keyboard (`App::return_key`).
    var returnKey by remember { mutableStateOf(HostReturnKey.RETURN) }

    // The view the keyboard types into, and the `editorRev` it was last given.
    val input = remember { arrayOfNulls<RustCanvasTextInput>(1) }
    val editorRev = remember { uintArrayOf(0u) }

    // True while the Rust app can go back: the system back press is then Rust's `back`, not "leave".
    var canGoBack by remember { mutableStateOf(false) }
    BackHandler(enabled = canGoBack) { if (app.back()) frame++ }

    // True when Rust picked the dark theme (read in composition, so it only recomposes on change).
    var dark by remember { mutableStateOf(false) }

    // Plugin events arrived: repaint. A deep link the activity was opened with is the lifecycle plugin's `Url`.
    DisposableEffect(Unit) {
        plugins.onWake = { frame++ }
        // Something from one of Rust's own threads (`Env::mailbox`), on that thread.
        val main = Handler(Looper.getMainLooper())
        app.setWaker(object : HostWaker { override fun wake() { main.post { frame++ } } })
        plugins.mountNative()  // the real views of native widgets, above the canvas
        // the widget's link comes only from the widget's own screen (WidgetActivity): any app may name one in an intent to this one
        (context as Activity).intent?.data?.takeIf { it.host != "widget" }?.let { plugins.deepLink(it) }
        val tapped: (Uri) -> Unit = { plugins.deepLink(it) }
        WidgetTap.listen(tapped)
        onDispose { WidgetTap.stop(tapped); plugins.stop() }
    }

    // Set while the loop below has another frame coming; a draw made at rest asks Rust again (see the Canvas).
    val ticking = remember { booleanArrayOf(false) }

    // While Rust animates, ask for a frame, repaint, and ask again; it stops by itself.
    // `frame` is read inside snapshotFlow, not in composition: a new frame only repaints the canvas
    // instead of recomposing the whole view and restarting an effect every frame.
    LaunchedEffect(Unit) {
        snapshotFlow { frame }.collect {
            val status = app.status() // one JNA call: each one costs ~0.5 ms on a low-end phone
            // Before the keyboard comes up, so it starts with the field's text.
            if (status.editorRev != editorRev[0]) input[0]?.let {
                editorRev[0] = status.editorRev
                it.adopt(app.editor()?.toKit())
            }
            if (status.keyboard != keyboard) keyboard = status.keyboard
            if (status.returnKey != returnKey) returnKey = status.returnKey
            if (status.dark != dark) dark = status.dark
            if (status.back != canGoBack) canGoBack = status.back
            if (status.imagesRev != imagesRev[0]) {
                for (asset in app.imagesChanged(imagesRev[0])) {
                    if (asset.png.isEmpty()) images.remove(asset.name)
                    else BitmapFactory.decodeByteArray(asset.png, 0, asset.png.size)?.let { images[asset.name] = it.asImageBitmap() }
                }
                imagesRev[0] = status.imagesRev
                frame++
            }
            plugins.pump(status.calls) // zero on idle frames: no extra call into Rust
            ticking[0] = status.animating
            if (status.animating) {
                withFrameNanos { }
                frame++
            }
        }
    }

    // Debug builds only (src/debug): commands an agent drops into the data folder. Release builds have none of it.
    AgentInbox(app, dataDir) { frame++ }

    // Match the system bar icons to the theme Rust picked.
    val view = LocalView.current
    SideEffect {
        val controls = WindowCompat.getInsetsController((view.context as Activity).window, view)
        controls.isAppearanceLightStatusBars = !dark
        controls.isAppearanceLightNavigationBars = !dark
    }
    Box(Modifier.fillMaxSize()) {
    // Hidden view that owns the keyboard: Rust decides when it is needed.
    AndroidView(
        modifier = Modifier.size(1.dp),
        factory = { ctx ->
            RustCanvasTextInput(ctx).also {
                it.onEdit = { e ->
                    if (app.editText(HostEditor(e.field, e.text, e.selStart.toUInt(), e.selEnd.toUInt()))) frame++
                    app.editor()?.toKit()
                }
                it.onBackspace = {
                    if (app.key(HostKey.BACKSPACE)) frame++
                    app.editor()?.toKit()
                }
                it.onEnter = { if (app.key(HostKey.ENTER)) frame++ }
                input[0] = it
            }
        },
        update = {
            it.setReturnAction(when (returnKey) {
                HostReturnKey.RETURN -> EditorInfo.IME_ACTION_UNSPECIFIED
                HostReturnKey.DONE -> EditorInfo.IME_ACTION_DONE
                HostReturnKey.SEARCH -> EditorInfo.IME_ACTION_SEARCH
            })
            it.setActive(keyboard)
        },
    )
    Canvas(
        Modifier
            .fillMaxSize()
            .pointerInput(Unit) {
                awaitPointerEventScope {
                    while (true) {
                        val event = awaitPointerEvent()
                        val change = event.changes.first()
                        if (event.type == PointerEventType.Scroll) {
                            val s = change.scrollDelta
                            if (app.wheel(change.position.x / d, change.position.y / d, s.x * wheelDp, s.y * wheelDp)) frame++
                            change.consume()
                            continue
                        }
                        // Every finger goes to Rust with its pointer id; Rust decides what they mean (tap, scroll, pinch).
                        for (c in event.changes) {
                            val phase = when {
                                c.pressed && !c.previousPressed -> PointerPhase.DOWN
                                c.pressed && (event.changes.size == 1 || c.position != c.previousPosition) -> PointerPhase.MOVE
                                !c.pressed && c.previousPressed -> PointerPhase.UP
                                else -> continue
                            }
                            val id = (c.id.value and 0x7fffffff).toUInt()
                            // Every sample the panel took since the last event, so a fast stroke stays a curve.
                            if (phase == PointerPhase.MOVE) for (h in c.historical) {
                                if (app.touch(id, phase, h.position.x / d, h.position.y / d)) frame++
                            }
                            if (app.touch(id, phase, c.position.x / d, c.position.y / d)) frame++
                            c.consume()
                        }
                    }
                }
            }
    ) {
        frame // read so Compose repaints when it changes
        // Rust only needs to hear about a change, not every frame (each call costs ~1 ms on a low-end phone).
        val w = size.width / d
        val h = size.height / d
        val top = insets.getTop(density) / d
        val left = insets.getLeft(density, layoutDir) / d
        val bottom = insets.getBottom(density) / d
        val right = insets.getRight(density, layoutDir) / d
        val keyboardHeight = ime.getBottom(density) / d  // from the screen bottom, like iOS's keyboard frame
        val layout = floatArrayOf(w, h, top, left, bottom, right, keyboardHeight)
        if (!layout.contentEquals(lastLayout.value)) {
            lastLayout.value = layout
            app.setKeyboardHeight(keyboardHeight)
            app.resize(w, h, Insets(top = top, left = left, bottom = bottom, right = right))
        }
        natives.clear()
        val cmds = app.scene()
        var backdrops = 0
        for ((i, cmd) in cmds.withIndex()) {
            if (cmd is DrawCmd.Backdrop) {
                if (glass.size <= backdrops) glass.add(graphicsContext.createGraphicsLayer())
                drawBackdrop(cmd, cmds, i, d, images, textPaint, fonts, glass[backdrops++])
            } else draw(cmd, d, images, textPaint, fonts, natives)
        }
        plugins.place(natives, d)  // the views move with this very frame
        // `view()` declares its animation (`animate_until`) only while it is drawn, after the change that caused this draw
        // was already asked about. While at rest, ask again once the draw is done: tied to the draw itself, not to a count
        // of frames, so a slow first paint or a stalled main thread cannot slip in between.
        if (!ticking[0]) view.post {
            val status = app.status()
            plugins.pump(status.calls)
            if (status.animating || status.imagesRev != imagesRev[0]) frame++
        }
    }
    // TalkBack: Rust's accessibility nodes as invisible semantic boxes over the canvas (Rust works in dp).
    // `--ez rustCanvasA11y true` forces it for screenshots and dumps (debug aid).
    val touchExploration = (context.getSystemService(Context.ACCESSIBILITY_SERVICE) as AccessibilityManager).isTouchExplorationEnabled ||
        (context as Activity).intent.getBooleanExtra("rustCanvasA11y", false)
    if (touchExploration) {
        for (n in remember(frame) { app.accessibility() }) {
            Box(Modifier.offset(n.x.dp, n.y.dp).size(n.w.dp, n.h.dp).semantics(mergeDescendants = true) {
                contentDescription = n.label  // a paragraph is one node: the whole text
                n.live?.let { liveRegion = if (it == A11yLive.ASSERTIVE) LiveRegionMode.Assertive else LiveRegionMode.Polite }
                n.value?.let { stateDescription = it }
                n.checked?.let { toggleableState = if (it) ToggleableState.On else ToggleableState.Off }
                n.selected?.let { selected = it }
                if (n.role == A11yRole.SWITCH) role = Role.Switch
                else if (n.role == A11yRole.CHECKBOX) role = Role.Checkbox
                else if (n.role == A11yRole.BUTTON || n.role == A11yRole.TEXT_FIELD) role = Role.Button
                if (!n.enabled) disabled()
                n.action?.let { id -> if (n.enabled) onClick { app.perform(id); frame++; true } }
                n.id?.let { id -> if (n.role == A11yRole.SCROLL_AREA) scrollBy { _, y -> app.runCommand("scroll $id by ${y / d}"); frame++; true } }
            })
        }
    }
    }
}

private fun HostEditor.toKit() = RustCanvasEditor(field, text, selStart.toInt(), selEnd.toInt())

/** The faces to paint with: the project's (the same ones Rust measures with) or the system's. */
class HostFonts(val regular: Typeface, val bold: Typeface, val mono: Typeface, val monoBold: Typeface)

/**
 * Loads the font files in `assets/fonts` (a file named `*Mono*` is the code font, a file named `*Bold*` the bold face
 * of its kind, one file serves for both: the rules in `rustcanvas/src/text.rs`), hands their bytes to Rust and returns
 * the faces to paint with. Where there is no font or Rust cannot read it: the system face, measured approximately.
 */
fun loadFonts(context: Context, app: UiApp): HostFonts {
    val files = (context.assets.list("fonts") ?: emptyArray()).filter { it.endsWith(".ttf", true) || it.endsWith(".otf", true) }.sorted()
    fun load(family: List<String>, set: (ByteArray, ByteArray?) -> Boolean): Pair<Typeface, Typeface>? = try {
        val boldFile = family.firstOrNull { it.contains("bold", true) }
        val regularFile = family.firstOrNull { !it.contains("bold", true) } ?: family.firstOrNull()
        fun bytes(name: String) = context.assets.open("fonts/$name").use { it.readBytes() }
        if (regularFile == null || !set(bytes(regularFile), boldFile?.let { bytes(it) })) null else {
            val regular = Typeface.createFromAsset(context.assets, "fonts/$regularFile")
            regular to (boldFile?.let { Typeface.createFromAsset(context.assets, "fonts/$it") } ?: regular)
        }
    } catch (e: Exception) {
        null
    }
    val (mono, text) = files.partition { it.contains("mono", true) }
    val t = load(text) { r, b -> app.setFonts(r, b) } ?: (Typeface.DEFAULT to Typeface.DEFAULT_BOLD)
    val m = load(mono) { r, b -> app.setMonoFonts(r, b) } ?: (Typeface.MONOSPACE to Typeface.create(Typeface.MONOSPACE, Typeface.BOLD))
    return HostFonts(t.first, t.second, m.first, m.second)
}

private fun DrawScope.draw(cmd: DrawCmd, d: Float, images: Map<String, ImageBitmap>, paint: android.graphics.Paint, fonts: HostFonts, natives: MutableList<RustCanvasSlot>) {
    when (cmd) {
        // A real view, placed by `plugins.place`; the placeholder was drawn by the commands before it.
        is DrawCmd.Native -> natives.add(RustCanvasSlot(cmd.id, cmd.ns, cmd.kind, cmd.x, cmd.y, cmd.w, cmd.h, cmd.vx, cmd.vy, cmd.vw, cmd.vh, cmd.radius, cmd.alpha, cmd.live, cmd.interactive))
        is DrawCmd.PushClip -> drawIntoCanvas { canvas ->
            canvas.save()
            canvas.clipRect(cmd.x * d, cmd.y * d, (cmd.x + cmd.w) * d, (cmd.y + cmd.h) * d)
        }
        is DrawCmd.PopClip -> drawIntoCanvas { it.restore() }
        is DrawCmd.Backdrop -> {}  // drawn by `drawBackdrop` (it needs the commands before it)
        is DrawCmd.RoundRect -> drawRoundRect(
            color = Color(cmd.color.toLong() and 0xFFFFFFFFL),
            topLeft = Offset(cmd.x * d, cmd.y * d),
            size = Size(cmd.w * d, cmd.h * d),
            cornerRadius = CornerRadius(cmd.radius * d),
        )
        is DrawCmd.Image -> images[cmd.name]?.let { image ->
            // Template image: only its alpha is used, painted with the tint.
            withTransform({
                translate(cmd.x * d, cmd.y * d)
                scale(cmd.w * d / image.width, cmd.h * d / image.height, pivot = Offset.Zero)
            }) {
                drawImage(
                    image,
                    colorFilter = ColorFilter.tint(Color(cmd.tint.toLong() and 0xFFFFFFFFL)),
                    filterQuality = FilterQuality.High,
                )
            }
        }
        is DrawCmd.Sprite -> images[cmd.name]?.let { image ->
            // Own colors: crop (src, pixels), scale into the box, flip around its center, rotate around the pivot, tint.
            val src = cmd.src
            val sx = src?.get(0)?.roundToInt() ?: 0
            val sy = src?.get(1)?.roundToInt() ?: 0
            val sw = src?.get(2)?.roundToInt() ?: image.width
            val sh = src?.get(3)?.roundToInt() ?: image.height
            if (sw <= 0 || sh <= 0 || cmd.w <= 0f || cmd.h <= 0f) return@let
            withTransform({
                rotate(Math.toDegrees(cmd.rot.toDouble()).toFloat(), pivot = Offset((cmd.x + cmd.px * cmd.w) * d, (cmd.y + cmd.py * cmd.h) * d))
                scale(if (cmd.flipX) -1f else 1f, if (cmd.flipY) -1f else 1f, pivot = Offset((cmd.x + cmd.w / 2) * d, (cmd.y + cmd.h / 2) * d))
                translate(cmd.x * d, cmd.y * d)
                scale(cmd.w * d / sw, cmd.h * d / sh, pivot = Offset.Zero)
            }) {
                drawImage(
                    image,
                    srcOffset = IntOffset(sx, sy),
                    srcSize = IntSize(sw, sh),
                    dstOffset = IntOffset.Zero,
                    dstSize = IntSize(sw, sh),
                    colorFilter = if (cmd.tint == 0xFFFFFFFFu) null else ColorFilter.tint(Color(cmd.tint.toLong() and 0xFFFFFFFFL), BlendMode.Modulate),
                    filterQuality = FilterQuality.High,
                )
            }
        }
        is DrawCmd.Line -> drawLine(
            color = Color(cmd.color.toLong() and 0xFFFFFFFFL),
            start = Offset(cmd.x1 * d, cmd.y1 * d),
            end = Offset(cmd.x2 * d, cmd.y2 * d),
            strokeWidth = cmd.width * d,
            cap = StrokeCap.Round,
        )
        is DrawCmd.Path -> {
            val path = Path()
            for (i in 0 until cmd.points.size - 1 step 2) {
                val x = cmd.points[i] * d
                val y = cmd.points[i + 1] * d
                if (i == 0) path.moveTo(x, y) else path.lineTo(x, y)
            }
            if (cmd.closed) path.close()
            if (cmd.fill shr 24 != 0u) drawPath(path, Color(cmd.fill.toLong() and 0xFFFFFFFFL))
            if (cmd.stroke shr 24 != 0u && cmd.width > 0f) {
                drawPath(path, Color(cmd.stroke.toLong() and 0xFFFFFFFFL), style = Stroke(cmd.width * d, cap = StrokeCap.Round, join = StrokeJoin.Round))
            }
        }
        is DrawCmd.Text -> drawIntoCanvas { canvas ->
            // Code (`Ui::code`) is text that starts with U+FDD0, a noncharacter no real text holds.
            val code = cmd.text.startsWith('\uFDD0')
            paint.apply {
                color = cmd.color.toInt()
                textSize = cmd.size * d
                textAlign = when (cmd.align) {
                    TextAlign.CENTER -> android.graphics.Paint.Align.CENTER
                    TextAlign.LEFT -> android.graphics.Paint.Align.LEFT
                    TextAlign.RIGHT -> android.graphics.Paint.Align.RIGHT
                }
                typeface = if (code) (if (cmd.bold) fonts.monoBold else fonts.mono)
                    else if (cmd.bold) fonts.bold else fonts.regular
            }
            // Center the glyphs vertically in the box.
            val baseline = (cmd.y + cmd.h / 2) * d - (paint.ascent() + paint.descent()) / 2
            val anchorX = when (cmd.align) {
                TextAlign.CENTER -> cmd.x + cmd.w / 2
                TextAlign.LEFT -> cmd.x
                TextAlign.RIGHT -> cmd.x + cmd.w
            }
            canvas.nativeCanvas.drawText(if (code) cmd.text.substring(1) else cmd.text, anchorX * d, baseline, paint)
        }
    }
}

/** The box (px) a command can paint into, generously for rotated sprites; null for clips and native slots. */
private fun bounds(cmd: DrawCmd, d: Float): Rect? = when (cmd) {
    is DrawCmd.RoundRect -> Rect(cmd.x * d, cmd.y * d, (cmd.x + cmd.w) * d, (cmd.y + cmd.h) * d)
    is DrawCmd.Text -> Rect(cmd.x * d, cmd.y * d, (cmd.x + cmd.w) * d, (cmd.y + cmd.h) * d)
    is DrawCmd.Image -> Rect(cmd.x * d, cmd.y * d, (cmd.x + cmd.w) * d, (cmd.y + cmd.h) * d)
    is DrawCmd.Sprite -> { val m = maxOf(cmd.w, cmd.h); Rect((cmd.x - m) * d, (cmd.y - m) * d, (cmd.x + cmd.w + m) * d, (cmd.y + cmd.h + m) * d) }
    is DrawCmd.Line -> { val r = cmd.width / 2; Rect((minOf(cmd.x1, cmd.x2) - r) * d, (minOf(cmd.y1, cmd.y2) - r) * d, (maxOf(cmd.x1, cmd.x2) + r) * d, (maxOf(cmd.y1, cmd.y2) + r) * d) }
    is DrawCmd.Path -> {
        val r = cmd.width / 2
        val xs = cmd.points.filterIndexed { i, _ -> i % 2 == 0 }
        val ys = cmd.points.filterIndexed { i, _ -> i % 2 == 1 }
        if (ys.isEmpty()) null else Rect((xs.min() - r) * d, (ys.min() - r) * d, (xs.max() + r) * d, (ys.max() + r) * d)
    }
    is DrawCmd.Backdrop -> Rect(cmd.x * d, cmd.y * d, (cmd.x + cmd.w) * d, (cmd.y + cmd.h) * d)
    else -> null
}

/**
 * `DrawCmd.Backdrop`: a frosted-glass surface. The commands before it that reach into the (grown) rect are replayed
 * into a GPU layer with a Gaussian `RenderEffect` (API 31+), the layer is drawn through the rounded rect, then the tint and the rim.
 * Below API 31 the fallback colour is painted instead. Same look as the iOS host (`ContentView.drawBackdrop`).
 */
private fun DrawScope.drawBackdrop(cmd: DrawCmd.Backdrop, cmds: List<DrawCmd>, upTo: Int, d: Float, images: Map<String, ImageBitmap>, paint: android.graphics.Paint, fonts: HostFonts, layer: GraphicsLayer) {
    fun argb(v: UInt) = Color(v.toLong() and 0xFFFFFFFFL)
    val rect = Rect(cmd.x * d, cmd.y * d, (cmd.x + cmd.w) * d, (cmd.y + cmd.h) * d)
    val shape = Path().apply { addRoundRect(RoundRect(rect, CornerRadius(cmd.radius * d))) }
    if (Build.VERSION.SDK_INT < 31 || cmd.blur <= 0f) {
        drawPath(shape, argb(cmd.fallback))
    } else {
        val sigma = cmd.blur * d
        val area = rect.inflate(sigma * 3)
        layer.renderEffect = BlurEffect(sigma, sigma, TileMode.Clamp)
        layer.colorFilter = ColorFilter.colorMatrix(ColorMatrix().apply { setToSaturation(1.5f) })
        val unused = ArrayList<RustCanvasSlot>()
        layer.record(size = IntSize(size.width.toInt(), size.height.toInt())) {
            // Clips are replayed (they must stay balanced); only paints that reach the area are redrawn.
            for (i in 0 until upTo) {
                val c = cmds[i]
                if (c is DrawCmd.PushClip || c is DrawCmd.PopClip) { draw(c, d, images, paint, fonts, unused); continue }
                val b = bounds(c, d) ?: continue
                if (c is DrawCmd.Backdrop || !b.overlaps(area)) continue
                draw(c, d, images, paint, fonts, unused)
            }
        }
        clipPath(shape) { drawLayer(layer) }
        drawPath(shape, argb(cmd.tint))
    }
    if (cmd.edge shr 24 != 0u) {
        val inner = Path().apply { addRoundRect(RoundRect(rect.deflate(0.5f * d), CornerRadius(maxOf(cmd.radius - 0.5f, 0f) * d))) }
        drawPath(inner, argb(cmd.edge), style = Stroke(width = d))
    }
}
