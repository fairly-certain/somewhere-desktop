// Somewhere for Android (0.2.0): reproducible Gradle build.
// Run ../scripts/build-mobile-deps.sh --android first to vendor app/libs/*.aar.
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

rootProject.name = "SomewhereAndroid"
include(":app")
