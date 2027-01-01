#!/usr/bin/env python3
"""Build a debug-signed, unsigned, or owner-signed Jetfin Android TV APK."""

import argparse
import hashlib
import os
import platform
import re
import subprocess
import sys
import tarfile
import tempfile
import tomllib
import urllib.request
import xml.etree.ElementTree as ET
import zipfile
from pathlib import Path

from PIL import Image, ImageDraw, ImageFont

ROOT = Path(__file__).resolve().parents[2]
PACKAGE = Path(__file__).resolve().parent
ANDROID_NS = "{http://schemas.android.com/apk/res/android}"
MIN_API = ET.parse(PACKAGE / "AndroidManifest.xml").find("uses-sdk").attrib[
    f"{ANDROID_NS}minSdkVersion"
]
CACHE = ROOT / "target" / "android-tv"
VERIFIER_VERSION = "0.2.0"
VERIFIER = f"rustls-platform-verifier-{VERIFIER_VERSION}.aar"
MAVEN = (
    "https://raw.githubusercontent.com/rustls/rustls-platform-verifier/"
    "maven-archive/android-release-support/maven/org/rustls/rustls-platform-verifier"
)
KOTLIN = "kotlin-stdlib-2.2.20.jar"
MPV = "libmpv-0.41.0-android-arm64-lgpl-20260906162952.tar.gz"
MPV_RELEASE = "https://github.com/jason-yau/mpv-prebuilt/releases/tag/20260906162952"
MPV_ARMV7 = "default-armeabi-v7a.jar"
MPV_ARMV7_RELEASE = "https://github.com/media-kit/libmpv-android-video-build/releases/tag/v1.1.11"
MPV_ARMV7_SHA256 = "a9926cb4f8f42032769d411390b812f08a10a8048c67518e1e325803468da047"
MPV_X64 = "default-x86_64.jar"
MPV_X64_SHA256 = "afe9aed06498a04b9b9655b0ad812dd29f864dcb6f735ab7df3900082bcb713d"

RELEASE_ABIS = ("arm64-v8a", "armeabi-v7a", "universal")
ABI_SPECS = {
    "arm64-v8a": {
        "rust_target": "aarch64-linux-android",
        "clang_prefix": "aarch64-linux-android",
        "page_size_16k": True,
    },
    "armeabi-v7a": {
        "rust_target": "armv7-linux-androideabi",
        "clang_prefix": "armv7a-linux-androideabi",
        "page_size_16k": False,
    },
    "x86_64": {
        "rust_target": "x86_64-linux-android",
        "clang_prefix": "x86_64-linux-android",
        "page_size_16k": True,
    },
}


def target_abis(abi):
    """Expand an --abi choice into the concrete Android ABI directories it packages."""
    if abi == "universal":
        return ("arm64-v8a", "armeabi-v7a")
    if abi in ABI_SPECS:
        return (abi,)
    raise ValueError(f"Unsupported Android ABI: {abi!r}")

# Keep these aligned with AndroidManifest.xml, JetfinActivity.java and the JNI symbol
# Java_org_jetfin_tv_JetfinActivity_requestNativeShutdown. Changing the application ID
# or signing certificate creates a different Android app and loses access to its data.
APP_ID = "org.jetfin.tv"
TV_PREVIEW_ID = APP_ID + ".preview"
VERSION_CODE_LIMIT = 2_100_000_000
VERSION_PATTERN = re.compile(r"^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$")

# Passwords are read by apksigner from the child environment, never from argv.
KEYSTORE_ENV = "JETFIN_ANDROID_KEYSTORE"
KEY_ALIAS_ENV = "JETFIN_ANDROID_KEY_ALIAS"
KEYSTORE_PASSWORD_ENV = "JETFIN_ANDROID_KEYSTORE_PASSWORD"
KEY_PASSWORD_ENV = "JETFIN_ANDROID_KEY_PASSWORD"
EXPECTED_CERT_ENV = "JETFIN_ANDROID_CERT_SHA256"
CARGO_JOBS_ENV = "JETFIN_ANDROID_CARGO_JOBS"
ARTIFACT_DIR_ENV = "JETFIN_ANDROID_ARTIFACT_DIR"
CARGO_NET_OFFLINE_ENV = "CARGO_NET_OFFLINE"

