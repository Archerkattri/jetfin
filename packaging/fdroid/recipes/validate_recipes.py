#!/usr/bin/env python3
"""Static validation for the Jetfin F-Droid source-build recipe and metadata.

This performs no network access, downloads no toolchains and does not build or
run any package. It checks file consistency, pinned hashes, YAML/TOML parsing,
Python syntax and (when available) shell syntax with bash -n.

The validator intentionally does not inspect Snap or Nix packaging; those are
tracked separately.
"""

from __future__ import annotations

import base64
import hashlib
import re
import shutil
import subprocess
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
PACKAGING = ROOT / "packaging"
RECIPES = PACKAGING / "fdroid" / "recipes"
ANDROID_TV = PACKAGING / "android-tv"

HEX64 = re.compile(r"^[0-9a-f]{64}$")
URL = re.compile(r"^https://.+")
SCRIPT_REF = re.compile(r"packaging/fdroid/recipes/[\w./-]+\.(?:sh|py)")
# Keep the reviewed source identity available without Git history in shallow CI.
DRAFT_VERSION = "1.0.15"
DRAFT_COMMIT = "d235dd6eaf4d1f8976c5e8a221ed8dcfbc528c08"


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def sha256_file(path: Path) -> str:
    return sha256_bytes(path.read_bytes())


def sri_from_hex(digest_hex: str) -> str:
    return "sha256-" + base64.b64encode(bytes.fromhex(digest_hex)).decode("ascii")


def load_sources(root: Path = ROOT) -> dict:
    path = root / "packaging" / "fdroid" / "recipes" / "sources.toml"
    with path.open("rb") as handle:
        return tomllib.load(handle)


def expected_version_code(version: str) -> int:
    major, minor, patch = (int(part) for part in version.split("."))
    return major * 1_000_000 + minor * 1_000 + patch


def check_sources_toml(root: Path = ROOT) -> list[str]:
    errors: list[str] = []
    try:
        sources = load_sources(root)
    except Exception as error:  # noqa: BLE001 - report any parse failure
        return [f"sources.toml failed to parse: {error}"]

    def walk(node, trail: str) -> None:
        if isinstance(node, dict):
            for key, value in node.items():
                walk(value, f"{trail}.{key}" if trail else key)
        elif isinstance(node, list):
            for index, value in enumerate(node):
                walk(value, f"{trail}[{index}]")
        elif isinstance(node, str):
            if trail.endswith("sha256") and not HEX64.fullmatch(node):
                errors.append(f"{trail}: not a lowercase 64-hex SHA-256: {node!r}")
            if (trail.endswith("url") or trail in {"upstream_repo", "harness_repo"}) and not URL.fullmatch(node):
                errors.append(f"{trail}: expected an https:// URL, got {node!r}")

    walk(sources, "")
    for section in ("release", "android_build", "verifier", "libmpv_android"):
        if section not in sources:
            errors.append(f"sources.toml missing [{section}]")

    pins = sources.get("libmpv_android", {}).get("source_pins", [])
    if len(pins) < 20:
        errors.append(f"expected the Android source pin set, found {len(pins)} entries")
    names = [pin.get("name") for pin in pins]
    for needed in ("mpv", "ffmpeg", "dav1d", "libplacebo", "libass", "mbedtls"):
        if needed not in names:
            errors.append(f"libmpv source_pins missing {needed}")
    if len(names) != len(set(names)):
        errors.append("duplicate names in libmpv_android.source_pins")
    for pin in pins:
        for field in ("name", "version", "url", "sha256"):
            if not pin.get(field):
                errors.append(f"source pin {pin.get('name', '?')} missing {field}")

    verifier_files = sources.get("verifier", {}).get("source_files", [])
    paths = [entry.get("path", "") for entry in verifier_files]
    for suffix in ("CertificateVerifier.kt", "network_security_config.xml", "AndroidManifest.xml"):
        if not any(path.endswith(suffix) for path in paths):
            errors.append(f"verifier.source_files missing a file ending {suffix}")
    return errors


