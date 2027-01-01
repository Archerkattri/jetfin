"""Tests for the Android TV packaging and signing inputs (run with unittest)."""

import hashlib
import importlib.util
import io
import tempfile
import tomllib
import unittest
import xml.etree.ElementTree as ET
import zipfile
from pathlib import Path
from unittest import mock

from PIL import Image

PACKAGE = Path(__file__).resolve().parent
ROOT = PACKAGE.parents[1]
SPEC = importlib.util.spec_from_file_location("android_tv_build", PACKAGE / "build.py")
build = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(build)

ANDROID = "{http://schemas.android.com/apk/res/android}"


class PhonePreviewTests(unittest.TestCase):
    def test_lifecycle_identity_and_touch_launcher_are_separate_from_tv(self):
        before = (PACKAGE / "AndroidManifest.xml").read_bytes()
        with tempfile.TemporaryDirectory() as work:
            root = ET.parse(build.preview_manifest(Path(work), phone=True)).getroot()
        self.assertEqual((PACKAGE / "AndroidManifest.xml").read_bytes(), before)
        self.assertNotEqual(root.attrib["package"], build.APP_ID)
        activity = root.find("application/activity")
        self.assertEqual(activity.get(ANDROID+"name"), "org.jetfin.tv.JetfinActivity")
        self.assertEqual(activity.find("intent-filter/category").get(ANDROID+"name"), "android.intent.category.LAUNCHER")
        features = {f.get(ANDROID+"name"): f.get(ANDROID+"required") for f in root.findall("uses-feature")}
        self.assertEqual(features["android.hardware.touchscreen"], "true")
        self.assertEqual(features["android.software.leanback"], "false")
        self.assertEqual(root.find("application").get(ANDROID+"allowBackup"), "false")

    def test_preview_is_debug_only_and_increasing(self):
        versions = [f"1.0.{p}-dev.{n}" for p in (17,18) for n in range(1,100)]
        codes = [build.phone_preview_code(v,"debug") for v in versions]
        self.assertEqual(codes, sorted(set(codes)))
        for mode in ("unsigned","release"):
            with self.assertRaises(ValueError):
                build.phone_preview_code(versions[0],mode)
        with self.assertRaises(ValueError):
            build.phone_preview_code(versions[0],"debug","release")
        for version in ("1.0.17", "1.0.17-dev.100", "1.0.17-dev.0"):
            with self.assertRaises(ValueError):
                build.phone_preview_code(version,"debug")


class SignedTvPreviewTests(unittest.TestCase):
    def test_signed_tv_preview_cannot_replace_stable_or_qa(self):
        with tempfile.TemporaryDirectory() as work:
            root = ET.parse(build.preview_manifest(Path(work))).getroot()
        self.assertEqual(root.get("package"), "org.jetfin.tv.preview")
        app = root.find("application")
        self.assertEqual(app.get(ANDROID + "label"), "Jetfin Preview")
        self.assertIsNone(app.get(ANDROID + "debuggable"))
        self.assertEqual(app.find("activity").get(ANDROID + "name"), "org.jetfin.tv.JetfinActivity")
        category = app.find("activity/intent-filter/category")
        self.assertEqual(category.get(ANDROID + "name"), "android.intent.category.LEANBACK_LAUNCHER")
        for abi in ("arm64-v8a", "universal"):
            self.assertTrue(build.is_signed_tv_preview("1.0.17-dev.1", abi, "release"))
            self.assertEqual(build.tv_version_code("1.0.17-dev.1", abi, "release"), 100001701)
            self.assertFalse(build.is_signed_tv_preview("1.0.17", abi, "release"))
            self.assertEqual(build.tv_version_code("1.0.17", abi, "release"), 1000017)
            for invalid in ("1.0.17-dev.0", "1.0.17-dev.100", "1.0.17-beta.1"):
                with self.assertRaises(ValueError):
                    build.tv_version_code(invalid, abi, "release")


