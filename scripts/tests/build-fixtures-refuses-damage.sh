#!/usr/bin/env bash
#
# scripts/build-fixtures.sh fails, naming the image, when an image it made
# is damaged (#79).
#
# It once left xfs-content.img with an empty root directory and exited 0, so
# the image job was green and the Windows matrix failed instead. This guard
# runs the real script with the real tools and damages one image at a time,
# in the way that run did: a block mkfs.xfs wrote is on the disk again after
# the unmount, in place of what the kernel wrote later.
#
# The images are not listed here. They are the ones an undamaged build
# leaves, so an image added to the script is held to the same check.
#
# One build at a time: xfs-content.img has a fixed UUID, and XFS refuses to
# mount a UUID that is already mounted.
#
# WHAT IT NEEDS. Linux, root and xfsprogs, as the script itself does.
# Without them it fails; it never skips.
#
# Usage:  sudo scripts/tests/build-fixtures-refuses-damage.sh
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
BUILD="$ROOT/scripts/build-fixtures.sh"

fails=0
ok() { echo "ok   $1"; }
fail() { echo "FAIL $1"; fails=$((fails + 1)); }
stop() { echo "build-fixtures-refuses-damage: $1" >&2; exit 1; }

[ "$(id -u)" = 0 ] || stop "must run as root: the script under test mounts its images"
for tool in mkfs.xfs xfs_repair xfs_db mount umount sync; do
  command -v "$tool" >/dev/null || stop "$tool not found; install xfsprogs and mount (Linux)"
done
REAL_MKFS=$(command -v mkfs.xfs)
REAL_MOUNT=$(command -v mount)
REAL_UMOUNT=$(command -v umount)
REAL_SYNC=$(command -v sync)
export REAL_MKFS REAL_MOUNT REAL_UMOUNT REAL_SYNC

# Beside the checkout's other scratch, not in /tmp: each image is 300 MiB.
mkdir -p "$ROOT/tmp"
WORK=$(mktemp -d "$ROOT/tmp/refuses-damage.XXXXXX") || stop "no scratch directory"
trap 'rm -rf "$WORK"; rmdir "$ROOT/tmp" 2>/dev/null' EXIT
mkdir "$WORK/shims"

# mkfs.xfs, keeping a copy of the superblock it wrote.
cat > "$WORK/shims/mkfs.xfs" <<'SHIM'
#!/usr/bin/env bash
set -euo pipefail
"$REAL_MKFS" "$@"
image=${!#}
printf '%s' "$image" > "$STATE/image"
dd if="$image" of="$STATE/superblock" bs=512 count=1 status=none
SHIM

# mount, noting where, and sync, flushing that filesystem alone: a bare sync
# also waits for every other disk write on the machine.
cat > "$WORK/shims/mount" <<'SHIM'
#!/usr/bin/env bash
set -euo pipefail
"$REAL_MOUNT" "$@"
printf '%s' "${!#}" > "$STATE/mountpoint"
SHIM
cat > "$WORK/shims/sync" <<'SHIM'
#!/usr/bin/env bash
exec "$REAL_SYNC" -f "$(cat "$STATE/mountpoint")"
SHIM

# umount, putting that copy back into the image named by DAMAGE once the
# real unmount is done.
cat > "$WORK/shims/umount" <<'SHIM'
#!/usr/bin/env bash
set -euo pipefail
"$REAL_UMOUNT" "$@"
image=$(cat "$STATE/image")
if [ "$(basename "$image")" = "${DAMAGE:-}" ]; then
  dd if="$STATE/superblock" of="$image" bs=512 count=1 conv=notrunc status=none
  : > "$STATE/damaged"
fi
SHIM
chmod +x "$WORK"/shims/*

# build CASE [IMAGE-TO-DAMAGE]: run the script into $WORK/CASE/out, with its
# output in $WORK/CASE/log. Returns the script's status.
build() {
  mkdir -p "$WORK/$1/state"
  STATE="$WORK/$1/state" DAMAGE="${2:-}" PATH="$WORK/shims:$PATH" \
    bash "$BUILD" "$WORK/$1/out" > "$WORK/$1/log" 2>&1
}

# An undamaged build passes, so a refusal below is about the damage.
undamaged() {
  if build good; then
    ok "an undamaged build succeeds"
  else
    cat "$WORK/good/log"
    fail "an undamaged build succeeds"
  fi
}

# IMAGE, damaged, is refused by name.
damaged() {
  local image=$1 dir="$WORK/bad-$1" status
  build "bad-$image" "$image"
  status=$?
  if [ ! -e "$dir/state/damaged" ]; then
    cat "$dir/log"
    fail "$image: the guard did not get to damage it"
  # The independent tool says the damage is real, whatever the script said.
  elif xfs_repair -n "$dir/out/$image" > "$dir/repair.log" 2>&1; then
    cat "$dir/repair.log"
    fail "$image: xfs_repair -n finds no damage, so this case proves nothing"
  elif [ "$status" -eq 0 ]; then
    fail "$image is damaged and build-fixtures.sh exited 0"
  elif ! grep -F "$image" "$dir/log" | grep -qF "xfs_repair -n"; then
    cat "$dir/log"
    fail "$image is damaged and the failure does not name it and xfs_repair -n"
  else
    ok "$image, damaged, is refused by name"
  fi
}

# No xfs_repair is a failure, not a build nobody checked. PATH holds every
# command but that one, the first of each name winning.
missing_tool() {
  local dir="$WORK/missing" dirs d
  mkdir -p "$dir/bin" "$dir/state"
  ln -s "$WORK"/shims/{mount,sync} "$dir/bin"
  IFS=: read -ra dirs <<< "$PATH"
  for d in "${dirs[@]}"; do
    [ -d "$d" ] || continue
    find -L "$d" -maxdepth 1 -type f ! -name xfs_repair \
      -exec ln -s -t "$dir/bin" {} + 2>/dev/null
  done
  if PATH="$dir/bin" command -v xfs_repair >/dev/null; then
    fail "xfs_repair could not be hidden, so its absence was not tested"
  elif STATE="$dir/state" PATH="$dir/bin" bash "$BUILD" "$dir/out" > "$dir/log" 2>&1; then
    fail "xfs_repair is missing and build-fixtures.sh exited 0"
  elif ! grep -qF "xfs_repair not found" "$dir/log"; then
    cat "$dir/log"
    fail "xfs_repair is missing and the failure does not say so"
  else
    ok "a missing xfs_repair is a failure"
  fi
}

undamaged
images=()
for image in "$WORK"/good/out/*.img; do
  [ -f "$image" ] && images+=("$(basename "$image")")
done
[ "${#images[@]}" -gt 0 ] || stop "the build left no image, so there is nothing to check"
for image in "${images[@]}"; do
  damaged "$image"
done
missing_tool

if [ "$fails" -gt 0 ]; then
  echo "build-fixtures-refuses-damage: $fails check(s) failed"
  exit 1
fi
echo "build-fixtures-refuses-damage: all checks passed"