def check_repo_cross_references(root: Path = ROOT) -> list[str]:
    errors: list[str] = []
    try:
        sources = load_sources(root)
    except Exception as error:  # noqa: BLE001
        return [f"sources.toml failed to parse: {error}"]

    verifier = sources["verifier"]
    release = sources["release"]
    android = sources["android_build"]
    mpv = sources["libmpv_android"]

    try:
        lock = tomllib.loads((root / "Cargo.lock").read_text(encoding="utf-8"))
        locked = {(pkg["name"], pkg["version"]): pkg.get("checksum") for pkg in lock["package"]}
        for name, version, checksum in (
            (verifier["crate"], verifier["crate_version"], verifier["crate_checksum"]),
            (verifier["shim_crate"], verifier["shim_version"], verifier["shim_checksum"]),
        ):
            if locked.get((name, version)) != checksum:
                errors.append(f"Cargo.lock mismatch for {name} {version}")
    except Exception as error:  # noqa: BLE001
        errors.append(f"could not verify Cargo.lock: {error}")

    try:
        cargo = tomllib.loads((root / "Cargo.toml").read_text(encoding="utf-8"))
        workspace_version = cargo["workspace"]["package"]["version"]
        if workspace_version != release["version"] and (
            release["version"] != DRAFT_VERSION or check_metadata_yaml(root)[0]
        ):
            errors.append(
                f"workspace version {workspace_version} does not match release.version {release['version']}"
            )
    except Exception as error:  # noqa: BLE001
        errors.append(f"could not verify Cargo.toml version: {error}")

    build_py_path = root / "packaging" / "android-tv" / "build.py"
    if not build_py_path.is_file():
        errors.append("packaging/android-tv/build.py not found")
    else:
        build_py = build_py_path.read_text(encoding="utf-8")
        needles = [
            f'VERIFIER_VERSION = "{verifier["shim_version"]}"',
            verifier["current_aar_sha256"],
            f'KOTLIN = "{verifier["kotlin_stdlib_name"]}"',
            verifier["kotlin_stdlib_sha256"],
            f'MPV = "{mpv["prebuilt_arm64_name"]}"',
            mpv["prebuilt_arm64_sha256"],
            f'MPV_ARMV7 = "{mpv["prebuilt_armv7_name"]}"',
            mpv["prebuilt_armv7_sha256"],
            f'ndk" / "{android["ndk_version"]}"',
            "aarch64-linux-android",
            "android-34",
            f'build-tools" / "{android["build_tools"]}"',
            '"unsigned": "-unsigned"',
            "def apk_filename(",
            "def cargo_rustc_args(profile, target, jobs, offline=False):",
        ]
        for needle in needles:
            if needle not in build_py:
                errors.append(f"build.py pin drift: expected text not found: {needle!r}")

    manifest_path = root / "packaging" / "android-tv" / "AndroidManifest.xml"
    if not manifest_path.is_file():
        errors.append("missing packaging/android-tv/AndroidManifest.xml")
    else:
        manifest_text = manifest_path.read_text(encoding="utf-8")
        for needle in (
            f'minSdkVersion="{android["min_sdk"]}"',
            f'targetSdkVersion="{android["target_sdk"]}"',
            f'package="{android["package_id"]}"',
        ):
            if needle not in manifest_text:
                errors.append(f"AndroidManifest.xml missing {needle!r}")

    distribution = root / "packaging" / "android-tv" / "DISTRIBUTION.md"
    if distribution.is_file():
        dist_text = distribution.read_text(encoding="utf-8")
        for needle in (
            "raw.githubusercontent.com",
            "rustls-platform-verifier-0.2.0.aar",
            "jason-yau/mpv-prebuilt",
        ):
            if needle not in dist_text:
                errors.append(f"DISTRIBUTION.md no longer mentions blocker reference {needle!r}")

    for relative in [
        "packaging/fdroid/org.jetfin.tv.yml",
        "packaging/fdroid/recipes/sources.toml",
        "packaging/fdroid/recipes/bootstrap_sources.sh",
        "packaging/fdroid/recipes/fetch_kotlin_stdlib.sh",
        "packaging/fdroid/recipes/vendor_cargo.sh",
        "packaging/fdroid/recipes/build_offline.py",
        "packaging/fdroid/recipes/proposed-build-metadata.yml",
        "packaging/fdroid/recipes/README.md",
        "packaging/fdroid/recipes/libmpv/build_libmpv_android.sh",
        "packaging/fdroid/recipes/verifier/build_verifier_aar.py",
        "packaging/fdroid/recipes/tests/test_recipes.py",
    ]:
        if not (root / relative).is_file():
            errors.append(f"missing {relative}")
    return errors


