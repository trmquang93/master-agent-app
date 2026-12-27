package com.quangtran.masteragent

import android.app.Activity
import android.app.AlertDialog
import android.appwidget.AppWidgetManager
import android.content.Intent
import android.os.Bundle

/** Which Mac a widget is for, asked only when there is more than one. */
class WidgetSetupActivity : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val id = intent.getIntExtra(AppWidgetManager.EXTRA_APPWIDGET_ID, AppWidgetManager.INVALID_APPWIDGET_ID)
        if (id == AppWidgetManager.INVALID_APPWIDGET_ID) return finish()
        val done = { result: Int ->
            setResult(result, Intent().putExtra(AppWidgetManager.EXTRA_APPWIDGET_ID, id))
            if (result == RESULT_OK) MacWidget.redraw(this)
            finish()
        }
        val macs = MacWidget.macs(this).orEmpty()
        if (macs.size < 2) return done(RESULT_OK)
        AlertDialog.Builder(this)
            .setTitle("Which Mac?")
            .setItems(macs.map { it.name }.toTypedArray()) { _, i ->
                MacWidget.choices(this).edit().putString(id.toString(), macs[i].id).apply()
                done(RESULT_OK)
            }
            .setOnCancelListener { done(RESULT_CANCELED) }
            .show()
    }
}
