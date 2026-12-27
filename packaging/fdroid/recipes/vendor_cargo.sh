#!/usr/bin/env bash
# Vendor every Cargo.lock crate for an offline F-Droid Android build.
#
# STATUS: NOT RUN end-to-end on a Linux F-Droid buildserver. Shell syntax is
# checked with bash -n; the underlying cargo vendor command can be exercised
# locally with --offline when the host Cargo cache already has the crates.
#
# Outputs under target/fdroid (or the given directories):
#   cargo/                       vendored crate sources (cargo vendor --locked)
#   cargo-home/config.toml       Cargo source replacement using absolute paths
#
# The F-Droid metadata build step sets CARGO_HOME="$PWD/target/fdroid/cargo-home"
# so packaging/android-tv/build.py's `cargo rustc --locked --offline` resolves
# crates only from this staged directory.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$SCRIPT_DIR/../../.." && pwd)"
VENDOR_DIR="${JETFIN_FDROID_CARGO_VENDOR:-$ROOT/target/fdroid/cargo}"
CARGO_HOME_DIR="${JETFIN_FDROID_CARGO_HOME:-$ROOT/target/fdroid/cargo-home}"
CARGO_OFFLINE=0

usage() {
  cat <<'EOF'
Usage: vendor_cargo.sh [options]

  --vendor-dir PATH   Where to place vendored crates (default: target/fdroid/cargo)
  --cargo-home PATH   Where to write config.toml (default: target/fdroid/cargo-home)
  --offline           Pass --offline to cargo vendor (use the host Cargo cache)
  -h, --help          Show this help
EOF
}

die() {
  echo "error: $*" >&2
  exit 1
}

require_value() {
  [[ $# -ge 2 && -n "$2" ]] || die "option $1 requires a value"
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --vendor-dir)
      require_value "$@"
      VENDOR_DIR="$2"
      shift 2
      ;;
    --cargo-home)
      require_value "$@"
      CARGO_HOME_DIR="$2"
      shift 2
      ;;
    --offline)
      CARGO_OFFLINE=1
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      die "unknown argument: $1 (try --help)"
      ;;
  esac
done

command -v cargo >/dev/null 2>&1 || die "cargo is required (pinned Rust toolchain)"
command -v python3 >/dev/null 2>&1 || die "python3 is required"
[[ -f "$ROOT/Cargo.toml" && -f "$ROOT/Cargo.lock" ]] || die "missing Cargo.toml/Cargo.lock under $ROOT"

mkdir -p "$(dirname "$VENDOR_DIR")" "$CARGO_HOME_DIR"
vendor_args=(vendor --locked --versioned-dirs)
if [[ "$CARGO_OFFLINE" -eq 1 ]]; then
  vendor_args+=(--offline)
fi
echo "==> vendoring Cargo.lock sources into $VENDOR_DIR"
(cd "$ROOT" && cargo "${vendor_args[@]}" "$VENDOR_DIR") >/dev/null

python3 - "$CARGO_HOME_DIR" "$VENDOR_DIR" <<'PY'
import json
import pathlib
import sys

cargo_home = pathlib.Path(sys.argv[1]).resolve()
vendor_dir = pathlib.Path(sys.argv[2]).resolve()
if not vendor_dir.is_dir():
    raise SystemExit(f"vendored Cargo directory was not created: {vendor_dir}")
cargo_home.mkdir(parents=True, exist_ok=True)
config = cargo_home / "config.toml"
text = (
    "[source.crates-io]\n"
    'replace-with = "vendored-sources"\n'
    "\n"
    "[source.vendored-sources]\n"
    f"directory = {json.dumps(str(vendor_dir))}\n"
)
config.write_text(text, encoding="utf-8", newline="\n")
print(f"Wrote {config}")
PY

echo "==> checking offline Cargo metadata with the vendored source config"
(
  cd "$ROOT"
  CARGO_HOME="$CARGO_HOME_DIR" cargo metadata --offline --locked --format-version 1 >/dev/null
)
echo "Vendored Cargo sources ready. Use CARGO_HOME=$CARGO_HOME_DIR for the offline build."
