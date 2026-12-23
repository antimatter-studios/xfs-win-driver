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
# Each image is damaged twice: once as it is, and once while a process in
# another mount namespace holds a copy of the mount, which puts the real
# unmount off until the script removes the mount point (#81).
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
for tool in mkfs.xfs xfs_repair xfs_db mount umount sync rmdir losetup unshare; do
  command -v "$tool" >/dev/null || stop "$tool not found; install xfsprogs, mount and util-linux (Linux)"
done
REAL_MKFS=$(command -v mkfs.xfs)
REAL_MOUNT=$(command -v mount)
REAL_RMDIR=$(command -v rmdir)
REAL_SYNC=$(command -v sync)
export REAL_MKFS REAL_MOUNT REAL_RMDIR REAL_SYNC

# Beside the checkout's other scratch, not in /tmp: each image is 300 MiB.
mkdir -p "$ROOT/tmp"
WORK=$(mktemp -d "$ROOT/tmp/refuses-damage.XXXXXX") || stop "no scratch directory"
cleanup() {
  local pid
  for pid in "$WORK"/*/state/holder; do
    [ -f "$pid" ] && kill "$(cat "$pid")" 2>/dev/null
  done
  rm -rf "$WORK"
  rmdir "$ROOT/tmp" 2>/dev/null
}
trap cleanup EXIT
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
# also waits for every other disk write on the machine. With HOLD=yes, mount
# also starts a process that holds a copy of the mount without using it.
cat > "$WORK/shims/mount" <<'SHIM'
#!/usr/bin/env bash
set -euo pipefail
"$REAL_MOUNT" "$@"
printf '%s' "${!#}" > "$STATE/mountpoint"
[ "${HOLD:-}" = yes ] || exit 0
[ "$(basename "$(cat "$STATE/image")")" = "${DAMAGE:-}" ] || exit 0
unshare -m --propagation private bash -c 'cd / && : > "$1/ready" && exec sleep 600' _ "$STATE" \
  < /dev/null > "$STATE/holder.log" 2>&1 &
echo $! > "$STATE/holder"
for ((i = 0; i < 300; i++)); do
  [ -e "$STATE/ready" ] && exit 0
  sleep 0.1
done
echo "the holder did not start" >&2
exit 1
SHIM
cat > "$WORK/shims/sync" <<'SHIM'
#!/usr/bin/env bash
exec "$REAL_SYNC" -f "$(cat "$STATE/mountpoint")"
SHIM

# rmdir of the mount point, putting that copy back into the image named by
# DAMAGE once the kernel has let go of it. umount returning is too early: a
# filesystem held elsewhere is really unmounted later, and writes its
# superblock over the damage.
cat > "$WORK/shims/rmdir" <<'SHIM'
#!/usr/bin/env bash
set -euo pipefail
image=$(cat "$STATE/image")
if [ "$(basename "$image")" != "${DAMAGE:-}" ]; then
  exec "$REAL_RMDIR" "$@"
fi
if [ "${HOLD:-}" = yes ] && [ -n "$(losetup -j "$image")" ]; then
  : > "$STATE/held"
fi
"$REAL_RMDIR" "$@"
for ((i = 0; i < 300; i++)); do
  if [ -z "$(losetup -j "$image")" ]; then
    dd if="$STATE/superblock" of="$image" bs=512 count=1 conv=notrunc status=none
    : > "$STATE/damaged"
    exit 0
  fi
  sleep 0.1
done
echo "$image is still mounted, so it was not damaged" >&2
exit 1
SHIM
chmod +x "$WORK"/shims/*

# build CASE [IMAGE-TO-DAMAGE [HOLD]]: run the script into $WORK/CASE/out, with its
# output in $WORK/CASE/log. Returns the script's status.
build() {
  mkdir -p "$WORK/$1/state"
  STATE="$WORK/$1/state" DAMAGE="${2:-}" HOLD="${3:-}" PATH="$WORK/shims:$PATH" \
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

# IMAGE, damaged, is refused by name. HOLD=yes: also when it was held in
# another mount namespace.
damaged() {
  local image=$1 hold=${2:-} case="bad${2:+-held}-$1" status
  local dir="$WORK/$case" as=${2:+, held in another mount namespace}
  build "$case" "$image" "$hold"
  status=$?
  [ -f "$dir/state/holder" ] && kill "$(cat "$dir/state/holder")" 2>/dev/null
  if [ ! -e "$dir/state/damaged" ]; then
    cat "$dir/log"
    fail "$image: the guard did not get to damage it$as"
  elif [ -n "$hold" ] && [ ! -e "$dir/state/held" ]; then
    fail "$image: the holder did not keep it mounted, so this case proves nothing"
  # The independent tool says the damage is real, whatever the script said.
  elif xfs_repair -n "$dir/out/$image" > "$dir/repair.log" 2>&1; then
    cat "$dir/repair.log"
    fail "$image: xfs_repair -n finds no damage, so this case proves nothing$as"
  elif [ "$status" -eq 0 ]; then
    fail "$image is damaged and build-fixtures.sh exited 0$as"
  elif ! grep -F "$image" "$dir/log" | grep -qF "xfs_repair -n"; then
    cat "$dir/log"
    fail "$image is damaged and the failure does not name it and xfs_repair -n$as"
  else
    ok "$image, damaged, is refused by name$as"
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
  damaged "$image" yes
done
missing_tool

if [ "$fails" -gt 0 ]; then
  echo "build-fixtures-refuses-damage: $fails check(s) failed"
  exit 1
fi
echo "build-fixtures-refuses-damage: all checks passed"
