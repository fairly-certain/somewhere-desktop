plugins {
    id("com.android.application")
}

// G5 (ADR-006): versionName is strict semver; versionCode is a positive, monotonic integer
// from BUILD_NUMBER (CI) or `git rev-list --count HEAD` (local). The SHA goes in BuildConfig.
fun gitOutput(vararg args: String): String? =
    runCatching {
        providers.exec {
            commandLine("git", *args)
            isIgnoreExitValue = true
        }.standardOutput.asText.get().trim()
    }.getOrNull()?.takeIf { it.isNotEmpty() }

val swVersionName = "0.2.0"
val swVersionCode: Int =
    (System.getenv("BUILD_NUMBER") ?: gitOutput("rev-list", "--count", "HEAD") ?: "1").toInt()
val swBuildSha: String = gitOutput("rev-parse", "--short", "HEAD") ?: "dev"

require(swVersionName.matches(Regex("""\d+\.\d+\.\d+"""))) { "versionName must be MAJOR.MINOR.PATCH" }
require(swVersionCode >= 1) { "versionCode must be a positive integer" }

android {
    namespace = "dev.fairlycertain.somewhere"
    compileSdk = 35

    defaultConfig {
        applicationId = "dev.fairlycertain.somewhere"
        // plugged-in-android-surface targets API 30+ (AMediaCodec async + ADPF hints).
        minSdk = 30
        targetSdk = 35
        versionCode = swVersionCode
        versionName = swVersionName
        buildConfigField("String", "SW_BUILD_SHA", "\"$swBuildSha\"")
        ndk {
            abiFilters += listOf("arm64-v8a")
        }
    }

    buildFeatures {
        buildConfig = true
    }

    buildTypes {
        release {
            isMinifyEnabled = false
        }
    }

    // Keep JNI libraries uncompressed and page-aligned in the APK so the loader maps
    // libplugged_in_ffi.so / libsw_client_core.so straight from it (16 KB page-size devices).
    packaging {
        jniLibs {
            useLegacyPackaging = false
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
}

dependencies {
    // plugged-in-android-surface.aar: PluggedInSurfaceView + libplugged_in_ffi.so (plugged-in pin).
    // somewhere-app-ffi.aar: sw-client-core UniFFI bindings + libsw_client_core.so (somewhere pin).
    implementation(fileTree(mapOf("dir" to "libs", "include" to listOf("*.aar"))))
}