class EmulatorPlaybackTests(unittest.TestCase):
    def test_opt_in_only_for_debug_signed_x64(self):
        self.assertIsNone(build.media_kit_inputs("x86_64", "debug", False))
        self.assertIsNone(build.media_kit_inputs("arm64-v8a", "release", False))
        for abi in build.RELEASE_ABIS:
            with self.assertRaisesRegex(ValueError, "--emulator-playback"):
                build.media_kit_inputs(abi, "debug", True)
        for mode in ("unsigned", "release"):
            with self.assertRaisesRegex(ValueError, "--emulator-playback"):
                build.media_kit_inputs("x86_64", mode, True)

    def test_archive_selection_and_license_paths(self):
        for abi, target, tag in (("x86_64", "x86_64", "x86_64"),
                                 ("armeabi-v7a", "armeabi-v7a", "armv7"),
                                 ("universal", "armeabi-v7a", "armv7")):
            inputs = build.media_kit_inputs(abi, "debug", abi == "x86_64")
            self.assertEqual(inputs[1], f"default-{target}.jar")
            self.assertRegex(inputs[2], r"^[a-f0-9]{64}$")
            jar = io.BytesIO()
            with zipfile.ZipFile(jar, "w") as archive:
                archive.writestr(f"lib/{target}/helper.so", b"other")
            with zipfile.ZipFile(io.BytesIO(), "w") as apk:
                with self.assertRaisesRegex(ValueError, "libmpv.so"):
                    build.add_media_kit(apk, jar, inputs)
                entry = f"lib/{target}/libmpv.so"
                with zipfile.ZipFile(jar, "a") as archive:
                    archive.writestr(entry, b"player")
                build.add_media_kit(apk, jar, inputs)
                notice = f"assets/licenses/libmpv-{tag}/source.txt"
                self.assertEqual(apk.namelist(), [entry, notice])
                self.assertEqual(apk.read(entry), b"player")
                self.assertIn(b"v1.1.11", apk.read(notice))


