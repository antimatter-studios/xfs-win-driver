#!/usr/bin/env bash
#
# scripts/build-fixtures.sh does not finish with an image that is still
# mounted in another mount namespace (#81).
#
# A process that starts while an image is mounted can take a copy of that
# mount into its own namespace. umount then succeeds here, but the kernel
# keeps the filesystem mounted, and its log dirty, until the last copy goes.
#
# This guard runs the real script with the real tools and, for one image at
# a time, starts such a holder straight after the mount, with its working
# directory inside it:
#
#   - a holder that leaves shortly after umount: the build waits for it, and
#     succeeds with clean images;
#   - a holder that stays: the build fails, names the image and says it is
#     still mounted.
#
# In both, xfs_repair never runs on an image that is still mounted. "Still
# mounted" is read from the loop device: the kernel detaches it from the
# image when the filesystem is really gone.
#
# The images are not listed here. They are the ones a build without a holder
# leaves, so an image added to the script is held to the same check.
#
# One build at a time: xfs-content.img has a fixed UUID, and XFS refuses to
# mount a UUID that is already mounted.
#
# WHAT IT NEEDS. Linux, root, xfsprogs and util-linux. Without them it
# fails; it never skips.
#
# Usage:  sudo scripts/tests/build-fixtures-waits-for-unmount.sh
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
BUILD="$ROOT/scripts/build-fixtures.sh"

fails=0
ok() { echo "ok   $1"; }
fail() { echo "FAIL $1"; fails=$((fails + 1)); }
stop() { echo "build-fixtures-waits-for-unmount: $1" >&2; exit 1; }

[ "$(id -u)" = 0 ] || stop "must run as root: the script under test mounts its images"
for tool in mkfs.xfs xfs_repair xfs_db mount umount sync losetup unshare; do
  command -v "$tool" >/dev/null || stop "$tool not found; install xfsprogs and util-linux (Linux)"
done
REAL_MOUNT=$(command -v mount)
REAL_UMOUNT=$(command -v umount)
REAL_SYNC=$(command -v sync)
REAL_REPAIR=$(command -v xfs_repair)
export REAL_MOUNT REAL_UMOUNT REAL_SYNC REAL_REPAIR

# Beside the checkout's other scratch, not in /tmp: each image is 300 MiB.
mkdir -p "$ROOT/tmp"
WORK=$(mktemp -d "$ROOT/tmp/waits-for-unmount.XXXXXX") || stop "no scratch directory"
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

