pluginManagement {
    repositories {
        google()
        mavenCentral()
        gradlePluginPortal()
    }
}
dependencyResolutionManagement {
    repositoriesMode.set(RepositoriesMode.FAIL_ON_PROJECT_REPOS)
    repositories {
        google()
        mavenCentral()
    }
}
rootProject.name = "MasterAgent"
include(":app")
// the Kotlin halves of RustCanvas and of its plugins, from the checkout setup.sh linked
mapOf(
    "rustcanvas-plugin-kit" to "hosts/android/rustcanvas-plugin-kit",
    "rustcanvas-push" to "plugins/push/android",
    "rustcanvas-qr" to "plugins/qr/android",
    "rustcanvas-secure" to "plugins/secure/android",
    "rustcanvas-biometric" to "plugins/biometric/android",
).forEach { (name, path) ->
    include(":$name")
    project(":$name").projectDir = file("../vendor/rustcanvas/$path")
}
