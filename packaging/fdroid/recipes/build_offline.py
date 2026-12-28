#!/usr/bin/env python3
"""Run the Android TV build pipeline with SHA-256-verified local artifacts.

packaging/android-tv/build.py downloads four external artifacts from the network:
  * rustls-platform-verifier-0.2.0.aar       (raw.githubusercontent.com; F-Droid blocker)
  * kotlin-stdlib-2.2.20.jar                 (Maven Central)
  * libmpv-0.41.0-android-arm64-lgpl-20260906162952.tar.gz
                                             (GitHub prebuilt; F-Droid blocker)
  * default-armeabi-v7a.jar                  (GitHub prebuilt; universal builds only)

This wrapper loads build.py as a module and replaces only its module-level
`fetch()` function. Every requested artifact must already exist in the staging
directory and be listed (with its digest) in <artifacts>/SHA256SUMS. The wrapper
never falls back to urllib/network access, and it does not modify build.py.

The rebuilt verifier AAR and libmpv archives intentionally differ byte-for-byte
from the upstream prebuilts embedded as constants in build.py, so the wrapper
trusts SHA256SUMS generated from the recipe build logs instead of build.py's
hardcoded digests for those files.

The wrapper injects `--offline`, `--artifact-dir <artifacts>` and
`--signing unsigned` unless already supplied, and refuses any other signing
mode. F-Droid's buildserver expects an unsigned aligned release APK and signs
it with the F-Droid key; the owner release key is never used here.

Example:
  python3 packaging/fdroid/recipes/build_offline.py \
    --artifacts target/fdroid/artifacts \
    --sdk "$ANDROID_HOME" --java-home "$JAVA_HOME" \
    --profile release --signing unsigned --abi arm64-v8a

STATUS: helper logic unit-tested only; not yet run through an actual APK build.
"""

from __future__ import annotations

import argparse
import hashlib
import importlib.util
import os
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
DEFAULT_ARTIFACTS = ROOT / "target" / "fdroid" / "artifacts"
DEFAULT_BUILD_SCRIPT = ROOT / "packaging" / "android-tv" / "build.py"
HEX64 = re.compile(r"^[0-9a-f]{64}$")


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        while chunk := handle.read(1024 * 1024):
            digest.update(chunk)
    return digest.hexdigest()


def load_sha256sums(path: Path) -> dict[str, str]:
    """Parse sha256sum text output into {bare filename: lowercase hex digest}."""
    sums: dict[str, str] = {}
    if not path.is_file():
        raise ValueError(f"missing checksum manifest: {path}")
    for line_number, raw in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
        line = raw.strip()
        if not line or line.startswith("#"):
            continue
        parts = line.split()
        if len(parts) < 2:
            raise ValueError(f"{path}:{line_number}: expected '<sha256>  <filename>'")
        digest = parts[0].lower()
        name = parts[-1]
        if name.startswith("*"):
            name = name[1:]
        if not HEX64.fullmatch(digest):
            raise ValueError(f"{path}:{line_number}: not a SHA-256 digest: {parts[0]!r}")
        if "/" in name or "\\" in name or name in (".", ".."):
            raise ValueError(f"{path}:{line_number}: artifact name must be a bare filename: {name!r}")
        if name in sums and sums[name] != digest:
            raise ValueError(f"{path}:{line_number}: conflicting digests for {name}")
        sums[name] = digest
    if not sums:
        raise ValueError(f"{path}: no checksum entries found")
    return sums


def make_offline_fetch(artifacts_dir: Path, sums: dict[str, str]):
    """Create a drop-in replacement for build.py's fetch(name, url, digest, ...)."""

    def fetch(
        name: str,
        url: str,
        digest: str,
        *,
        artifact_dir: Path | None = None,
        cache: Path | None = None,
        offline: bool = False,
    ) -> Path:
        # Never use url or build.py's hardcoded prebuilt digests: this adapter is
        # deliberately network-free and trusts only the staged SHA256SUMS file.
        del url, digest, artifact_dir, cache, offline
        if name not in sums:
            raise ValueError(
                f"offline artifact {name} has no entry in {artifacts_dir / 'SHA256SUMS'}; "
                "stage it and regenerate SHA256SUMS"
            )
        target = artifacts_dir / name
        if not target.is_file():
            raise ValueError(f"staged offline artifact is missing: {target}")
        actual = sha256_file(target)
        expected = sums[name]
        if actual != expected:
            raise ValueError(
                f"SHA-256 mismatch for staged {name}: expected {expected}, got {actual}"
            )
        return target

    return fetch


