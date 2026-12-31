#!/usr/bin/env bash
# Install somewhere-desktop on Linux in the managed, self-updating layout, plus hicolor icons
# and a .desktop launcher.
#
#   ~/.local/share/somewhere-desktop/
#     install.json             receipt: {"schema_version": 1, "app": "somewhere-desktop",
#                                         "managed_root": "<canonical root>"}
#     managed-versions.json    {"schema_version": 1, "versions": ["<version>-<sha12>", ...]}
#     staging.json             names the version being installed until `current` points at it
#     .updater.lock            held (flock) for the whole install when flock(1) is available
#     versions/<version>-<sha12>/somewhere-desktop     (directory 0700; receipt and lists 0600)
#     current  -> versions/<version>-<sha12>    (relative symlink, flipped atomically)
#     previous -> versions/<older>              (kept for rollback)
#   ~/.local/bin/somewhere-desktop -> ~/.local/share/somewhere-desktop/current/somewhere-desktop
#
# The desktop detects this layout as a `Direct` install (crates/sw-desktop-updater/src/install.rs) and updates
# itself in place; startup cleanup only prunes directories listed in managed-versions.json,
# skips everything while another process holds .updater.lock, and keeps the version that
# staging.json names. This script holds the lock while it changes the layout, and names the
# new version in staging.json before recording it, so a running desktop never prunes it.
#
# Usage: install-linux.sh [--profile fast-release|release|dev] [--binary PATH] [--version VERSION] [--no-desktop-integration] [--no-deps]
#   --profile P     build profile: fast-release (default), release, or dev (ignored with --binary)
#   --binary PATH   install this executable instead of building one with cargo
#   --version V     the release version (default: Cargo.toml's)
#   --no-deps       skip installing Linux build dependencies before building from source
#   PROFILE=P       fallback env var for --profile (default: fast-release)

set -euo pipefail
umask 022

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
DESKTOP_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"

PROFILE="${PROFILE:-fast-release}"
ROOT="${HOME}/.local/share/somewhere-desktop"
BIN_DIR="${HOME}/.local/bin"
ICON_ROOT="${HOME}/.local/share/icons/hicolor"
APP_DIR="${HOME}/.local/share/applications"
EXE_NAME="somewhere-desktop"

binary=""
version=""
desktop_integration=1
install_deps=1

die() {
  echo "install-linux: $*" >&2
  exit 1
}

ensure_linux_build_deps() {
  if command -v mold >/dev/null 2>&1 &&
    command -v pkg-config >/dev/null 2>&1 &&
    pkg-config --atleast-version=0.3.40 libpipewire-0.3 2>/dev/null &&
    pkg-config --exists xkbcommon wayland-client x11 2>/dev/null; then
    return 0
  fi

  local pm="" hint=""
  if command -v apt-get >/dev/null 2>&1; then
    pm="apt"
    hint="sudo apt-get update && sudo apt-get install -y mold libpipewire-0.3-dev pkg-config libxkbcommon-dev libwayland-dev libx11-dev"
  elif command -v dnf >/dev/null 2>&1; then
    pm="dnf"
    hint="sudo dnf install -y mold pipewire-devel pkgconf-pkg-config libxkbcommon-devel wayland-devel libX11-devel"
  elif command -v pacman >/dev/null 2>&1; then
    pm="pacman"
    hint="sudo pacman -S --needed --noconfirm mold pipewire pkgconf libxkbcommon wayland libx11"
  elif command -v zypper >/dev/null 2>&1; then
    pm="zypper"
    hint="sudo zypper install -y mold pipewire-devel pkg-config libxkbcommon-devel wayland-devel libX11-devel"
  else
    echo "Warning: missing Linux build libraries (mold, libpipewire-0.3 >= 0.3.40, pkg-config, xkbcommon, wayland, x11)." >&2
    echo "Install your distro's development packages for native remote cursor shapes and display support." >&2
    return 0
  fi

  local can_elevate=0
  if [[ "$(id -u)" -eq 0 ]]; then
    can_elevate=1
  elif command -v sudo >/dev/null 2>&1 && (sudo -n true 2>/dev/null || [[ -t 0 ]]); then
    can_elevate=1
  fi

  if [[ "$can_elevate" -ne 1 ]]; then
    echo "Warning: Linux build dependencies (including libpipewire-0.3 >= 0.3.40) are missing." >&2
    echo "Run: $hint" >&2
    return 0
  fi

  run_root() {
    if [[ "$(id -u)" -eq 0 ]]; then
      "$@"
    else
      sudo "$@"
    fi
  }

  echo "Installing Linux build dependencies (including libpipewire-0.3-dev for native remote cursor shapes)..."
  local ok=0
  case "$pm" in
    apt)
      run_root apt-get update &&
        run_root apt-get install -y mold libpipewire-0.3-dev pkg-config libxkbcommon-dev libwayland-dev libx11-dev &&
        ok=1 || true
      ;;
    dnf)
      run_root dnf install -y mold pipewire-devel pkgconf-pkg-config libxkbcommon-devel wayland-devel libX11-devel &&
        ok=1 || true
      ;;
    pacman)
      run_root pacman -S --needed --noconfirm mold pipewire pkgconf libxkbcommon wayland libx11 &&
        ok=1 || true
      ;;
    zypper)
      run_root zypper install -y mold pipewire-devel pkg-config libxkbcommon-devel wayland-devel libX11-devel &&
        ok=1 || true
      ;;
  esac

  if [[ "$ok" -ne 1 ]]; then
    echo "Warning: could not install Linux build dependencies automatically ($hint)." >&2
  fi
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --profile)
      [[ $# -ge 2 && -n "${2:-}" ]] || die "--profile needs a value"
      PROFILE="$2"
      shift 2
      ;;
    --binary)
      [[ $# -ge 2 ]] || die "--binary needs a path"
      binary="$2"
      shift 2
      ;;
    --version)
      [[ $# -ge 2 ]] || die "--version needs a value"
      version="$2"
      shift 2
      ;;
    --no-desktop-integration)
      desktop_integration=0
      shift
      ;;
    --no-deps)
      install_deps=0
      shift
      ;;
    -h | --help)
      sed -n '2,27p' "${BASH_SOURCE[0]}"
      exit 0
      ;;
    *) die "unknown argument: $1" ;;
  esac
