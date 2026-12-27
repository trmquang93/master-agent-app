package com.quangtran.masteragent

import androidx.compose.runtime.Composable
import uniffi.ma_mobile.UiApp

/** Release builds take no commands from anywhere. */
@Composable
@Suppress("UNUSED_PARAMETER")
fun AgentInbox(app: UiApp, dataDir: String, changed: () -> Unit) = Unit