# mount, then, for the image named by HOLD, a process in a private mount
# namespace with its working directory in the new mount. It is in place
# before the script goes on.
cat > "$WORK/shims/mount" <<'SHIM'
#!/usr/bin/env bash
set -euo pipefail
"$REAL_MOUNT" "$@"
image=${*: -2:1}
mountpoint=${!#}
printf '%s' "$image" > "$STATE/image"
printf '%s' "$mountpoint" > "$STATE/mountpoint"
[ "$(basename "$image")" = "${HOLD:-}" ] || exit 0
unshare -m --propagation private bash -c \
  'cd "$1" && : > "$2/ready" && exec sleep 600' _ "$mountpoint" "$STATE" \
  < /dev/null > "$STATE/holder.log" 2>&1 &
echo $! > "$STATE/holder"
for ((i = 0; i < 300; i++)); do
  [ -e "$STATE/ready" ] && exit 0
  sleep 0.1
done
echo "the holder did not start" >&2
exit 1
SHIM

# sync, flushing that filesystem alone: a bare sync also waits for every
# other disk write on the machine.
cat > "$WORK/shims/sync" <<'SHIM'
#!/usr/bin/env bash
exec "$REAL_SYNC" -f "$(cat "$STATE/mountpoint")"
SHIM

# umount, noting that the held image is mounted all the same. With
# LEAVES=yes the holder goes three seconds later.
cat > "$WORK/shims/umount" <<'SHIM'
#!/usr/bin/env bash
set -euo pipefail
"$REAL_UMOUNT" "$@"
image=$(cat "$STATE/image")
[ "$(basename "$image")" = "${HOLD:-}" ] || exit 0
[ -n "$(losetup -j "$image")" ] && : > "$STATE/held"
if [ "${LEAVES:-}" = yes ]; then
  (sleep 3; kill "$(cat "$STATE/holder")") < /dev/null > /dev/null 2>&1 &
fi
SHIM

# xfs_repair, noting an image that is read while it is still mounted.
cat > "$WORK/shims/xfs_repair" <<'SHIM'
#!/usr/bin/env bash
[ -z "$(losetup -j "${!#}")" ] || : > "$STATE/early"
exec "$REAL_REPAIR" "$@"
SHIM
chmod +x "$WORK"/shims/*

# build CASE [IMAGE-TO-HOLD [LEAVES]]: run the script into $WORK/CASE/out,
# with its output in $WORK/CASE/log. Returns the script's status.
build() {
  mkdir -p "$WORK/$1/state"
  STATE="$WORK/$1/state" HOLD="${2:-}" LEAVES="${3:-}" PATH="$WORK/shims:$PATH" \
    bash "$BUILD" "$WORK/$1/out" > "$WORK/$1/log" 2>&1
}

# release CASE IMAGE: end the holder and wait for the kernel to let go, so
# that the next build can mount the same UUID.
release() {
  local i
  [ -f "$WORK/$1/state/holder" ] && kill "$(cat "$WORK/$1/state/holder")" 2>/dev/null
  for ((i = 0; i < 300; i++)); do
    [ -z "$(losetup -j "$WORK/$1/out/$2")" ] && return 0
    sleep 0.1
  done
  stop "$2 is still mounted 30 seconds after its holder was ended"
}

# The images of CASE that xfs_repair -n does not pass.
unclean() {
  local image
  for image in "${images[@]}"; do
    "$REAL_REPAIR" -n "$WORK/$1/out/$image" > "$WORK/$1/repair.log" 2>&1 || echo "$image"
  done
}

# A holder of IMAGE that leaves is waited for.
leaves() {
  local image=$1 case="leaves-$1" dir="$WORK/leaves-$1" status mounted bad
  build "$case" "$image" yes
  status=$?
  mounted=$(losetup -j "$dir/out/$image")
  release "$case" "$image"
  if [ ! -e "$dir/state/held" ]; then
    cat "$dir/log"
    fail "$image: the holder did not keep it mounted, so this case proves nothing"
  elif [ "$status" -ne 0 ]; then
    cat "$dir/log"
    fail "$image: its holder left after 3 seconds and build-fixtures.sh exited $status"
  elif [ -n "$mounted" ]; then
    fail "$image: build-fixtures.sh exited 0 while it was still mounted"
  elif [ -e "$dir/state/early" ]; then
    fail "$image: xfs_repair ran on it while it was still mounted"
  elif bad=$(unclean "$case"); [ -n "$bad" ]; then
    fail "$image: its holder left and xfs_repair -n does not pass: $bad"
  else
    ok "$image: a holder that leaves is waited for, and every image is clean"
  fi
}

# A holder of IMAGE that stays is a failure that says so.
stays() {
  local image=$1 case="stays-$1" dir="$WORK/stays-$1" status
  build "$case" "$image"
  status=$?
  release "$case" "$image"
  if [ ! -e "$dir/state/held" ]; then
    cat "$dir/log"
    fail "$image: the holder did not keep it mounted, so this case proves nothing"
  elif [ "$status" -eq 0 ]; then
    fail "$image is still mounted and build-fixtures.sh exited 0"
  elif ! grep -F "$image" "$dir/log" | grep -qF "still mounted"; then
    cat "$dir/log"
    fail "$image is still mounted and the failure does not name it and say so"
  elif [ -e "$dir/state/early" ]; then
    fail "$image: xfs_repair ran on it while it was still mounted"
  else
    ok "$image: a holder that stays is a failure that names it"
  fi
}

if build free; then
  ok "a build without a holder succeeds"
else
  cat "$WORK/free/log"
  fail "a build without a holder succeeds"
fi
images=()
for image in "$WORK"/free/out/*.img; do
  [ -f "$image" ] && images+=("$(basename "$image")")
done
[ "${#images[@]}" -gt 0 ] || stop "the build left no image, so there is nothing to check"
for image in "${images[@]}"; do
  leaves "$image"
  stays "$image"
done

if [ "$fails" -gt 0 ]; then
  echo "build-fixtures-waits-for-unmount: $fails check(s) failed"
  exit 1
fi
echo "build-fixtures-waits-for-unmount: all checks passed"