done

if [[ -z "$version" ]]; then
  version="$(awk -F'"' '/^version = /{print $2; exit}' "$DESKTOP_DIR/Cargo.toml")"
fi
version="${version#v}"
if [[ ! "$version" =~ ^[0-9A-Za-z.+-]+$ || "$version" == .* || ${#version} -gt 64 ]]; then
  die "$version is not a usable release version"
fi

if [[ -z "$binary" ]]; then
  if [[ "$install_deps" == 1 ]]; then
    ensure_linux_build_deps
  fi
  case "$PROFILE" in
    fast-release)
      CARGO_PROFILE="fast-release"
      TARGET_SUBDIR="fast-release"
      ;;
    release)
      CARGO_PROFILE="release"
      TARGET_SUBDIR="release"
      ;;
    dev | debug)
      CARGO_PROFILE="dev"
      TARGET_SUBDIR="debug"
      ;;
    *)
      die "unsupported profile: $PROFILE (use fast-release, release, or dev)"
      ;;
  esac
  CARGO_CONFIG_ARGS=()
  if [[ -f "$DESKTOP_DIR/.cargo/config.toml" ]]; then
    CARGO_CONFIG_ARGS=(--config "$DESKTOP_DIR/.cargo/config.toml")
  fi
  TARGET_DIR="${CARGO_TARGET_DIR:-$DESKTOP_DIR/target}"
  echo "Building somewhere-desktop ($PROFILE, plugged-in-live)..."
  if [[ "$CARGO_PROFILE" == "dev" ]]; then
    cargo build "${CARGO_CONFIG_ARGS[@]}" --manifest-path "$DESKTOP_DIR/Cargo.toml" --features plugged-in-live --profile "$CARGO_PROFILE"
  else
    env -u RUSTUP_TOOLCHAIN -u RUSTFLAGS -u CARGO_BUILD_BUILD_DIR \
      cargo build "${CARGO_CONFIG_ARGS[@]}" --manifest-path "$DESKTOP_DIR/Cargo.toml" --features plugged-in-live --profile "$CARGO_PROFILE"
  fi
  binary="$TARGET_DIR/$TARGET_SUBDIR/$EXE_NAME"
fi
[[ -f "$binary" ]] || die "$binary is not a file"

# Refuse to mutate the layout unless flock(1) is available to serialise against a running desktop.
command -v flock >/dev/null 2>&1 || die "flock is required to install safely into $ROOT"