class VersionCodeTests(unittest.TestCase):
    def test_release_sequence_is_strictly_increasing(self):
        versions = ["1.0.11", "1.0.12", "1.0.99", "1.0.999", "1.1.0", "1.999.999", "2.0.0"]
        codes = [build.version_code(version) for version in versions]
        self.assertEqual(codes, sorted(codes))
        self.assertEqual(len(codes), len(set(codes)))
        # Every new code is above the legacy preview formula (1.0.11 => 10011).
        self.assertGreater(codes[0], 10011)
        self.assertEqual(codes[0], 1_000_011)

    def test_invalid_or_unstable_versions_are_rejected(self):
        for version in ("1.0.12-dev", "1.0.11+build", "v1.0.11", "1.0", "01.0.1", "0.0.0"):
            with self.subTest(version=version), self.assertRaises(ValueError):
                build.version_code(version)

    def test_out_of_range_versions_are_rejected(self):
        for version in ("1.1000.0", "1.0.1000", "2100.0.0"):
            with self.subTest(version=version), self.assertRaises(ValueError):
                build.version_code(version)

    def test_cargo_jobs_is_bounded_positive_integer(self):
        self.assertEqual(build.cargo_jobs({}), "2")
        self.assertEqual(build.cargo_jobs({build.CARGO_JOBS_ENV: "1"}), "1")
        for value in ("0", "-1", "two", ""):
            with self.subTest(value=value), self.assertRaises(ValueError):
                build.cargo_jobs({build.CARGO_JOBS_ENV: value})

    def test_release_size_optimizations_preserve_dev_and_caller_overrides(self):
        self.assertEqual(build.strip_flag("release"), "--strip-all")
        self.assertEqual(build.strip_flag("dev"), "--strip-debug")
        self.assertEqual(build.apk_compresslevel("release"), 9)
        self.assertIsNone(build.apk_compresslevel("dev"))

        release_env = {}
        build.apply_release_build_env(release_env, "release")
        self.assertEqual(release_env["CARGO_PROFILE_RELEASE_OPT_LEVEL"], "s")

        override_env = {"CARGO_PROFILE_RELEASE_OPT_LEVEL": "3"}
        build.apply_release_build_env(override_env, "release")
        self.assertEqual(override_env["CARGO_PROFILE_RELEASE_OPT_LEVEL"], "3")

        dev_env = {}
        build.apply_release_build_env(dev_env, "dev")
        self.assertNotIn("CARGO_PROFILE_RELEASE_OPT_LEVEL", dev_env)

    def test_cargo_rustc_args_add_offline_without_changing_default_order(self):
        online = build.cargo_rustc_args("release", "aarch64-linux-android", "2")
        self.assertEqual(online[:4], ["cargo", "rustc", "--locked", "-p"])
        self.assertNotIn("--offline", online)
        offline = build.cargo_rustc_args("release", "aarch64-linux-android", "2", offline=True)
        self.assertEqual(offline, online + ["--offline"])

    def test_manifest_keeps_stable_app_id_and_tv_features(self):
        manifest = ET.parse(PACKAGE / "AndroidManifest.xml").getroot()
        self.assertEqual(manifest.attrib["package"], build.APP_ID)
        self.assertEqual(build.APP_ID, "org.jetfin.tv")
        sdk = manifest.find("uses-sdk")
        self.assertEqual(sdk.attrib[f"{ANDROID}minSdkVersion"], "28")
        features = {
            item.attrib[f"{ANDROID}name"]: item.attrib.get(f"{ANDROID}required", "true")
            for item in manifest.findall("uses-feature")
            if f"{ANDROID}name" in item.attrib
        }
        self.assertEqual(features["android.software.leanback"], "true")
        for name in (
            "android.hardware.touchscreen",
            "android.hardware.faketouch",
            "android.hardware.camera",
            "android.hardware.microphone",
            "android.hardware.location.gps",
            "android.hardware.telephony",
            "android.hardware.nfc",
            "android.hardware.screen.portrait",
        ):
            self.assertEqual(features[name], "false", name)
        application = manifest.find("application")
        self.assertNotIn(f"{ANDROID}debuggable", application.attrib)
        self.assertEqual(application.attrib[f"{ANDROID}theme"], "@style/JetfinTheme")
        activity = application.find("activity")
        self.assertIsNotNone(activity)
        # Keep the Java/JNI class name stable when --rename-manifest-package
        # changes the app id for the x86-64 emulator build.
        self.assertEqual(
            activity.attrib[f"{ANDROID}name"], "org.jetfin.tv.JetfinActivity"
        )

    def test_generated_network_config_permits_optional_cleartext(self):
        with tempfile.TemporaryDirectory() as temporary:
            res = Path(temporary) / "res"
            build.make_resources(res)
            config = ET.parse(res / "xml" / "network_security_config.xml").getroot()
            self.assertEqual(config.tag, "network-security-config")
            base = config.find("base-config")
            self.assertIsNotNone(base)
            self.assertEqual(base.attrib["cleartextTrafficPermitted"], "true")
            self.assertIsNotNone(base.find("trust-anchors/certificates[@src='system']"))

    def test_generated_theme_matches_native_background(self):
        with tempfile.TemporaryDirectory() as temporary:
            res = Path(temporary) / "res"
            build.make_resources(res)
            colors = ET.parse(res / "values" / "colors.xml").getroot()
            color = colors.find("color")
            self.assertEqual(color.attrib["name"], "jetfin_background")
            self.assertEqual(color.text, build.APP_BACKGROUND)
            for path in (res / "values" / "styles.xml", res / "values-v31" / "styles.xml"):
                root = ET.parse(path).getroot()
                style = root.find("style")
                self.assertEqual(style.attrib["name"], "JetfinTheme")
                self.assertIsNotNone(style.find("item[@name='android:windowBackground']"))
            splash = ET.parse(res / "values-v31" / "styles.xml").getroot()
            self.assertIsNotNone(
                splash.find("style/item[@name='android:windowSplashScreenBackground']")
            )


class SigningInputTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.base = Path(self.temporary.name)
        self.root = self.base / "repo"
        self.root.mkdir()
        self.outside = self.base / "keys"
        self.outside.mkdir()
        self.keystore = self.outside / "release.p12"
        self.keystore.write_bytes(b"test-only placeholder")
        self.env = {
            build.KEYSTORE_PASSWORD_ENV: "store-password",
        }

    def tearDown(self):
        self.temporary.cleanup()

    def resolve(self, **overrides):
        values = {
            "mode": "release",
            "profile": "release",
            "abi": "arm64-v8a",
            "keystore": self.keystore,
            "key_alias": "jetfin-tv",
            "env": self.env,
            "root": self.root,
        }
        values.update(overrides)
        return build.resolve_signing(**values)

    def test_only_owner_signing_receives_passwords(self):
        credentials = {
            build.KEYSTORE_ENV: "fixture.p12",
            build.KEY_ALIAS_ENV: "fixture",
            build.KEYSTORE_PASSWORD_ENV: "fixture-store",
            build.KEY_PASSWORD_ENV: "fixture-key",
        }
        env = {**credentials, "PATH": "tools", "JETFIN_ANDROID_KEYSTORE_BASE64": "fixture"}
        self.assertEqual(build.tool_environment(env), {"PATH": "tools"})
        self.assertEqual(build.tool_environment(env, owner_signing=True),
                         {**credentials, "PATH": "tools"})
        self.assertIn("JETFIN_ANDROID_KEYSTORE_BASE64", env)

    def test_debug_is_default_compatible_and_does_not_need_release_inputs(self):
        self.assertEqual(build.resolve_signing("debug", "dev", "x86_64", env={}, root=self.root),
                         {"mode": "debug"})
        self.assertEqual(build.resolve_signing("debug", "release", "arm64-v8a", env=self.env,
                                              root=self.root), {"mode": "debug"})
        with self.assertRaises(ValueError):
            self.resolve(mode="debug")

    def test_unsigned_needs_no_signing_inputs_and_has_distinct_output_suffix(self):
        self.assertEqual(
            build.resolve_signing("unsigned", "release", "arm64-v8a", env={}, root=self.root),
            {"mode": "unsigned"},
        )
        self.assertEqual(
            build.resolve_signing("unsigned", "dev", "x86_64", env=self.env, root=self.root),
            {"mode": "unsigned"},
        )
        self.assertEqual(build.output_suffix("debug"), "-debug")
        self.assertEqual(build.output_suffix("unsigned"), "-unsigned")
        self.assertEqual(build.output_suffix("release"), "")
        self.assertEqual(
            build.apk_filename("1.2.3", "arm64-v8a", "unsigned"),
            "Jetfin-TV-1.2.3-arm64-v8a-unsigned.apk",
        )
        self.assertEqual(
            build.apk_filename("1.2.3", "arm64-v8a", "release"),
            "Jetfin-TV-1.2.3-arm64-v8a.apk",
        )
        with self.assertRaises(ValueError):
            build.output_suffix("unknown")
        for overrides in (
            {"keystore": self.keystore},
            {"key_alias": "jetfin-tv"},
            {"expected_sha256": "aa" * 32},
        ):
            with self.subTest(overrides=overrides), self.assertRaises(ValueError):
                self.resolve(mode="unsigned", **overrides)

    def test_release_accepts_owner_key_and_environment_aliases(self):
        env = {
            build.KEYSTORE_ENV: str(self.keystore),
            build.KEY_ALIAS_ENV: "from-env",
            build.KEYSTORE_PASSWORD_ENV: "store-password",
            build.KEY_PASSWORD_ENV: "key-password",
            build.EXPECTED_CERT_ENV: "AA:" * 31 + "AA",
        }
        signing = build.resolve_signing("release", "release", "arm64-v8a", env=env,
                                        root=self.root)
        self.assertEqual(signing["mode"], "release")
        self.assertEqual(signing["alias"], "from-env")
        self.assertEqual(signing["key_password_env"], build.KEY_PASSWORD_ENV)
        self.assertEqual(signing["expected_sha256"], "aa" * 32)
        self.assertEqual(self.resolve()["key_password_env"], build.KEYSTORE_PASSWORD_ENV)
        self.assertEqual(self.resolve(abi="armeabi-v7a")["mode"], "release")
        self.assertEqual(self.resolve(abi="universal")["mode"], "release")
        self.assertEqual(build.target_abis("universal"), ("arm64-v8a", "armeabi-v7a"))
        self.assertEqual(build.target_abis("armeabi-v7a"), ("armeabi-v7a",))
        self.assertEqual(build.target_abis("arm64-v8a"), ("arm64-v8a",))
        with self.assertRaises(ValueError):
            build.target_abis("mips")
        # GitHub passes an empty string when the optional fingerprint variable is unset.
        self.assertIsNone(self.resolve(expected_sha256="")["expected_sha256"])

    def test_release_rejects_unsafe_or_incomplete_inputs(self):
        inside = self.root / "release.p12"
        inside.write_bytes(b"not allowed inside the checkout")
        bad = [
            {"profile": "dev"},
            {"abi": "x86_64"},
            {"keystore": None},
            {"keystore": inside},
            {"keystore": self.outside / "missing.p12"},
            {"key_alias": None},
            {"env": {}},
            {"expected_sha256": "not-a-fingerprint"},
            {"mode": "unknown"},
        ]
        for overrides in bad:
            with self.subTest(overrides=overrides), self.assertRaises(ValueError):
                self.resolve(**overrides)


