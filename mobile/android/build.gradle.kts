// AGP 8.5.1+ zip-aligns uncompressed JNI libraries to 16 KB pages (Android 15+ devices).
// Kotlin compiles the generated UniFFI bindings (uniffi.sw_client_core / uniffi.sw_client_remote).
plugins {
    id("com.android.application") version "8.7.3" apply false
    id("org.jetbrains.kotlin.android") version "2.1.0" apply false
}