# Minimum bootstrap needed to acquire the lock without widening an existing private `$ROOT` or
# touching `versions/` before the lock is held.
[[ -L "$ROOT" ]] && die "$ROOT is a symlink; refusing to install through it"
if [[ ! -d "$ROOT" ]]; then
  install -d -m 0755 "$ROOT"
fi

# Hold the per-install updater lock (the same flock the desktop takes) for the whole install,
# so a running desktop neither stages nor cleans up while the layout changes.
lock_file="$ROOT/.updater.lock"
[[ -L "$lock_file" ]] && die "$lock_file is a symlink; refusing to lock through it"
(umask 077 && : >>"$lock_file")
exec 9>>"$lock_file"
lock_wait="${SW_INSTALL_LOCK_WAIT:-30}"
flock -w "$lock_wait" 9 || die "another Somewhere Desktop is updating $ROOT; try again when it finishes"
chmod 0600 "$lock_file"

# Now that the lock is held, ensure `$ROOT` and `versions/` are real, non-group/world-writable
# directories owned by this user (without widening a stricter mode such as `0700` on `$ROOT`).
chmod go-w "$ROOT"
[[ -L "$ROOT/versions" ]] && die "$ROOT/versions is a symlink; refusing to install through it"
if [[ ! -d "$ROOT/versions" ]]; then
  install -d -m 0755 "$ROOT/versions"
