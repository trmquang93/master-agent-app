package com.quangtran.masteragent

import android.app.Application
import uniffi.ma_mobile.setHost

class MasterAgentApp : Application() {
    override fun onCreate() {
        super.onCreate()
        // before the first view makes the Rust app, which asks it things at once
        setHost(PhoneHost(applicationContext))
    }
}