class ArtifactCacheTests(unittest.TestCase):
    class FakeResponse:
        def __init__(self, payload):
            self.payload = payload
            self.offset = 0

        def __enter__(self):
            return self

        def __exit__(self, *exc):
            return False

        def read(self, size=-1):
            if self.offset >= len(self.payload):
                return b""
            end = len(self.payload) if size < 0 else self.offset + size
            chunk = self.payload[self.offset:end]
            self.offset += len(chunk)
            return chunk

    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.base = Path(self.temporary.name)
        self.cache = self.base / "cache"
        self.cache.mkdir()
        self.artifacts = self.base / "artifacts"
        self.artifacts.mkdir()
        self.payload = b"prefetched android artifact bytes"
        self.digest = hashlib.sha256(self.payload).hexdigest()

    def tearDown(self):
        self.temporary.cleanup()

    def test_resolve_artifact_dir_uses_argument_or_environment(self):
        self.assertIsNone(build.resolve_artifact_dir(None, env={}))
        self.assertIsNone(build.resolve_artifact_dir(None, env={build.ARTIFACT_DIR_ENV: ""}))
        resolved = build.resolve_artifact_dir(self.artifacts, env={})
        self.assertEqual(resolved, self.artifacts.resolve())
        from_env = build.resolve_artifact_dir(
            None, env={build.ARTIFACT_DIR_ENV: str(self.artifacts)}
        )
        self.assertEqual(from_env, self.artifacts.resolve())
        with self.assertRaises(ValueError):
            build.resolve_artifact_dir(self.base / "missing", env={})

    def test_resolve_offline_honors_flag_and_cargo_environment(self):
        self.assertFalse(build.resolve_offline(False, env={}))
        self.assertTrue(build.resolve_offline(True, env={}))
        for value in ("true", "TRUE", "1", "yes"):
            with self.subTest(value=value):
                self.assertTrue(
                    build.resolve_offline(False, env={build.CARGO_NET_OFFLINE_ENV: value})
                )
        for value in ("false", "FALSE", "0", "no"):
            with self.subTest(value=value):
                self.assertFalse(
                    build.resolve_offline(False, env={build.CARGO_NET_OFFLINE_ENV: value})
                )
        with self.assertRaises(ValueError):
            build.resolve_offline(False, env={build.CARGO_NET_OFFLINE_ENV: "sometimes"})

    def test_offline_fetch_uses_verified_cache_without_network(self):
        (self.cache / "artifact.bin").write_bytes(self.payload)
        with mock.patch.object(build.urllib.request, "urlopen") as urlopen:
            path = build.fetch(
                "artifact.bin", "https://example.invalid/artifact.bin", self.digest,
                artifact_dir=self.artifacts, cache=self.cache, offline=True,
            )
        self.assertEqual(path, self.cache / "artifact.bin")
        urlopen.assert_not_called()

    def test_offline_fetch_uses_verified_local_artifact_dir_without_network(self):
        (self.artifacts / "artifact.bin").write_bytes(self.payload)
        with mock.patch.object(build.urllib.request, "urlopen") as urlopen:
            path = build.fetch(
                "artifact.bin", "https://example.invalid/artifact.bin", self.digest,
                artifact_dir=self.artifacts, cache=self.cache, offline=True,
            )
        self.assertEqual(path, self.artifacts / "artifact.bin")
        urlopen.assert_not_called()
        self.assertFalse((self.cache / "artifact.bin").exists())

    def test_local_artifact_with_wrong_digest_is_rejected_without_download(self):
        (self.artifacts / "artifact.bin").write_bytes(b"corrupted")
        with mock.patch.object(build.urllib.request, "urlopen") as urlopen:
            with self.assertRaisesRegex(ValueError, "SHA-256 mismatch for local artifact"):
                build.fetch(
                    "artifact.bin", "https://example.invalid/artifact.bin", self.digest,
                    artifact_dir=self.artifacts, cache=self.cache, offline=False,
                )
        urlopen.assert_not_called()

    def test_offline_fetch_missing_artifact_fails_without_network(self):
        with mock.patch.object(build.urllib.request, "urlopen") as urlopen:
            with self.assertRaisesRegex(ValueError, "Offline mode"):
                build.fetch(
                    "artifact.bin", "https://example.invalid/artifact.bin", self.digest,
                    artifact_dir=self.artifacts, cache=self.cache, offline=True,
                )
        urlopen.assert_not_called()

    def test_online_fetch_downloads_and_verifies_artifact(self):
        with mock.patch.object(build.urllib.request, "urlopen",
                               return_value=self.FakeResponse(self.payload)):
            path = build.fetch(
                "artifact.bin", "https://example.invalid/artifact.bin", self.digest,
                artifact_dir=self.artifacts, cache=self.cache, offline=False,
            )
        self.assertEqual(path, self.cache / "artifact.bin")
        self.assertEqual(path.read_bytes(), self.payload)

    def test_online_fetch_rejects_digest_mismatch_and_leaves_no_target(self):
        with mock.patch.object(build.urllib.request, "urlopen",
                               return_value=self.FakeResponse(self.payload)):
            with self.assertRaisesRegex(ValueError, "SHA-256 mismatch for artifact.bin"):
                build.fetch(
                    "artifact.bin", "https://example.invalid/artifact.bin", "0" * 64,
                    cache=self.cache, offline=False,
                )
        self.assertFalse((self.cache / "artifact.bin").exists())
        self.assertEqual(list(self.cache.iterdir()), [])


