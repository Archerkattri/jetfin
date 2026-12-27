#!/usr/bin/env bash
# Stage kotlin-stdlib-2.2.20.jar for the offline APK build.
#
# packaging/android-tv/build.py fetches this exact file from Maven Central and
# verifies the same SHA-256. Maven Central is a trusted source; this helper only
# exists so an offline build has the jar already staged next to the source-built
# verifier AAR and libmpv archives.
#
# STATUS: NOT RUN in the preparation environment. Shell syntax checked with
# bash -n only. URL and digest match build.py.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$SCRIPT_DIR/../../.." && pwd)"
ARTIFACTS_DIR="${JETFIN_FDROID_ARTIFACTS:-$ROOT/target/fdroid/artifacts}"

NAME="kotlin-stdlib-2.2.20.jar"
URL="https://repo.maven.apache.org/maven2/org/jetbrains/kotlin/kotlin-stdlib/2.2.20/kotlin-stdlib-2.2.20.jar"
EXPECTED="8836ccffd3585fadda9901244b20d42901d2f3cd581058d8434e2ffabcf3a3e7"

sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | awk '{print $1}'
  else
    shasum -a 256 "$1" | awk '{print $1}'
  fi
}

command -v curl >/dev/null 2>&1 || { echo "error: curl is required" >&2; exit 1; }
mkdir -p "$ARTIFACTS_DIR"
target="$ARTIFACTS_DIR/$NAME"

if [[ -f "$target" && "$(sha256_of "$target")" == "$EXPECTED" ]]; then
  echo "Already staged and SHA-256-verified: $target"
  exit 0
fi

curl --fail --location --proto '=https' --tlsv1.2 --retry 3 -o "$target.part" "$URL"
actual="$(sha256_of "$target.part")"
if [[ "$actual" != "$EXPECTED" ]]; then
  rm -f "$target.part"
  echo "error: SHA-256 mismatch for $NAME: expected $EXPECTED, got $actual" >&2
  exit 1
fi
mv "$target.part" "$target"
echo "Staged $target ($EXPECTED)"
