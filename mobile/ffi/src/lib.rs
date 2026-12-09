//! `somewhere-app-ffi`: one native library for the Somewhere mobile apps.
//!
//! Re-exporting each crate keeps every `#[no_mangle]` entry point in the final artifact:
//! - `sw_client_core` / `sw_client_remote`: UniFFI scaffolding (`uniffi_sw_client_*`), bound
//!   from Swift and Kotlin generated in library mode against this library;
//! - `plugged_in_ffi`: the `plugged_in_ios_*` C ABI used by `PluggedInAppleSurface` and the
//!   `Java_dev_pluggedin_surface_PluggedInNativeBridge_*` JNI used by the Android surface.
//!
//! Every crate shares this library's single Tokio, iroh and aws-lc-rs instances.
#![forbid(unsafe_code)]

pub use plugged_in_ffi;
pub use sw_client_core;
pub use sw_client_remote;

/// This library's version, for the apps' About rows.
#[must_use]
pub const fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}