fi
chmod go-w "$ROOT/versions"
canonical_root="$(cd "$ROOT" && pwd -P)"
if [[ "$canonical_root" == *[[:cntrl:]\"\\]* ]]; then
  die "$canonical_root contains characters the install receipt can't hold"
fi

sha="$(sha256sum "$binary" | cut -c1-64)"
name="${version}-${sha:0:12}"
dest="$ROOT/versions/$name"
current_link="$(readlink "$ROOT/current" 2>/dev/null || true)"

tmp=""
tmp_links=()
cleanup() {
  if [[ -n "$tmp" ]]; then rm -rf -- "$tmp"; fi
  for link in "${tmp_links[@]}"; do rm -f -- "$link"; done
}
trap cleanup EXIT

# Writes stdin to "$1" through a private sibling temp file and an atomic rename.
write_private() {
  local target="$1" part
  part="$(dirname "$target")/.$(basename "$target").tmp-$$"
  tmp_links+=("$part")
  (umask 077 && cat >"$part")
  chmod 0600 "$part"
  mv -f -- "$part" "$target"
}

# Points symlink "$2" at "$1" atomically (temp link renamed over the old one).
link_atomic() {
  local target="$1" link="$2" part
  part="$(dirname "$link")/.$(basename "$link").tmp-$$"
  tmp_links+=("$part")
  rm -f -- "$part"
  ln -s -- "$target" "$part"
  mv -Tf -- "$part" "$link"
}

[[ -L "$dest" ]] && die "$dest is a symlink; refusing to install through it"
if [[ -e "$dest" && ! -d "$dest" ]]; then
  die "$dest is not a directory; refusing to overwrite it"
fi
if [[ -d "$dest" && "$(stat -c '%u' "$dest")" != "$(id -u)" ]]; then
  die "$dest is not owned by the current user"
fi
if [[ -d "$dest" && ! -L "$dest" && -f "$dest/$EXE_NAME" && ! -L "$dest/$EXE_NAME" \
  && -x "$dest/$EXE_NAME" \
  && "$(stat -c '%a' "$dest")" == "700" \
  && "$(sha256sum "$dest/$EXE_NAME" | cut -c1-64)" == "$sha" ]]; then
  echo "Version $name is already staged."
else
  [[ "$current_link" == "versions/$name" ]] && die "refusing to restage the running version $name"
  tmp="$ROOT/versions/.${name}.tmp-$$"
  mkdir -m 0700 -- "$tmp"
  chmod 0700 "$tmp"
  install -m 0755 "$binary" "$tmp/$EXE_NAME"
  [[ "$(sha256sum "$tmp/$EXE_NAME" | cut -c1-64)" == "$sha" ]] || die "the staged copy of $binary changed while copying"
  rm -rf -- "$dest"
  mv -T -- "$tmp" "$dest"
  tmp=""
fi

# Name the new version in staging.json before recording it in managed-versions.json: startup
# cleanup keeps the version staging.json names, so it never prunes this one before `current`
# points at it. A marker another process left for its own staged release is put back after.
staging_file="$ROOT/staging.json"
prior_staging=""
if [[ -f "$staging_file" && ! -L "$staging_file" ]]; then
  prior_staging="$(cat -- "$staging_file")"
fi
staging_json="$(printf '{"schema_version": 1, "version_dir": "%s", "sha256": "%s"}' "$name" "$sha")"
printf '%s\n' "$staging_json" | write_private "$staging_file"

printf '{"schema_version": 1, "app": "somewhere-desktop", "managed_root": "%s"}\n' "$canonical_root" |
  write_private "$ROOT/install.json"

# Record every version directory this installer created, so startup cleanup prunes only those.
previous_name=""
if [[ "$current_link" == versions/* ]]; then previous_name="${current_link#versions/}"; fi
if command -v python3 >/dev/null 2>&1; then
  python3 -I -c '
import json, pathlib, re, sys
root, new, prev = pathlib.Path(sys.argv[1]), sys.argv[2], sys.argv[3]
plain = re.compile(r"^[0-9A-Za-z][0-9A-Za-z.+-]*$")
names = []
try:
    doc = json.loads((root / "managed-versions.json").read_text(encoding="utf-8"))
    if isinstance(doc, dict) and isinstance(doc.get("versions"), list):
        names = [n for n in doc["versions"] if isinstance(n, str)]
except (OSError, ValueError):
    pass
names += [prev, new]
seen = []
for n in names:
    if n and plain.match(n) and n not in seen and (root / "versions" / n).is_dir():
        seen.append(n)
print(json.dumps({"schema_version": 1, "versions": seen}))
' "$ROOT" "$name" "$previous_name" | write_private "$ROOT/managed-versions.json"
else
  if [[ -n "$previous_name" && "$previous_name" != "$name" ]]; then
    printf '{"schema_version": 1, "versions": ["%s", "%s"]}\n' "$previous_name" "$name"
  else
    printf '{"schema_version": 1, "versions": ["%s"]}\n' "$name"
  fi | write_private "$ROOT/managed-versions.json"
fi

if [[ -n "$current_link" && "$current_link" != "versions/$name" ]]; then
  link_atomic "$current_link" "$ROOT/previous"
fi
link_atomic "versions/$name" "$ROOT/current"

# `current` names the new version now: drop the marker, or restore another release's.
prior_compact="${prior_staging//[[:space:]]/}"
if [[ -n "$prior_staging" && "$prior_compact" != *"\"version_dir\":\"$name\""* ]]; then
  printf '%s\n' "$prior_staging" | write_private "$staging_file"
else
  rm -f -- "$staging_file"
fi

install -d -m 0755 "$BIN_DIR"
link_atomic "$ROOT/current/$EXE_NAME" "$BIN_DIR/$EXE_NAME"

write_component_receipt() {
  local component="$1" version="$2" commit="$3" channel="$4" dev_override="$5" installed_path="$6" service_unit="${7:-}"
  local home_dir="${HOME%/}"
  [[ -n "$home_dir" ]] || die "HOME is not set"
  [[ "$dev_override" == "true" || "$dev_override" == "false" ]] || {
    die "invalid dev_override value '$dev_override'"
  }
  if command -v python3 >/dev/null 2>&1; then
    python3 -I - "$home_dir" "$component" "$version" "$commit" "$channel" "$dev_override" "$installed_path" "$service_unit" <<'PY'
import datetime, hashlib, json, os, pathlib, stat, sys, tempfile

home_dir = pathlib.Path(sys.argv[1])
component, version, commit, channel, dev_override_raw, installed_path, service_unit = sys.argv[2:9]
if not component or "/" in component or "\\" in component or component in (".", ".."):
    raise SystemExit(f"install-linux: invalid component name {component!r}")
installed_path = os.path.abspath(installed_path)
receipt_dir = home_dir
for part in (".local", "state", "somewhere", "components"):
    receipt_dir = receipt_dir / part
    try:
        st = os.lstat(receipt_dir)
    except FileNotFoundError:
        try:
            os.mkdir(receipt_dir, 0o755)
        except FileExistsError:
            pass
        st = os.lstat(receipt_dir)
    if stat.S_ISLNK(st.st_mode):
        raise SystemExit(f"install-linux: refusing symlink receipt directory {receipt_dir}")
    if not stat.S_ISDIR(st.st_mode):
        raise SystemExit(f"install-linux: refusing non-directory receipt path {receipt_dir}")
os.chmod(receipt_dir, 0o755)
h = hashlib.sha256()
with open(installed_path, "rb") as f:
    for chunk in iter(lambda: f.read(1024 * 1024), b""):
        h.update(chunk)
payload = {
    "schema_version": 1,
    "component": component,
    "version": version,
    "commit": commit,
    "channel": channel,
    "dev_override": dev_override_raw == "true",
    "installed_path": installed_path,
    "binary_sha256": f"sha256:{h.hexdigest()}",
    "service_unit": service_unit or None,
    "installed_at": datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
}
dest = receipt_dir / f"{component}.json"
try:
    dest_st = os.lstat(dest)
except FileNotFoundError:
    dest_st = None
if dest_st is not None:
    if stat.S_ISLNK(dest_st.st_mode):
        raise SystemExit(f"install-linux: refusing symlink receipt file {dest}")
    if not stat.S_ISREG(dest_st.st_mode):
        raise SystemExit(f"install-linux: refusing non-regular receipt path {dest}")
fd, tmp_name = tempfile.mkstemp(prefix=f".{component}.json.tmp-", dir=str(receipt_dir))
try:
    with os.fdopen(fd, "w", encoding="utf-8") as tmp:
        tmp.write(json.dumps(payload, indent=2) + "\n")
        tmp.flush()
        os.fsync(tmp.fileno())
    os.chmod(tmp_name, 0o644)
    os.replace(tmp_name, dest)
except BaseException:
    try:
        os.unlink(tmp_name)
    except OSError:
        pass
    raise
PY
  elif command -v jq >/dev/null 2>&1; then
    local receipt_dir="$home_dir" seg
    for seg in .local state somewhere components; do
      receipt_dir="${receipt_dir}/${seg}"
      [[ ! -L "$receipt_dir" ]] || die "refusing symlink receipt directory $receipt_dir"
      if [[ -e "$receipt_dir" && ! -d "$receipt_dir" ]]; then
        die "refusing non-directory receipt path $receipt_dir"
      fi
      if [[ ! -d "$receipt_dir" ]]; then
        mkdir -m 0755 -- "$receipt_dir" || return 1
        [[ ! -L "$receipt_dir" && -d "$receipt_dir" ]] || die "refusing symlink or non-directory receipt path $receipt_dir"
      fi
    done
    chmod 0755 "$receipt_dir"
    local sha ts dest tmp
    sha="$(sha256sum -- "$installed_path" | awk '{print $1}')"
    [[ "$sha" =~ ^[0-9a-f]{64}$ ]] || die "failed to hash $installed_path"
    ts="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
    dest="$receipt_dir/${component}.json"
    [[ ! -L "$dest" ]] || die "refusing symlink receipt file $dest"
    if [[ -e "$dest" && ! -f "$dest" ]]; then
      die "refusing non-regular receipt path $dest"
    fi
    tmp="$(mktemp "${receipt_dir}/.${component}.json.tmp-XXXXXX")"
    tmp_links+=("$tmp")
    jq -n \
      --arg component "$component" \
      --arg version "$version" \
      --arg commit "$commit" \
      --arg channel "$channel" \
      --argjson dev_override "$dev_override" \
      --arg installed_path "$installed_path" \
      --arg binary_sha256 "sha256:${sha}" \
      --arg service_unit "$service_unit" \
      --arg installed_at "$ts" \
      '{
        schema_version: 1,
        component: $component,
        version: $version,
        commit: $commit,
        channel: $channel,
        dev_override: $dev_override,
        installed_path: $installed_path,
        binary_sha256: $binary_sha256,
        service_unit: (if $service_unit == "" then null else $service_unit end),
        installed_at: $installed_at
      }' >"$tmp"
    chmod 0644 "$tmp"
    mv -f -- "$tmp" "$dest"
  else
    die "python3 or jq is required to write component receipt"
  fi
}

git_sha="$(git -C "$DESKTOP_DIR" rev-parse --short HEAD 2>/dev/null || echo "dev")"
write_component_receipt \
  "somewhere-desktop" \
  "$version" \
  "$git_sha" \
  "local" \
  "true" \
  "${ROOT}/current/${EXE_NAME}" \
  ""

if [[ "$desktop_integration" == 1 ]]; then
  install -d -m 0755 "$APP_DIR"
  for size in 16 32 48 64 128 256 512; do
    src="$DESKTOP_DIR/assets/icons/png/icon_${size}.png"
    if [[ -f "$src" ]]; then
      mkdir -p "$ICON_ROOT/${size}x${size}/apps"
      install -m 0644 "$src" "$ICON_ROOT/${size}x${size}/apps/somewhere-desktop.png"
    fi
  done
  if [[ -f "$DESKTOP_DIR/assets/brand/somewhere-icon-fullbleed.svg" ]]; then
    mkdir -p "$ICON_ROOT/scalable/apps"
    install -m 0644 "$DESKTOP_DIR/assets/brand/somewhere-icon-fullbleed.svg" "$ICON_ROOT/scalable/apps/somewhere-desktop.svg"
  fi

  # A vendor libdrm can shadow the version used by Mesa. Probe fresh
  # registries so a cached negative result can't decide which stack wins.
  launcher="\"$BIN_DIR/$EXE_NAME\""
  system_lib=/usr/lib/x86_64-linux-gnu
  if [[ -d /opt/amdgpu && -f "$system_lib/libdrm_amdgpu.so.1" ]] &&
      command -v gst-inspect-1.0 >/dev/null && command -v timeout >/dev/null; then
    probe_dir="$(mktemp -d)"
    if ! GST_REGISTRY="$probe_dir/default.bin" timeout 6 gst-inspect-1.0 vah265dec >/dev/null 2>&1 &&
        LD_LIBRARY_PATH="$system_lib" GST_REGISTRY="$probe_dir/system.bin" timeout 6 gst-inspect-1.0 vah265dec >/dev/null 2>&1; then
      registry="$HOME/.cache/somewhere-desktop/va-ubuntu-registry.bin"
      mkdir -p "$(dirname "$registry")"
      # Reuse the successful scan on first launch. Stage on the cache filesystem
      # so even a concurrent viewer sees a complete registry or creates its own.
      # A missing cache is recoverable. Never replace a running viewer's file.
      if [[ -s "$probe_dir/system.bin" && ! -e "$registry" && ! -L "$registry" ]] &&
          seed="$(mktemp "$registry.XXXXXXXX")"; then
        tmp_links+=("$seed")
        if cat "$probe_dir/system.bin" >"$seed"; then
          ln -T -- "$seed" "$registry" 2>/dev/null || true
        fi
      fi
      launcher="/usr/bin/env LD_LIBRARY_PATH=$system_lib \"GST_REGISTRY=$registry\" $launcher"
      echo "Using system Mesa for Somewhere Desktop (VA-API H.265 decoder verified)."
    fi
    rm -rf -- "$probe_dir"
  fi

  # A second live window cannot open the single-writer client store. Keep
  # headless commands and the updater's managed executable link unchanged.
  write_private "$ROOT/launch.sh" <<'LAUNCH'
#!/bin/bash
set -eu
store=${SOMEWHERE_DESKTOP_STORE:-${XDG_STATE_HOME:-$HOME/.local/state}/somewhere/desktop-core.db}
already_open() {
  echo "Somewhere is already open. Switch to its existing window." >&2
  notify-send --app-name=Somewhere "Somewhere is already open" "Switch to the existing window to use Devices." 2>/dev/null || true
  exit 0
}
# Serialise clicks before the app opens its store. Close the extra lock
# in the child so a helper launched by the desktop cannot keep it alive.
mkdir -p -- "$(dirname -- "$store")"
exec 9>>"$store.launch.lock"
flock -n -E 73 9 || { rc=$?; if [[ $rc == 73 ]]; then already_open; fi; exit "$rc"; }
# A directly started desktop may already own the store. Only probe its
# lock, never delete it or hold it across the real application's open.
if [[ -f "$store.lock" ]]; then
  flock -n -E 73 "$store.lock" true || { rc=$?; if [[ $rc == 73 ]]; then already_open; fi; exit "$rc"; }
fi
"$@" 9>&-
LAUNCH
  cat >"$APP_DIR/somewhere-desktop.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=Somewhere
Comment=Manage isolated development machines, unified ingress, and multi-VPN tunnels
Exec=/bin/bash "$ROOT/launch.sh" $launcher
Icon=somewhere-desktop
Terminal=false
Categories=Development;System;Network;
StartupWMClass=somewhere-desktop
EOF

  if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -f -t "$ICON_ROOT" >/dev/null 2>&1 || true
  fi
fi

echo "Installed $dest/$EXE_NAME (current), linked $BIN_DIR/$EXE_NAME"
