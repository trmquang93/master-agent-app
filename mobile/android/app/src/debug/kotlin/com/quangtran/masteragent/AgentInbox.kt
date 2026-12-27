package com.quangtran.masteragent

import android.os.FileObserver
import android.os.Handler
import android.os.Looper
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import uniffi.ma_mobile.UiApp
import java.io.File

/** Debug builds: runs what is dropped into the data folder (RustCanvas "Run on a device"). */
@Composable
fun AgentInbox(app: UiApp, dataDir: String, changed: () -> Unit) {
    DisposableEffect(Unit) {
        val main = Handler(Looper.getMainLooper())
        val pump = Runnable { if (app.agentPump()) changed() }
        @Suppress("DEPRECATION")
        val watcher = object : FileObserver(File(dataDir).path, CLOSE_WRITE or MOVED_TO) {
            override fun onEvent(event: Int, path: String?) {
                if (path == "agent-in.txt") main.post(pump)
            }
        }
        watcher.startWatching()
        main.post(pump)
        onDispose { watcher.stopWatching() }
    }
}
