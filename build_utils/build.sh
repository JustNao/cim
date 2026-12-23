#!/usr/bin/env bash
#
# Build cim for Linux (glibc 2.28) and/or Windows (x86_64) inside the offline
# Docker images produced from build_utils/Dockerfile.linux and
# build_utils/Dockerfile.windows.
#
# Usage (run from anywhere in the repo):
#   build_utils/build.sh [all|linux|windows] [--cim|--plugins|--both]
#                                                    build the target(s)  (default: all)
#   build_utils/build.sh image [all|linux|windows]   (re)build the image(s) (needs internet)
#
# What is built:
#   --cim       cim alone (the default)
#   --plugins   the plugins alone: every plugins/*/Cargo.toml, a lone crate or a
#               workspace of them (plugins/examples)
#   --both      cim and the plugins
#
# Building cim asks which version it is: what `cim --help` and `cim --version`
# show. The answer is written to Cargo.toml and Cargo.lock (to be committed); Enter
# keeps the current one. CIM_VERSION=1.5.0 in the environment answers in advance; with
# no terminal to ask on, the version is left as it is.
#
# There is **one image per target**: they need opposite toolchains (an old
# glibc for Linux, a recent mingw-w64/binutils for Windows), so they sit on
# different Debian bases — see the header of each Dockerfile.
#
# Each image bakes in its toolchain, system libraries and every crate from the
# pinned Cargo.lock, so the build steps below run with NO network access — they
# just mount the working tree and compile it. Rebuild an image (online) only
# when Cargo.lock or the toolchain changes. See build_utils/README.md for the
# full online-build -> docker save -> transfer -> docker load -> build flow.
#
# Outputs (under the repo's target/docker/ so they never clobber the host build):
#   Linux    target/docker/linux/release/cim
#   Windows  target/docker/windows/x86_64-pc-windows-gnu/release/cim.exe
#   Plugins  plugins/<name>/ beside that executable, where cim looks for them: its
#            plugin.json and its library. Copy one to ~/.config/cim/plugins/ (or
#            Windows' equivalent) to install it for one user.
#
set -euo pipefail

IMAGE_LINUX="${CIM_BUILD_IMAGE_LINUX:-cim-build-linux:latest}"
IMAGE_WINDOWS="${CIM_BUILD_IMAGE_WINDOWS:-cim-build-windows:latest}"

# Repo root = the parent of this script's directory, resolved regardless of the
# caller's working directory.
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo="$(cd "$here/.." && pwd)"

# Git Bash on Windows rewrites `/work`-style arguments into host paths; disable
# that so the in-container paths pass through verbatim. (No effect on Linux/mac.)
export MSYS_NO_PATHCONV=1

# require_image <image> <target>: fail with the command that would create it.
require_image() {
  if ! docker image inspect "$1" >/dev/null 2>&1; then
    echo "error: image '$1' not found." >&2
    echo "       Build it online with '$0 image $2', or 'docker load' the exported tar." >&2
    exit 1
  fi
}

# build_image <image> <dockerfile>
build_image() {
  echo ">> building image $1 from $2 (needs internet)"
  docker build -f "$here/$2" -t "$1" "$repo"
}

# run <image> <cargo-target-dir> <bash-snippet>: compile inside the image with
# the source tree mounted at /work. The snippet is expanded IN THE CONTAINER
# (single-quoted by the caller), so $CARGO_TARGET_DIR etc. resolve there.
run() {
  docker run --rm \
    -v "$repo":/work -w /work \
    -e CARGO_TARGET_DIR="$2" -e CIM="$cim" -e PLUGINS="$plugins" \
    "$1" bash -euo pipefail -c "$3"
}

# What to build in the container, as `cim` / `plugins` set to 1 (see `case` below).
cim=1
plugins=0

