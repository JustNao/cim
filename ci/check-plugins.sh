#!/usr/bin/env bash
# Try the example plugins with a built cim: those of this tree, then those of the
# commit that froze the plugins' ABI, as a plugin built back then must keep working
# (docs/arch/plugins.md, §20.2). On Windows, from Git Bash.
#
#   ci/check-plugins.sh path/to/cim
set -euo pipefail

cim=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
cd "$(dirname "$0")/.."
root=$PWD
# The first commit with ABI version 1. Never changed while that version lives.
FROZEN=0bd11480fed4ab8e8d895ef396efe00085959614

case "$(uname -s)" in
  Linux) os=linux ;;
  Darwin) os=macos ;;
  *) os=windows ;;
esac
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# A small file per kind of example.
data=$work/data
mkdir -p "$data"
{ echo "CIMRAW width=64 height=48 channels=1 sample=u16 frames=3 fps=25 times=0"
  head -c $((64 * 48 * 2 * 3)) /dev/urandom; } > "$data/a.cimraw"
{ echo "VMAP cols=16 rows=12 cell=4 frames=3"
  head -c $((16 * 12 * 8 * 3)) /dev/zero; } > "$data/a.vmap"
cp assets/icon.png "$data/a.png"
printf 'time;n\n0,5;0\n' > "$data/a.csv"
printf 'time;camRotation\n0;0,1\n1;0,3\n' > "$data/a_sensors.csv"

# check <a tree holding plugins/examples> <what it is>
check() {
  local target=$work/target-$2 src json dir lib file name
  cargo build --release --locked --target-dir "$target" \
    --manifest-path "$1/plugins/examples/Cargo.toml"
  for json in "$1"/plugins/examples/*/plugin.json; do
    src=$(dirname "$json")
    name=$(basename "$src")
    dir=$work/$2/$name
    mkdir -p "$dir"
    cp "$json" "$dir/"
    lib=$(sed -n "s/.*\"$os\": *\"\([^\"]*\)\".*/\1/p" "$json")
    cp "$target/release/$lib" "$dir/"
    case $name in
      format-raw) file=a.cimraw ;;
      layer-vectors) file=a.vmap ;;
      *) file=a.png ;;
    esac
    echo "=== $2: $name ==="
    "$cim" --plugin-check "$dir" "$data/$file"
  done
}

check "$root" current
git worktree add --detach "$work/tree" "$FROZEN" >/dev/null
trap 'git -C "$root" worktree remove --force "$work/tree"; rm -rf "$work"' EXIT
check "$work/tree" frozen
echo "every plugin passed"