class StoreMetadataTests(unittest.TestCase):
    def test_fastlane_text_and_images_match_store_limits(self):
        metadata = ROOT / "fastlane/metadata/android/en-US"
        title = (metadata / "title.txt").read_text("utf-8").strip()
        short = (metadata / "short_description.txt").read_text("utf-8").strip()
        full = (metadata / "full_description.txt").read_text("utf-8").strip()
        self.assertTrue(0 < len(title) <= 30)
        self.assertTrue(0 < len(short) <= 80)
        self.assertFalse(short.endswith("."))
        self.assertTrue(0 < len(full) <= 3500)
        sizes = {
            "icon.png": ((512, 512), "RGBA"),
            "featureGraphic.png": ((1024, 500), "RGB"),
            "tvBanner.png": ((1280, 720), "RGB"),
        }
        for name, (expected, mode) in sizes.items():
            with Image.open(metadata / "images" / name) as image:
                self.assertEqual(image.format, "PNG", name)
                self.assertEqual(image.size, expected, name)
                self.assertEqual(image.mode, mode, name)
        self.assertLessEqual((metadata / "images/icon.png").stat().st_size, 1024 * 1024)

    def test_dev_build_is_only_allowed_on_debug_emulator(self):
        self.assertEqual(build.tv_version_code("1.0.17-dev.1", "x86_64", "debug"), 100001701)
        self.assertTrue(build.is_qa_emulator_build("1.0.17-dev.1", "x86_64", "debug"))
        self.assertFalse(build.is_qa_emulator_build("1.0.17", "x86_64", "debug"))
        for abi, mode in [("arm64-v8a", "debug"), ("x86_64", "release"), ("x86_64", "unsigned")]:
            with self.assertRaises(ValueError):
                build.tv_version_code("1.0.17-dev.1", abi, mode)
            self.assertFalse(build.is_qa_emulator_build("1.0.17-dev.1", abi, mode))

    def test_changelog_exists_for_current_version_code(self):
        version = tomllib.loads((ROOT / "Cargo.toml").read_text("utf-8"))["workspace"]["package"]["version"]
        if "-" in version:
            # Prerelease dev/nightly branches do not publish production Android TV APKs or Fastlane changelogs.
            self.assertRaises(ValueError, build.version_code, version)
            return
        code = build.version_code(version)
        changelog = ROOT / "fastlane/metadata/android/en-US/changelogs" / f"{code}.txt"
        self.assertTrue(changelog.is_file(), f"missing changelog for versionCode {code}")
        text = changelog.read_text("ascii").strip()
        self.assertTrue(0 < len(text.encode("ascii")) <= 500)

    def test_notice_and_third_party_licenses_match_cargo_lock(self):
        import re

        lock = {
            (pkg["name"], pkg["version"])
            for pkg in tomllib.loads((ROOT / "Cargo.lock").read_text("utf-8"))["package"]
            if "source" in pkg
        }
        row_re = re.compile(r"^\| ([^\s|]+) \| ([0-9][^\s|]*) \|", re.M)
        notice_pairs = set(row_re.findall((ROOT / "NOTICE").read_text("utf-8")))
        missing = sorted(lock - notice_pairs)
        stale = sorted(notice_pairs - lock)
        self.assertEqual(missing, [], f"missing from NOTICE: {missing[:10]}")
        self.assertEqual(stale, [], f"stale in NOTICE: {stale[:10]}")
        build.verify_notice_freshness(ROOT)

    def test_clean_checkout_needs_only_packaged_notice(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            for name in ("Cargo.lock", "NOTICE"):
                (root / name).write_bytes((ROOT / name).read_bytes())
            build.verify_notice_freshness(root)
            (root / "THIRD_PARTY_LICENSES.md").write_text("", encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "tables differ"):
                build.verify_notice_freshness(root)

    def test_unsigned_cli_forwards_external_ndk(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            args = ["build.py", "--sdk", str(root / "sdk"), "--java-home", str(root / "jdk"),
                    "--ndk", str(root / "external ndk"), "--offline", "--signing", "unsigned"]
            with mock.patch("sys.argv", args), mock.patch.object(build, "CACHE", root), \
                    mock.patch.object(build, "package") as package:
                build.main()
            self.assertEqual(package.call_args.kwargs["ndk_root"], (root / "external ndk").resolve())
            self.assertTrue(package.call_args.kwargs["offline"])
            self.assertEqual(package.call_args.args[4]["mode"], "unsigned")

    def test_fdroid_draft_metadata_is_pinned_unsigned_and_disabled(self):
        metadata = (ROOT / "packaging/fdroid/org.jetfin.tv.yml").read_text("utf-8")
        # The disabled recipe builds a fixed source revision independently of HEAD.
        release = tomllib.loads((ROOT / "packaging/fdroid/recipes/sources.toml").read_text("utf-8"))["release"]
        version = release["version"]
        self.assertRegex(release["tag_commit"], r"^[a-f0-9]{40}$")
        self.assertIn(f"    commit: {release['tag_commit']}\n", metadata)
        self.assertIn(f"  - versionName: '{version}'\n", metadata)
        code = build.version_code(version)
        self.assertIn(f"CurrentVersion: {version}\n", metadata)
        self.assertIn(f"CurrentVersionCode: {code}\n", metadata)
        self.assertIn(f"versionCode: {code}\n", metadata)
        self.assertIn("Disabled:", metadata)
        self.assertIn("disable:", metadata)
        self.assertIn("--offline", metadata)
        self.assertIn("--signing unsigned", metadata)
        self.assertIn("vendor_cargo.sh", metadata)
        self.assertIn(f"Jetfin-TV-{version}-arm64-v8a-unsigned.apk", metadata)
        self.assertNotIn("--signing debug", metadata)
        self.assertNotIn("--signing release", metadata)

    def test_verify_notice_freshness_rejects_stale_inventory(self):
        with tempfile.TemporaryDirectory() as temporary:
            fake = Path(temporary)
            (fake / "Cargo.lock").write_text(
                '[[package]]\nname = "demo"\nversion = "1.0.0"\nsource = "registry+https://example"\n',
                encoding="utf-8",
            )
            (fake / "NOTICE").write_text("| old | 0.1.0 | MIT |\n", encoding="utf-8")
            (fake / "THIRD_PARTY_LICENSES.md").write_text("| old | 0.1.0 | MIT |\n", encoding="utf-8")
            with self.assertRaises(ValueError):
                build.verify_notice_freshness(fake)


if __name__ == "__main__":
    unittest.main()