MAX_DOWNLOAD_BYTES = 512 * 1024 * 1024


def sha256_file(path):
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        while chunk := handle.read(1024 * 1024):
            digest.update(chunk)
    return digest.hexdigest()


def tool_environment(env, *, owner_signing=False):
    """Keep signing credentials out of Cargo build scripts and other SDK tools."""
    child = env.copy()
    child.pop("JETFIN_ANDROID_KEYSTORE_BASE64", None)
    if not owner_signing:
        for name in (KEYSTORE_ENV, KEY_ALIAS_ENV, KEYSTORE_PASSWORD_ENV, KEY_PASSWORD_ENV):
            child.pop(name, None)
    return child


def resolve_artifact_dir(value=None, env=None):
    """Resolve an optional local artifact directory from an argument or environment."""
    env = os.environ if env is None else env
    raw = value if value is not None else env.get(ARTIFACT_DIR_ENV)
    if raw is None or str(raw).strip() == "":
        return None
    path = Path(raw).expanduser().resolve()
    if not path.is_dir():
        raise ValueError(f"Android artifact directory does not exist: {path}")
    return path


def resolve_offline(flag=False, env=None):
    """Honor --offline and Cargo's CARGO_NET_OFFLINE setting for downloads and Cargo."""
    if flag:
        return True
    env = os.environ if env is None else env
    value = env.get(CARGO_NET_OFFLINE_ENV, "").strip().lower()
    if value in ("", "false", "0", "no"):
        return False
    if value in ("true", "1", "yes"):
        return True
    raise ValueError(f"{CARGO_NET_OFFLINE_ENV} must be true or false, got {value!r}")


def fetch(name, url, digest, *, artifact_dir=None, cache=None, offline=False):
    """Return a SHA-256-verified artifact from cache, a local directory, or the network."""
    cache = CACHE if cache is None else Path(cache)
    target = cache / name
    if target.is_file() and sha256_file(target) == digest:
        return target
    if artifact_dir is not None:
        local = Path(artifact_dir) / name
        if local.is_file():
            if sha256_file(local) != digest:
                raise ValueError(f"SHA-256 mismatch for local artifact {local}")
            return local
    if offline:
        searched = [str(target)]
        if artifact_dir is not None:
            searched.append(str(Path(artifact_dir) / name))
        raise ValueError(
            f"Offline mode: {name} was not found with the expected SHA-256 in "
            f"{', '.join(searched)}"
        )
    cache.mkdir(parents=True, exist_ok=True)
    hasher = hashlib.sha256()
    total = 0
    with tempfile.NamedTemporaryFile(dir=cache, delete=False) as part:
        temporary = Path(part.name)
        try:
            with urllib.request.urlopen(url, timeout=60) as response:
                while chunk := response.read(1024 * 1024):
                    total += len(chunk)
                    if total > MAX_DOWNLOAD_BYTES:
                        raise ValueError(f"{name} exceeds {MAX_DOWNLOAD_BYTES} byte limit")
                    hasher.update(chunk)
                    part.write(chunk)
        except Exception:
            part.close()
            temporary.unlink(missing_ok=True)
            raise
    try:
        if hasher.hexdigest() != digest:
            raise ValueError(f"SHA-256 mismatch for {name}")
        temporary.replace(target)
    finally:
        temporary.unlink(missing_ok=True)
    return target


def version_code(version):
    """Map a stable workspace SemVer to an increasing Android versionCode.

    Legacy preview APKs used major * 10000 + minor * 100 + patch (1.0.11 => 10011).
    The wider formula is strictly larger for every release and leaves room for 1000
    minor and 1000 patch releases per major version. Production refuses prerelease
    versions because SemVer prerelease identifiers do not have a stable integer order.
    """
    match = VERSION_PATTERN.fullmatch(version)
    if match is None:
        raise ValueError(f"Android TV version must be stable SemVer X.Y.Z, got {version!r}")
    major, minor, patch = (int(part) for part in match.groups())
    if major > 2099 or minor > 999 or patch > 999:
        raise ValueError(
            f"Version {version} is outside the monotonic versionCode range "
            "(major <= 2099, minor <= 999, patch <= 999)"
        )
    code = major * 1_000_000 + minor * 1_000 + patch
    if not 1 <= code <= VERSION_CODE_LIMIT:
        raise ValueError(f"Version {version} maps to invalid Android versionCode {code}")
    return code