def augment_build_args(forwarded: list[str], artifacts_dir: Path) -> list[str]:
    """Force offline, staged-artifact, unsigned build.py arguments.

    build.py supports --offline/--artifact-dir natively, but its module constants
    still pin the upstream prebuilt digests. The replaced fetch() verifies the
    source-built artifacts using SHA256SUMS; forcing these flags also makes each
    cargo invocation run with --offline and keeps output unsigned for F-Droid.
    """
    args = list(forwarded)
    signing = None
    index = 0
    while index < len(args):
        token = args[index]
        if token == "--signing":
            if index + 1 >= len(args):
                raise ValueError("--signing requires a value")
            signing = args[index + 1]
            index += 2
            continue
        if token.startswith("--signing="):
            signing = token.split("=", 1)[1]
        index += 1
    if signing is None:
        args.extend(["--signing", "unsigned"])
    elif signing != "unsigned":
        raise ValueError(
            f"offline F-Droid recipe requires --signing unsigned, got {signing!r}"
        )
    if "--offline" not in args:
        args.append("--offline")
    if "--artifact-dir" not in args and not any(
        token.startswith("--artifact-dir=") for token in args
    ):
        args.extend(["--artifact-dir", str(artifacts_dir)])
    return args


def load_build_module(build_script: Path):
    if not build_script.is_file():
        raise ValueError(f"Android build script not found: {build_script}")
    spec = importlib.util.spec_from_file_location("jetfin_android_tv_build", build_script)
    if spec is None or spec.loader is None:
        raise ValueError(f"cannot load module from {build_script}")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def verify_all_staged(artifacts_dir: Path, sums: dict[str, str]) -> None:
    for name, expected in sorted(sums.items()):
        target = artifacts_dir / name
        if not target.is_file():
            raise ValueError(f"staged offline artifact is missing: {target}")
        actual = sha256_file(target)
        if actual != expected:
            raise ValueError(
                f"SHA-256 mismatch for staged {name}: expected {expected}, got {actual}"
            )
        print(f"OK {name} sha256 {expected}")


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Run packaging/android-tv/build.py with staged, checksum-verified local artifacts.",
        epilog=(
            "All unrecognized options are forwarded to packaging/android-tv/build.py "
            "(--sdk, --java-home, --abi, --profile, --signing, ...)."
        ),
        allow_abbrev=False,
    )
    parser.add_argument(
        "--artifacts",
        type=Path,
        default=Path(os.environ.get("JETFIN_FDROID_ARTIFACTS", str(DEFAULT_ARTIFACTS))),
        help="directory with staged artifacts and SHA256SUMS",
    )
    parser.add_argument(
        "--build-script",
        type=Path,
        default=DEFAULT_BUILD_SCRIPT,
        help="path to packaging/android-tv/build.py",
    )
    parser.add_argument(
        "--check-staged",
        action="store_true",
        help="verify every SHA256SUMS entry and exit without building",
    )
    args, forwarded = parser.parse_known_args(argv)

    artifacts_dir = args.artifacts.expanduser().resolve()
    build_script = args.build_script.expanduser().resolve()
    try:
        sums = load_sha256sums(artifacts_dir / "SHA256SUMS")
        if args.check_staged:
            verify_all_staged(artifacts_dir, sums)
            return 0
        forwarded = augment_build_args(forwarded, artifacts_dir)
        module = load_build_module(build_script)
        module.fetch = make_offline_fetch(artifacts_dir, sums)
    except ValueError as error:
        print(f"error: {error}", file=sys.stderr)
        return 1

    # build.py parses sys.argv in main(). Forward the augmented CLI to it and
    # restore our own argv afterward so importing callers/tests stay clean.
    original_argv = sys.argv
    sys.argv = [str(build_script), *forwarded]
    try:
        module.main()
    except SystemExit as exit_error:
        code = exit_error.code
        if code in (None, 0):
            return 0
        if isinstance(code, int):
            return code
        print(code, file=sys.stderr)
        return 1
    finally:
        sys.argv = original_argv
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