def check_metadata_yaml(root: Path = ROOT) -> tuple[list[str], list[str]]:
    errors: list[str] = []
    notes: list[str] = []
    paths = [
        root / "packaging" / "fdroid" / "org.jetfin.tv.yml",
        root / "packaging" / "fdroid" / "recipes" / "proposed-build-metadata.yml",
    ]
    try:
        import yaml  # type: ignore[import-not-found]
    except ModuleNotFoundError:
        return ["PyYAML required to verify F-Droid metadata"], notes
    try:
        sources = load_sources(root)
    except Exception as error:  # noqa: BLE001
        return [f"sources.toml failed to parse: {error}"], notes

    version = sources["release"]["version"]
    expected_code = expected_version_code(version)
    parsed_docs = []
    for path in paths:
        relative = path.relative_to(root).as_posix()
        if not path.is_file():
            errors.append(f"missing {relative}")
            continue
        try:
            doc = yaml.safe_load(path.read_text(encoding="utf-8"))
        except Exception as error:  # noqa: BLE001
            errors.append(f"{relative} failed to parse: {error}")
            continue
        if not isinstance(doc, dict):
            errors.append(f"{relative} top level is not a mapping")
            continue
        parsed_docs.append((relative, doc))
        if not isinstance(doc.get("Disabled"), str) or not doc["Disabled"].strip():
            errors.append(f"{relative} must be disabled at top level")
        if doc.get("CurrentVersion") != version:
            errors.append(f"{relative} CurrentVersion should be {version}")
        if type(doc.get("CurrentVersionCode")) is not int or doc["CurrentVersionCode"] != expected_code:
            errors.append(f"{relative} CurrentVersionCode should be {expected_code}")
        builds = doc.get("Builds")
        if not isinstance(builds, list) or len(builds) != 1 or not isinstance(builds[0], dict):
            errors.append(f"{relative} must contain exactly one build")
            continue
        build = builds[0]
        if build.get("versionName") != version:
            errors.append(f"{relative} versionName differs from release.version {version}")
        if type(build.get("versionCode")) is not int or build["versionCode"] != expected_code:
            errors.append(f"{relative} versionCode should be {expected_code}")
        if not isinstance(build.get("disable"), str) or not build["disable"].strip():
            errors.append(f"{relative} build entry lacks disable reason")
        if build.get("subdir"):
            errors.append(f"{relative} should run from the repo root (remove subdir)")
        commit = build.get("commit")
        if not isinstance(commit, str) or not re.fullmatch(r"[0-9a-f]{40}", commit):
            errors.append(f"{relative} commit must be a full 40-hex SHA")
        elif (version == DRAFT_VERSION) != (commit == DRAFT_COMMIT):
            errors.append(f"{relative} {DRAFT_VERSION} must pair with commit {DRAFT_COMMIT}")
        expected_output = f"target/android-tv/Jetfin-TV-{version}-arm64-v8a-unsigned.apk"
        if build.get("output") != expected_output:
            errors.append(f"{relative} output should be {expected_output}")
        prebuild = build.get("prebuild", [])
        build_commands = build.get("build", [])
        if isinstance(prebuild, str):
            prebuild = [prebuild]
        if isinstance(build_commands, str):
            build_commands = [build_commands]
        if not isinstance(prebuild, list) or not isinstance(build_commands, list):
            errors.append(f"{relative} prebuild/build must be a list or string of commands")
            continue
        all_commands = [str(command) for command in [*prebuild, *build_commands]]
        text = "\n".join(all_commands)
        for required in (
            "packaging/fdroid/recipes/bootstrap_sources.sh",
            "packaging/fdroid/recipes/fetch_kotlin_stdlib.sh",
            "packaging/fdroid/recipes/vendor_cargo.sh",
            "packaging/fdroid/recipes/libmpv/build_libmpv_android.sh",
            "packaging/fdroid/recipes/verifier/build_verifier_aar.py",
            "packaging/fdroid/recipes/build_offline.py",
            "CARGO_HOME=",
            "--signing unsigned",
            "--offline",
        ):
            if required not in text:
                errors.append(f"{relative} missing recipe command text {required!r}")
        for forbidden in ("--signing debug", "--signing release"):
            if forbidden in text:
                errors.append(f"{relative} must not use {forbidden!r}")
        for script in sorted(set(SCRIPT_REF.findall(text))):
            if not (root / script).is_file():
                errors.append(f"{relative} references missing script {script}")
        for script in sorted(set(SCRIPT_REF.findall(str(doc.get("sudo", ""))))):
            if not (root / script).is_file():
                errors.append(f"{relative} references missing script {script}")

    if len(parsed_docs) == 2 and parsed_docs[0][1] != parsed_docs[1][1]:
        errors.append("org.jetfin.tv.yml and proposed-build-metadata.yml differ; keep them parsed-equal")
    notes.append("F-Droid metadata not linted or built with fdroidserver/fdroid build")
    return errors, notes