def phone_preview_code(version, signing_mode, profile="dev"):
    """Keep development builds out of the stable TV update sequence."""
    if signing_mode != "debug":
        raise ValueError("Phone previews require debug signing")
    if profile != "dev":
        raise ValueError("Phone previews require the dev profile")
    return preview_code(version)


def preview_code(version):
    match = re.fullmatch(r"([0-9]+[.][0-9]+[.][0-9]+)-dev[.]([1-9][0-9]?)", version)
    if match is None:
        raise ValueError("Previews require a dev.1 through dev.99 version")
    code = version_code(match.group(1)) * 100 + int(match.group(2))
    if code > VERSION_CODE_LIMIT:
        raise ValueError("Preview versionCode is out of range")
    return code


def preview_manifest(work, *, phone=False):
    """Give the preview its own app data and launcher while retaining the JNI class."""
    ns = "http://schemas.android.com/apk/res/android"
    ET.register_namespace("android", ns)
    key = "{" + ns + "}"
    tree = ET.parse(PACKAGE / "AndroidManifest.xml")
    root = tree.getroot()
    root.set("package", "org.jetfin.handheld.preview" if phone else TV_PREVIEW_ID)
    app = root.find("application")
    app.set(key + "label", "Jetfin Preview")
    activity = app.find("activity")
    activity.set(key + "name", APP_ID + ".JetfinActivity")
    if phone:
        for feature in root.findall("uses-feature"):
            name = feature.get(key + "name")
            if name in {"android.software.leanback", "android.hardware.touchscreen"}:
                feature.set(key + "required", str(name == "android.hardware.touchscreen").lower())
        activity.find("intent-filter/category").set(key + "name", "android.intent.category.LAUNCHER")
    dest = work / "AndroidManifest.xml"
    tree.write(dest, encoding="utf-8", xml_declaration=True)
    return dest


def is_qa_emulator_build(version, abi, signing):
    """Local dev emulator APKs use a separate, debuggable package."""
    return signing == "debug" and abi == "x86_64" and "-dev." in version


def is_signed_tv_preview(version, abi, signing):
    return signing == "release" and abi in RELEASE_ABIS and "-dev." in version


def tv_version_code(version, abi, signing):
    if is_qa_emulator_build(version, abi, signing) or is_signed_tv_preview(version, abi, signing):
        return preview_code(version)
    return version_code(version)


def cargo_jobs(env):
    """Limit concurrent rustc processes on memory-constrained build hosts."""
    value = env.get(CARGO_JOBS_ENV, "2")
    if re.fullmatch(r"[1-9][0-9]*", value) is None:
        raise ValueError(f"{CARGO_JOBS_ENV} must be a positive integer, got {value!r}")
    return value


def cargo_rustc_args(profile, target, jobs, offline=False):
    """Build the per-target cargo rustc command, optionally enforcing offline mode."""
    args = [
        "cargo", "rustc", "--locked", "-p", "egui-gl-host-proof", "--lib",
        "--target", target, "--profile", profile, "-j", jobs,
    ]
    if offline:
        args.append("--offline")
    return args


def strip_flag(profile):
    """Strip all symbols for release APKs; keep symbols for dev debugging."""
    return "--strip-all" if profile == "release" else "--strip-debug"


def apply_release_build_env(env, profile):
    """Optimize release Android TV builds for size without changing Cargo.toml."""
    if profile == "release":
        env.setdefault("CARGO_PROFILE_RELEASE_OPT_LEVEL", "s")
    return env


def apk_compresslevel(profile):
    """Use maximum deflate compression for release APKs."""
    return 9 if profile == "release" else None


def normalize_fingerprint(value):
    fingerprint = value.replace(":", "").strip().lower()
    if re.fullmatch(r"[0-9a-f]{64}", fingerprint) is None:
        raise ValueError("Expected signer SHA-256 must be 64 hexadecimal digits")
    return fingerprint


def check_manifest():
    manifest = ET.parse(PACKAGE / "AndroidManifest.xml").getroot()
    if manifest.attrib.get("package") != APP_ID:
        raise ValueError(f"AndroidManifest.xml package must remain {APP_ID}")


OUTPUT_SUFFIXES = {
    "debug": "-debug",
    "unsigned": "-unsigned",
    "release": "",
}