# ask_version: when cim is built, take its version from CIM_VERSION, else ask for it,
# and write it to Cargo.toml and Cargo.lock.
ask_version() {
  [ "$cim" = 1 ] || return 0
  local n='(0|[1-9][0-9]*)' current version
  local re="^$n\.$n\.$n(-[0-9A-Za-z]+([.-][0-9A-Za-z]+)*)?\$"
  current="$(sed -n 's/^version *= *"\([^"]*\)".*/\1/p' "$repo/Cargo.toml" | head -n 1)"
  if [ -n "${CIM_VERSION:-}" ]; then
    version="${CIM_VERSION#v}"
  elif [ -t 0 ]; then
    while :; do
      read -r -p "Version of cim to build [$current]: " version || { echo; exit 1; }
      version="${version#v}"
      version="${version:-$current}"
      [[ "$version" =~ $re ]] && break
      echo "'$version' isn't a version such as 1.5.0 or 1.5.0-rc1." >&2
    done
  else
    version="$current"
  fi
  if ! [[ "$version" =~ $re ]]; then
    echo "error: '$version' isn't a version such as 1.5.0 or 1.5.0-rc1." >&2
    exit 2
  fi
  echo ">> cim $version"
  [ "$version" = "$current" ] || write_version "$version"
}

# write_version <version>: set the cim package's version in Cargo.toml and Cargo.lock,
# together, as the builds run with --locked. Nothing else in them changes.
write_version() {
  local toml lock
  toml="$(awk -v v="$1" '
    /^\[/ { package = /^\[package\]/ }
    package && /^version *=/ { sub(/"[^"]*"/, "\"" v "\"") }
    { print }' "$repo/Cargo.toml")"
  lock="$(awk -v v="$1" '
    /^name = / { cim = /^name = "cim"/ }
    cim && /^version = / { sub(/"[^"]*"/, "\"" v "\""); cim = 0 }
    { print }' "$repo/Cargo.lock")"
  printf '%s\n' "$toml" >"$repo/Cargo.toml"
  printf '%s\n' "$lock" >"$repo/Cargo.lock"
  echo "   written to Cargo.toml and Cargo.lock"
}

# The container's part, shared by both targets. $1 = the system as plugin.json
# names it, $2 = cim's file name, $3.. = extra cargo arguments. Expects $OUT, the
# folder cargo leaves cim in, and $CIM / $PLUGINS.
BUILD='
  build() {
    os=$1; bin=$2; shift 2
    if [ "$CIM" = 1 ]; then
      cargo build --release --locked "$@"
      echo "=== built $OUT/$bin ==="
      file "$OUT/$bin"
    fi
    [ "$PLUGINS" = 1 ] || return 0
    # Their own cargo output: cim and a plugin may lock different versions.
    base=$CARGO_TARGET_DIR/plugins
    for manifest in plugins/*/Cargo.toml; do
      [ -f "$manifest" ] || continue
      cargo build --release --locked --manifest-path "$manifest" --target-dir "$base" "$@"
    done
    built=$base${OUT#"$CARGO_TARGET_DIR"}
    # Each plugin.json beside the library it names for this system.
    find plugins -name plugin.json -not -path "*/target/*" | sort | while read -r json; do
      name=$(sed -n "s/^ *\"name\": *\"\([^\"]*\)\".*/\1/p" "$json" | head -n 1)
      lib=$(sed -n "s/.*\"\(library\|$os\)\": *\"\([^\"]*\)\".*/\2/p" "$json" | head -n 1)
      if [ -z "$name" ] || [ -z "$lib" ] || [ ! -f "$built/$lib" ]; then
        echo "error: $json: no library built for $os (${lib:-none named})" >&2
        exit 1
      fi
      dest=$OUT/plugins/$name
      mkdir -p "$dest"
      # Renamed into place: a library overwritten while a cim uses it crashes it.
      for f in "$json" "$built/$lib"; do
        cp "$f" "$dest/.new" && mv -f "$dest/.new" "$dest/$(basename "$f")"
      done
      echo "=== plugin $dest ==="
    done
  }
'

build_linux() {
  require_image "$IMAGE_LINUX" linux
  echo ">> Linux (x86_64, glibc 2.28)"
  run "$IMAGE_LINUX" /work/target/docker/linux "$BUILD"'
    OUT=$CARGO_TARGET_DIR/release
    build linux cim
    [ "$CIM" = 1 ] || exit 0
    bin=$OUT/cim
    echo "highest glibc symbol required:"
    { objdump -T "$bin" | grep -oE "GLIBC_[0-9.]+" | sort -uV | tail -1; } || true
  '
  echo "   -> target/docker/linux/release/"
}

build_windows() {
  require_image "$IMAGE_WINDOWS" windows
  echo ">> Windows (x86_64, mingw-w64 / GNU ABI)"
  run "$IMAGE_WINDOWS" /work/target/docker/windows "$BUILD"'
    OUT=$CARGO_TARGET_DIR/x86_64-pc-windows-gnu/release
    build windows cim.exe --target x86_64-pc-windows-gnu
  '
  echo "   -> target/docker/windows/x86_64-pc-windows-gnu/release/"
}

# The --options may come anywhere; the rest is the command.
args=()
for a in "$@"; do
  case "$a" in
    --cim)     cim=1; plugins=0 ;;
    --plugins) cim=0; plugins=1 ;;
    --both)    cim=1; plugins=1 ;;
    *)         args+=("$a") ;;
  esac
done
set -- ${args[@]+"${args[@]}"}

case "${1:-all}" in
  image)
    case "${2:-all}" in
      linux)   build_image "$IMAGE_LINUX" Dockerfile.linux ;;
      windows) build_image "$IMAGE_WINDOWS" Dockerfile.windows ;;
      all)     build_image "$IMAGE_LINUX" Dockerfile.linux
               build_image "$IMAGE_WINDOWS" Dockerfile.windows ;;
      *) echo "usage: $0 image [all|linux|windows]" >&2; exit 2 ;;
    esac ;;
  linux)   ask_version; build_linux ;;
  windows) ask_version; build_windows ;;
  all)     ask_version; build_linux; build_windows ;;
  -h|--help|help) awk 'NR==1{next} /^#/{sub(/^# ?/,"");print;next} {exit}' "${BASH_SOURCE[0]}" ;;
  *) echo "usage: $0 [all|linux|windows|image] [--cim|--plugins|--both]" >&2; exit 2 ;;
esac
