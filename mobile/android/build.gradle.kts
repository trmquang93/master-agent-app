plugins {
    id("com.android.application") version "8.13.2" apply false
    id("com.android.library") version "8.13.2" apply false
    id("org.jetbrains.kotlin.android") version "2.3.21" apply false
    id("org.jetbrains.kotlin.plugin.compose") version "2.3.21" apply false
    id("com.google.gms.google-services") version "4.4.4" apply false
}

// the plugins name the kit by its published coordinates: here it is the module
subprojects {
    configurations.configureEach {
        resolutionStrategy.dependencySubstitution {
            substitute(module("com.github.trmquang93:RustCanvasPluginKit-Android")).using(project(":rustcanvas-plugin-kit"))
        }
    }
}
