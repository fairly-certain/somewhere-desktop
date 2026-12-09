# Vendored Android libraries (not committed)

`../../scripts/build-mobile-deps.sh --android` writes:

- `plugged-in-android-surface.aar`: built by `plugged-in/scripts/build-android-aar.sh` at the
  `plugged-in` rev pinned in `somewhere-desktop/Cargo.toml`.
- `somewhere-app-ffi.aar`: `sw-client-core` UniFFI bindings and `libsw_client_core.so`, built
  from the `somewhere` rev pinned in `somewhere-desktop/Cargo.toml`.