def output_suffix(signing_mode):
    """Return the output filename suffix for a validated signing mode."""
    try:
        return OUTPUT_SUFFIXES[signing_mode]
    except KeyError as error:
        raise ValueError(f"Unknown signing mode: {signing_mode}") from error


def apk_filename(version, abi, signing_mode):
    """Return the target/android-tv APK filename for a build configuration."""
    return f"Jetfin-TV-{version}-{abi}{output_suffix(signing_mode)}.apk"


def resolve_signing(
    mode,
    profile,
    abi,
    keystore=None,
    key_alias=None,
    expected_sha256=None,
    env=None,
    root=ROOT,
):
    """Validate signing inputs without ever placing a password in argv or a file."""
    env = os.environ if env is None else env
    if mode in ("debug", "unsigned"):
        if keystore is not None or key_alias is not None or expected_sha256 is not None:
            raise ValueError(
                "--keystore, --key-alias and --expected-signer-sha256 require --signing release"
            )
        return {"mode": mode}

    if mode != "release":
        raise ValueError(f"Unknown signing mode: {mode}")
    if profile != "release":
        raise ValueError("--signing release requires --profile release")
    if abi not in RELEASE_ABIS:
        raise ValueError(
            f"--signing release supports only {', '.join(RELEASE_ABIS)} (they bundle libmpv)"
        )

    keystore = keystore or env.get(KEYSTORE_ENV)
    if not keystore:
        raise ValueError(f"--signing release requires --keystore or {KEYSTORE_ENV}")
    keystore_path = Path(keystore).expanduser().resolve()
    if not keystore_path.is_file():
        raise ValueError(f"Signing keystore does not exist: {keystore_path}")
    try:
        keystore_path.relative_to(root.resolve())
    except ValueError:
        pass
    else:
        raise ValueError("The release keystore must be stored outside the repository checkout")

    alias = key_alias or env.get(KEY_ALIAS_ENV)
    if not alias:
        raise ValueError(f"--signing release requires --key-alias or {KEY_ALIAS_ENV}")
    if not env.get(KEYSTORE_PASSWORD_ENV):
        raise ValueError(f"--signing release requires {KEYSTORE_PASSWORD_ENV} in the environment")

    expected = expected_sha256 or env.get(EXPECTED_CERT_ENV)
    if expected:
        expected = normalize_fingerprint(expected)
    else:
        expected = None

    return {
        "mode": "release",
        "keystore": str(keystore_path),
        "alias": alias,
        "key_password_env": (
            KEY_PASSWORD_ENV if env.get(KEY_PASSWORD_ENV) else KEYSTORE_PASSWORD_ENV
        ),
        "expected_sha256": expected,
    }


APP_BACKGROUND = "#0A0A0C"
NETWORK_SECURITY_CONFIG = """<?xml version="1.0" encoding="utf-8"?>
<network-security-config>
    <base-config cleartextTrafficPermitted="true">
        <trust-anchors>
            <certificates src="system" />
        </trust-anchors>
    </base-config>
</network-security-config>
"""


def make_network_security_config(res):
    xml = res / "xml"
    xml.mkdir(parents=True, exist_ok=True)
    (xml / "network_security_config.xml").write_text(NETWORK_SECURITY_CONFIG, encoding="utf-8")


