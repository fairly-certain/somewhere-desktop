plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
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

    // Local installs sign release builds with SW_ANDROID_KEYSTORE (+ _PASSWORD, _ALIAS,
    // _KEY_PASSWORD) when set, else with the Android debug keystore.
    signingConfigs {
        create("local") {
            val keystore = System.getenv("SW_ANDROID_KEYSTORE")
            if (keystore != null) {
                storeFile = file(keystore)
                storePassword = System.getenv("SW_ANDROID_KEYSTORE_PASSWORD")
                keyAlias = System.getenv("SW_ANDROID_KEY_ALIAS")
                keyPassword = System.getenv("SW_ANDROID_KEY_PASSWORD")
            } else {
                storeFile = file("${System.getProperty("user.home")}/.android/debug.keystore")
                storePassword = "android"
                keyAlias = "androiddebugkey"
                keyPassword = "android"
            }
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = false
            signingConfig = signingConfigs.getByName("local")
        }
    }

    // Vendored by ../scripts/build-mobile-deps.sh --android (git-ignored):
    //   vendor/pluggedin-surface   dev.pluggedin.surface (PluggedInSurfaceView, HUD, NativeBridge)
    //   vendor/uniffi              uniffi.sw_client_core + uniffi.sw_client_remote Kotlin
    //   src/main/jniLibs           libplugged_in_ffi.so = somewhere-app-ffi (JNI + UniFFI in one)
    sourceSets {
        getByName("main") {
            java.srcDir("vendor/pluggedin-surface")
            kotlin.srcDir("vendor/uniffi")
        }
    }

    // Keep JNI libraries uncompressed and page-aligned in the APK so the loader maps
    // libplugged_in_ffi.so straight from it (16 KB page-size devices).
    packaging {
        jniLibs {
            useLegacyPackaging = false
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    kotlinOptions {
        jvmTarget = "17"
    }
}

dependencies {
    // UniFFI's Kotlin bindings call libplugged_in_ffi.so through JNA.
    implementation("net.java.dev.jna:jna:5.14.0@aar")
    // Pure Java QR decoder (zero native .so files, preserves 16 KB ELF alignment).
    implementation("com.google.zxing:core:3.5.3")
    testImplementation("junit:junit:4.13.2")
}
