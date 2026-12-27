#!/bin/sh
# Exercise the launcher without a display, a server, or access to user data.
set -eu
root="$(mktemp -d)"
trap 'rm -rf "$root"' EXIT
export SNAP="$root/snap mount"
export SNAP_USER_DATA="$root/user data"
export LD_LIBRARY_PATH="$root/runtime"
launcher="$(dirname "$0")/launcher/jetfin"

if sh "$launcher" 2>"$root/error"; then
  echo "launcher accepted a missing binary" >&2
  exit 1
fi
grep -q 'extracted AppImage missing' "$root/error"

binary="$SNAP/opt/jetfin/usr/bin/kattri"
mkdir -p "$(dirname "$binary")"
cat >"$binary" <<'EOF'
#!/bin/sh
set -eu
test -d "$HOME"
test "$HOME" = "$SNAP_USER_DATA"
test "$LD_LIBRARY_PATH" = "$SNAP/opt/jetfin/usr/lib:$EXPECTED_RUNTIME"
test "$#" -eq 2
test "$1" = 'argument with spaces'
test "$2" = '--literal=*'
echo ok
EOF
chmod 755 "$binary"
export EXPECTED_RUNTIME="$LD_LIBRARY_PATH"
test "$(sh "$launcher" 'argument with spaces' '--literal=*')" = ok