def make_resources(res):
    drawables = res / "drawable-xhdpi"
    drawables.mkdir(parents=True)
    icon = Image.frombytes("RGBA", (128, 128), (ROOT / "packaging/icons/kattri-128.rgba").read_bytes())
    icon.save(drawables / "icon.png")
    banner = Image.new("RGB", (320, 180), "#101117")
    logo = icon.resize((76, 76), Image.Resampling.LANCZOS)
    banner.paste(logo, (32, 52), logo)
    font = ImageFont.truetype(str(ROOT / "assets/fonts/Inter.ttf"), 46)
    ImageDraw.Draw(banner).text((124, 90), "Jetfin", font=font, fill="white", anchor="lm")
    banner.save(drawables / "banner.png")
    make_network_security_config(res)
    values = res / "values"
    values.mkdir()
    (values / "colors.xml").write_text(
        '<?xml version="1.0" encoding="utf-8"?>\n'
        "<resources>\n"
        f'    <color name="jetfin_background">{APP_BACKGROUND}</color>\n'
        "</resources>\n",
        encoding="utf-8",
    )
    # Match the native egui background before the first frame and on Android 12+ splash.
    style = (
        '<?xml version="1.0" encoding="utf-8"?>\n'
        "<resources>\n"
        '    <style name="JetfinTheme" parent="@android:style/Theme.Material.NoActionBar.Fullscreen">\n'
        '        <item name="android:windowBackground">@color/jetfin_background</item>\n'
        '        <item name="android:colorBackground">@color/jetfin_background</item>\n'
        "    </style>\n"
        "</resources>\n"
    )
    (values / "styles.xml").write_text(style, encoding="utf-8")
    values_v31 = res / "values-v31"
    values_v31.mkdir()
    (values_v31 / "styles.xml").write_text(
        '<?xml version="1.0" encoding="utf-8"?>\n'
        "<resources>\n"
        '    <style name="JetfinTheme" parent="@android:style/Theme.Material.NoActionBar.Fullscreen">\n'
        '        <item name="android:windowBackground">@color/jetfin_background</item>\n'
        '        <item name="android:colorBackground">@color/jetfin_background</item>\n'
        '        <item name="android:windowSplashScreenBackground">@color/jetfin_background</item>\n'
        "    </style>\n"
        "</resources>\n",
        encoding="utf-8",
    )


def verify_notice_freshness(root=ROOT):
    """Verify the packaged NOTICE and, when present, its local Markdown mirror."""
    lock = {
        (pkg["name"], pkg["version"])
        for pkg in tomllib.loads((root / "Cargo.lock").read_text("utf-8"))["package"]
        if "source" in pkg
    }
    row_re = re.compile(r"^\| ([^\s|]+) \| ([0-9][^\s|]*) \|", re.M)
    notice_pairs = set(row_re.findall((root / "NOTICE").read_text("utf-8")))
    mirror = root / "THIRD_PARTY_LICENSES.md"
    if mirror.exists() and notice_pairs != set(row_re.findall(mirror.read_text("utf-8"))):
        raise ValueError("NOTICE and THIRD_PARTY_LICENSES.md tables differ; run scripts/update_notices.py")
    missing = sorted(lock - notice_pairs)
    stale = sorted(notice_pairs - lock)
    if missing or stale:
        raise ValueError(
            f"NOTICE is out of sync with Cargo.lock (missing={len(missing)}, stale={len(stale)}); "
            "run scripts/update_notices.py"
        )


def media_kit_inputs(abi, signing_mode, emulator_playback):
    if emulator_playback:
        if abi != "x86_64" or signing_mode != "debug":
            raise ValueError("--emulator-playback requires --abi x86_64 --signing debug")
        return ("x86_64", MPV_X64, MPV_X64_SHA256, "x86_64")
    if "armeabi-v7a" in target_abis(abi):
        return ("armeabi-v7a", MPV_ARMV7, MPV_ARMV7_SHA256, "armv7")
    return None


def add_media_kit(apk, jar, inputs):
    abi, _, _, license_dir = inputs
    entry = f"lib/{abi}/libmpv.so"
    with zipfile.ZipFile(jar) as archive:
        if entry not in archive.namelist():
            raise ValueError(f"The pinned {abi} archive does not contain {entry}")
        apk.writestr(entry, archive.read(entry))
    apk.writestr(
        f"assets/licenses/libmpv-{license_dir}/source.txt",
        MPV_ARMV7_RELEASE + "\n"
        "Flavor: default (MIT + LGPL; media-kit/libmpv-android-video-build)\n",
    )