def check_python_syntax() -> list[str]:
    errors: list[str] = []
    targets = [
        *sorted(RECIPES.rglob("*.py")),
        ANDROID_TV / "build.py",
        ANDROID_TV / "test_build.py",
    ]
    for path in targets:
        try:
            compile(path.read_text(encoding="utf-8"), str(path), "exec")
        except SyntaxError as error:
            errors.append(f"{path.relative_to(ROOT)}: {error}")
    return errors


def check_shell_syntax() -> tuple[list[str], list[str]]:
    errors: list[str] = []
    notes: list[str] = []
    bash = shutil.which("bash")
    scripts = sorted(RECIPES.rglob("*.sh"))
    if bash is None:
        return [], ["bash not found: recipe shell scripts not checked with bash -n"]
    for script in scripts:
        if not script.is_file():
            errors.append(f"missing shell script {script.relative_to(ROOT)}")
            continue
        completed = subprocess.run(
            [bash, "-n", script.relative_to(ROOT).as_posix()],
            cwd=ROOT,
            capture_output=True,
            text=True,
            check=False,
        )
        if completed.returncode != 0:
            errors.append(f"bash -n failed for {script.relative_to(ROOT)}: {completed.stderr.strip()}")
    return errors, notes


def main() -> int:
    results: list[tuple[str, str, str]] = []

    def record(name: str, errors: list[str], notes: list[str] | None = None) -> None:
        if errors:
            for error in errors:
                results.append((name, "FAIL", error))
        else:
            results.append((name, "PASS", "static checks passed"))
        for note in notes or []:
            results.append((name, "SKIP", note))

    record("sources.toml pins", check_sources_toml())
    record("repo cross-references", check_repo_cross_references())
    meta_errors, meta_notes = check_metadata_yaml()
    record("F-Droid metadata", meta_errors, meta_notes)
    record("python syntax", check_python_syntax())
    shell_errors, shell_notes = check_shell_syntax()
    record("shell syntax", shell_errors, shell_notes)

    failed = 0
    for name, status, message in results:
        print(f"{status:4}  [{name}] {message}")
        if status == "FAIL":
            failed += 1
    print()
    print(
        f"STATIC VALIDATION SUMMARY: {sum(1 for r in results if r[1] == 'PASS')} passed, "
        f"{failed} failed, {sum(1 for r in results if r[1] == 'SKIP')} notes; "
        "no package build, no network, no toolchain execution."
    )
    return 1 if failed else 0


if __name__ == "__main__":
    raise SystemExit(main())
