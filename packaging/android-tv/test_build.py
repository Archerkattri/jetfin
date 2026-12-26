"""Tests for the Android TV packaging and signing inputs (run with unittest)."""

import importlib.util
from pathlib import Path
import tempfile
import tomllib
import unittest
import xml.etree.ElementTree as ET

from PIL import Image


PACKAGE = Path(__file__).resolve().parent
ROOT = PACKAGE.parents[1]
SPEC = importlib.util.spec_from_file_location("android_tv_build", PACKAGE / "build.py")
build = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(build)

ANDROID = "{http://schemas.android.com/apk/res/android}"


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

    def test_debug_is_default_compatible_and_does_not_need_release_inputs(self):
        self.assertEqual(build.resolve_signing("debug", "dev", "x86_64", env={}, root=self.root),
                         {"mode": "debug"})
        self.assertEqual(build.resolve_signing("debug", "release", "arm64-v8a", env=self.env,
                                              root=self.root), {"mode": "debug"})
        with self.assertRaises(ValueError):
            self.resolve(mode="debug")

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

    def test_changelog_exists_for_current_version_code(self):
        version = tomllib.loads((ROOT / "Cargo.toml").read_text("utf-8"))["workspace"]["package"]["version"]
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