def package(sdk, java, abi, profile, signing, *, artifact_dir=None, offline=False, ndk_root=None,
            emulator_playback=False, phone_preview=False):
    media_kit = media_kit_inputs(abi, signing["mode"], emulator_playback)
    check_manifest()
    verify_notice_freshness(ROOT)
    CACHE.mkdir(parents=True, exist_ok=True)
    version = tomllib.loads((ROOT / "Cargo.toml").read_text("utf-8"))["workspace"]["package"]["version"]
    code = (
        phone_preview_code(version, signing["mode"], profile)
        if phone_preview
        else tv_version_code(version, abi, signing["mode"])
    )
    packages = tomllib.loads((ROOT / "Cargo.lock").read_text("utf-8"))["package"]
    if not any(p["name"] == "rustls-platform-verifier-android" and p["version"] == VERIFIER_VERSION
               for p in packages):
        raise ValueError("Update the pinned Android TLS verifier to match Cargo.lock")

    fetch_options = {"artifact_dir": artifact_dir, "offline": offline}
    verifier = fetch(VERIFIER, f"{MAVEN}/{VERIFIER_VERSION}/{VERIFIER}",
                     "aa021794230fbc2f0be355999e2cf67398dd563de066a2e17001ffbd0b69101b",
                     **fetch_options)
    kotlin = fetch(KOTLIN, f"https://repo.maven.apache.org/maven2/org/jetbrains/kotlin/"
                           f"kotlin-stdlib/2.2.20/{KOTLIN}",
                   "8836ccffd3585fadda9901244b20d42901d2f3cd581058d8434e2ffabcf3a3e7",
                   **fetch_options)
    abis = target_abis(abi)
    mpv_arm64 = None
    if "arm64-v8a" in abis:
        mpv_arm64 = fetch(MPV, MPV_RELEASE.replace("/tag/", "/download/") + "/" + MPV,
                          "6a3bbe267fce5893babaf39a03346cabd4e3bc2a57c5c1a402f879bf774b6993",
                          **fetch_options)
    if media_kit:
        _, filename, digest, _ = media_kit
        mpv_jar = fetch(
            filename,
            MPV_ARMV7_RELEASE.replace("/tag/", "/download/") + "/" + filename,
            digest,
            **fetch_options,
        )

    windows = os.name == "nt"
    tools = sdk / "build-tools" / "36.1.0"
    platform_jar = sdk / "platforms" / "android-34" / "android.jar"

    def sdk_tool(name, jvm=False):
        suffix = (".bat" if jvm else ".exe") if windows else ""
        return tools / (name + suffix)

    env = os.environ.copy()
    env["JAVA_HOME"] = str(java)
    env["PATH"] = str(java / "bin") + os.pathsep + env.get("PATH", "")

    def run(*args, capture=False, owner_signing=False):
        completed = subprocess.run(
            [str(x) for x in args],
            cwd=ROOT,
            env=tool_environment(env, owner_signing=owner_signing),
            check=True,
            capture_output=capture,
            text=capture,
        )
        return completed

    host = {"Windows": "windows-x86_64", "Linux": "linux-x86_64", "Darwin": "darwin-x86_64"}[
        platform.system()
    ]
    ndk_root = ndk_root or sdk / "ndk" / "27.0.12077973"
    ndk = ndk_root / "toolchains" / "llvm" / "prebuilt" / host / "bin"
    env["CARGO_TARGET_DIR"] = str(ROOT / "target")
    jobs = cargo_jobs(env)
    apply_release_build_env(env, profile)
    built_shared = {}
    for concrete_abi in abis:
        spec = ABI_SPECS[concrete_abi]
        target = spec["rust_target"]
        clang = ndk / (spec["clang_prefix"] + MIN_API + "-clang" + (".cmd" if windows else ""))
        env[f"CARGO_TARGET_{target.replace('-', '_').upper()}_LINKER"] = str(clang)
        env[f"CC_{target.replace('-', '_')}"] = str(clang)
        env[f"AR_{target.replace('-', '_')}"] = str(ndk / ("llvm-ar.exe" if windows else "llvm-ar"))
        rustc_args = cargo_rustc_args(profile, target, jobs, offline)
        if phone_preview:
            rustc_args.extend(["--features", "android-handheld"])
        if spec["page_size_16k"]:
            # NDK r27 needs these flags to load the APK on 64-bit devices with 16 KiB pages.
            rustc_args.extend([
                "--",
                "-C", "link-arg=-Wl,-z,max-page-size=16384",
                "-C", "link-arg=-Wl,-z,common-page-size=16384",
            ])
        run(*rustc_args)
        built_shared[concrete_abi] = (
            ROOT / "target" / target / ("debug" if profile == "dev" else profile) / "libjetfin_tv.so"
        )
    apk_path = CACHE / apk_filename(version, abi, signing["mode"])
    if phone_preview:
        apk_path = CACHE / f"Jetfin-Phone-Preview-{version}-{abi}-debug.apk"

    with tempfile.TemporaryDirectory(dir=CACHE) as temporary:
        work = Path(temporary)
        res = work / "res"
        make_resources(res)
        with zipfile.ZipFile(verifier) as aar:
            verifier_jar = work / "verifier.jar"
            verifier_jar.write_bytes(aar.read("classes.jar"))
        dex = work / "dex"
        dex.mkdir()
        classes = work / "classes"
        classes.mkdir()
        run(java / "bin" / ("javac.exe" if windows else "javac"), "--release", "8",
            "-classpath", platform_jar, "-d", classes, PACKAGE / "JetfinActivity.java")
        run(sdk_tool("d8", jvm=True), "--min-api", MIN_API, "--lib", platform_jar,
            "--output", dex, verifier_jar, kotlin, classes / "org/jetfin/tv/JetfinActivity.class")
        compiled = work / "res.zip"
        run(sdk_tool("aapt2"), "compile", "--dir", res, "-o", compiled)
        unsigned = work / "unsigned.apk"
        manifest = PACKAGE / "AndroidManifest.xml"
        if phone_preview or is_signed_tv_preview(version, abi, signing["mode"]):
            manifest = preview_manifest(work, phone=phone_preview)
        qa_emulator = (
            not phone_preview
            and is_qa_emulator_build(version, abi, signing["mode"])
        )
        run(sdk_tool("aapt2"), "link", "-I", platform_jar, "--manifest", manifest,
            "--version-name", version, "--version-code", code,
            *(["--rename-manifest-package", "org.jetfin.tv.qa", "--debug-mode"]
              if qa_emulator else []),
            "-o", unsigned, compiled)
        stripped_libs = {}
        for concrete_abi, shared in built_shared.items():
            abi_dir = work / "stripped" / concrete_abi
            abi_dir.mkdir(parents=True)
            stripped = abi_dir / shared.name
            run(ndk / ("llvm-strip.exe" if windows else "llvm-strip"),
                strip_flag(profile), "-o", stripped, shared)
            stripped_libs[concrete_abi] = stripped
        with zipfile.ZipFile(
            unsigned,
            "a",
            compression=zipfile.ZIP_DEFLATED,
            compresslevel=apk_compresslevel(profile),
        ) as apk:
            for entry in sorted(dex.glob("classes*.dex")):
                apk.write(entry, entry.name)
            for concrete_abi, stripped in stripped_libs.items():
                apk.write(stripped, f"lib/{concrete_abi}/libjetfin_tv.so")
            apk.write(ROOT / "LICENSE", "assets/licenses/jetfin.txt")
            apk.write(ROOT / "NOTICE", "assets/licenses/rust-crates.txt")
            if mpv_arm64 is not None:
                with tarfile.open(mpv_arm64) as archive:
                    libmpv_found = False
                    for member in archive.getmembers():
                        name = Path(member.name)
                        if not member.isfile():
                            continue
                        if name.parts[1:] == ("lib", "libmpv.so"):
                            apk.writestr("lib/arm64-v8a/libmpv.so", archive.extractfile(member).read())
                            libmpv_found = True
                        elif len(name.parts) == 3 and name.parts[1] == "licenses":
                            apk.writestr(f"assets/licenses/libmpv/{name.name}", archive.extractfile(member).read())
                    if not libmpv_found:
                        raise ValueError("The pinned ARM64 archive does not contain libmpv.so")
                apk.writestr("assets/licenses/libmpv/source.txt", MPV_RELEASE + "\n")
            if media_kit:
                add_media_kit(apk, mpv_jar, media_kit)
        aligned = work / "aligned.apk"
        run(sdk_tool("zipalign"), "-f", "4", unsigned, aligned)
        if signing["mode"] == "unsigned":
            # F-Droid's buildserver signs the aligned unsigned APK with its own key.
            print("Unsigned aligned APK; no signer certificate was embedded")
            aligned.replace(apk_path)
        else:
            signed = work / "signed.apk"
            if signing["mode"] == "debug":
                keystore = CACHE / "android-tv-debug.keystore"
                if not keystore.exists():
                    run(java / "bin" / ("keytool.exe" if windows else "keytool"), "-genkeypair",
                        "-keystore", keystore, "-storepass", "android", "-keypass", "android",
                        "-alias", "androiddebugkey", "-keyalg", "RSA", "-keysize", "2048",
                        "-validity", "10000", "-dname", "CN=Jetfin TV Debug")
                run(sdk_tool("apksigner", jvm=True), "sign", "--ks", keystore, "--ks-pass", "pass:android",
                    "--out", signed, aligned)
            else:
                run(sdk_tool("apksigner", jvm=True), "sign",
                    "--ks", signing["keystore"], "--ks-key-alias", signing["alias"],
                    "--ks-pass", f"env:{KEYSTORE_PASSWORD_ENV}",
                    "--key-pass", f"env:{signing['key_password_env']}",
                    "--out", signed, aligned, owner_signing=True)
            verified = run(sdk_tool("apksigner", jvm=True), "verify", "--verbose", "--print-certs",
                           signed, capture=True)
            print(verified.stdout, end="")
            if verified.stderr:
                print(verified.stderr, end="", file=sys.stderr)
            digests = re.findall(
                r"Signer #1 certificate SHA-256 digest: ([0-9A-Fa-f:]+)", verified.stdout
            )
            if len(digests) != 1:
                raise ValueError("Could not read the signer certificate SHA-256 from apksigner")
            fingerprint = normalize_fingerprint(digests[0])
            if signing["mode"] == "release" and signing["expected_sha256"] not in (None, fingerprint):
                raise ValueError(
                    f"Signer certificate SHA-256 mismatch: got {fingerprint}, "
                    f"expected {signing['expected_sha256']}"
                )
            print(f"Signer certificate SHA-256: {fingerprint}")
            if signing["mode"] == "release":
                print(f"Android versionCode: {code}")
            signed.replace(apk_path)
    print(apk_path)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--sdk", type=Path, default=os.environ.get("ANDROID_HOME"), required=not os.environ.get("ANDROID_HOME"))
    parser.add_argument("--ndk", type=Path, help="NDK root if installed outside the SDK")
    parser.add_argument("--java-home", type=Path, default=os.environ.get("JAVA_HOME"), required=not os.environ.get("JAVA_HOME"))
    parser.add_argument("--abi", choices=("arm64-v8a", "armeabi-v7a", "universal", "x86_64"), default="arm64-v8a")
    parser.add_argument("--profile", choices=("dev", "release"), default="release")
    parser.add_argument("--phone-preview", action="store_true", help="debug-only touch layout with separate app data")
    parser.add_argument("--emulator-playback", action="store_true",
                        help="include native libmpv in a debug-signed x86_64 emulator APK")
    parser.add_argument("--signing", choices=("debug", "unsigned", "release"), default="debug",
                        help="debug keeps the local debug key; unsigned emits an aligned unsigned "
                             "APK for external signing (F-Droid); release requires an owner key")
    parser.add_argument("--keystore", type=Path, default=None,
                        help=f"release keystore outside the checkout (or {KEYSTORE_ENV})")
    parser.add_argument("--key-alias", default=None,
                        help=f"release key alias (or {KEY_ALIAS_ENV})")
    parser.add_argument("--expected-signer-sha256", default=None,
                        help=f"expected release certificate SHA-256 (or {EXPECTED_CERT_ENV})")
    parser.add_argument("--artifact-dir", type=Path, default=None,
                        help="local directory of pre-fetched, SHA-256-checked Android artifacts "
                             f"(or {ARTIFACT_DIR_ENV})")
    parser.add_argument("--offline", action="store_true",
                        help="never download Android artifacts or let Cargo access the network "
                             f"(also enabled by {CARGO_NET_OFFLINE_ENV}=true)")
    args = parser.parse_args()
    try:
        signing = resolve_signing(
            args.signing,
            args.profile,
            args.abi,
            args.keystore,
            args.key_alias,
            args.expected_signer_sha256,
        )
        artifact_dir = resolve_artifact_dir(args.artifact_dir)
        offline = resolve_offline(args.offline)
    except ValueError as error:
        parser.error(str(error))
    CACHE.mkdir(parents=True, exist_ok=True)
    try:
        package(args.sdk.resolve(), args.java_home.resolve(), args.abi, args.profile, signing,
                artifact_dir=artifact_dir, offline=offline,
                ndk_root=args.ndk.resolve() if args.ndk else None,
                emulator_playback=args.emulator_playback, phone_preview=args.phone_preview)
    except ValueError as error:
        parser.exit(1, f"error: {error}\n")


if __name__ == "__main__":
    main()
