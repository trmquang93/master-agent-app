import java.util.Properties

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
    id("org.jetbrains.kotlin.plugin.compose")
    id("com.google.gms.google-services")
}

// The upload key lives outside the repository: -PsigningProps=/path/android-signing.properties (storeFile, storePassword, keyAlias, keyPassword).
val signing = (findProperty("signingProps") as String?)?.let { path ->
    Properties().apply { file(path).inputStream().use { load(it) } }
}

android {
    namespace = "com.quangtran.masteragent"
    compileSdk = 36

    defaultConfig {
        applicationId = "com.quangtran.masteragent"
        // BiometricPrompt and ChaCha20-Poly1305 (the sealed notifications)
        minSdk = 28
        targetSdk = 36
        versionCode = (findProperty("versionCode") as String?)?.toInt() ?: 1
        versionName = "1.3.0"
    }
    signingConfigs {
        if (signing != null) create("upload") {
            storeFile = file(signing.getProperty("storeFile"))
            storePassword = signing.getProperty("storePassword")
            keyAlias = signing.getProperty("keyAlias")
            keyPassword = signing.getProperty("keyPassword")
        }
    }
    buildTypes {
        debug { ndk { abiFilters += "arm64-v8a" } }
        release {
            signingConfig = signingConfigs.findByName("upload")
            ndk { abiFilters += listOf("arm64-v8a", "armeabi-v7a", "x86_64") }
        }
    }
    buildFeatures { compose = true }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_21
        targetCompatibility = JavaVersion.VERSION_21
    }
    // the same font files Rust measures with (src/lib.rs `fonts`)
    sourceSets["main"].assets.srcDir("../../assets")
}

// Cargo is incremental, so this is cheap when the Rust code did not change.
val buildRust by tasks.registering(Exec::class) {
    val release = gradle.startParameter.taskNames.any { it.contains("release", ignoreCase = true) || it.contains("bundle", ignoreCase = true) }
    workingDir(rootDir.parentFile)
    commandLine("./build-android.sh", if (release) "release" else "dev")
}
tasks.matching { it.name == "preBuild" }.configureEach { dependsOn(buildRust) }

dependencies {
    implementation(project(":rustcanvas-plugin-kit"))
    implementation(project(":rustcanvas-push"))
    implementation(project(":rustcanvas-qr"))
    implementation(project(":rustcanvas-secure"))
    implementation(project(":rustcanvas-biometric"))
    implementation(platform("androidx.compose:compose-bom:2026.02.01"))
    implementation("androidx.compose.material3:material3")
    implementation("androidx.compose.foundation:foundation")
    implementation("androidx.activity:activity-compose:1.12.4")
    // a library brings Fragment 1.1, too old for the result APIs (release lint fails)
    implementation("androidx.fragment:fragment:1.8.9")
    implementation("com.google.firebase:firebase-messaging:25.0.1")
    // coarse product analytics (AnalyticsPlugin.kt)
    implementation(platform("com.google.firebase:firebase-bom:34.6.0"))
    implementation("com.google.firebase:firebase-analytics")
    // the store's own rating prompt (ReviewPlugin.kt)
    implementation("com.google.android.play:review:2.0.2")
    // Google Play Billing: the Remote Access subscription (RemotePlugin.kt)
    implementation("com.android.billingclient:billing:9.2.1")
    implementation("com.squareup.okhttp3:okhttp:4.12.0")
    // UniFFI-generated Kotlin talks to the Rust .so through JNA (5.17: 16 KB pages).
    implementation("net.java.dev.jna:jna:5.17.0@aar")
    testImplementation("junit:junit:4.13.2")
    testImplementation("org.json:json:20240303")
}
