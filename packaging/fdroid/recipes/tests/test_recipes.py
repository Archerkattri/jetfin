#!/usr/bin/env python3
"""Unit tests for the F-Droid static recipe helpers.

Run from the repository root:
  python3 -m unittest discover -s packaging/fdroid/recipes/tests -p "test_*.py" -v

These tests only exercise pure helper code and repo text consistency. They do
not compile Kotlin, run the Android NDK/meson, invoke fdroidserver, or touch
Snap/Nix packaging.
"""

from __future__ import annotations

import importlib.util
import os
import shutil
import sys
import tempfile
import unittest
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[4]
RECIPES = ROOT / "packaging" / "fdroid" / "recipes"
sys.path.insert(0, str(RECIPES))


def load_module(name: str, path: Path):
    spec = importlib.util.spec_from_file_location(name, path)
    if spec is None or spec.loader is None:
        raise AssertionError(f"cannot import {path}")
    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module
    spec.loader.exec_module(module)
    return module


validate = load_module("jetfin_validate_recipes", RECIPES / "validate_recipes.py")
build_offline = load_module("jetfin_build_offline", RECIPES / "build_offline.py")
verifier = load_module(
    "jetfin_build_verifier_aar",
    RECIPES / "verifier" / "build_verifier_aar.py",
)


class SourcesTests(unittest.TestCase):
    def test_sources_toml_pins_are_well_formed(self):
        self.assertEqual(validate.check_sources_toml(), [])

    def test_repo_cross_references(self):
        self.assertEqual(validate.check_repo_cross_references(), [])

    def test_pin_counts_and_existing_prebuilt_names(self):
        sources = validate.load_sources()
        pins = sources["libmpv_android"]["source_pins"]
        names = [pin["name"] for pin in pins]
        self.assertEqual(len(pins), 28)
        self.assertEqual(len(names), len(set(names)))
        self.assertIn("ffmpeg", names)
        self.assertIn("mpv", names)
        self.assertNotIn("x264", names)  # GPL-only, not part of LGPL recipe
        release = sources["release"]
        self.assertEqual(
            release["appimage_sha256"],
            "d248f3d85487a7baca855b93fa9a2361a40b71773d4ea50a016a69c4fc61ee61",
        )
        self.assertEqual(
            validate.sri_from_hex(release["appimage_sha256"]),
            "sha256-0kjz2FSHp7rKhVuT+pojYaQLcXc9TqUKAWppxPxh7mE=",
        )

    def test_verifier_source_pin_matches_observed_aar_resource(self):
        sources = validate.load_sources()
        local = {Path(entry["path"]).name: entry["sha256"] for entry in sources["verifier"]["source_files"]}
        self.assertEqual(
            local["network_security_config.xml"],
            "a81434f9139f3780412c358d1cc782fe25339182d3dc141b35413f23d2b29f6a",
        )
        self.assertIn("CertificateVerifier.kt", local)
        self.assertIn("AndroidManifest.xml", local)


class VerifierBuildTests(unittest.TestCase):
    def test_deterministic_aar_layout(self):
        classes_jar = verifier.make_classes_jar(
            {"org/rustls/platformverifier/CertificateVerifier.class": b"\xca\xfe\xba\xbe"}
        )
        nsc = b'<?xml version="1.0"?><network-security-config />'
        first = verifier.create_aar_bytes(classes_jar, nsc)
        second = verifier.create_aar_bytes(classes_jar, nsc)
        self.assertEqual(first, second)
        with zipfile.ZipFile(__import__("io").BytesIO(first)) as archive:
            names = sorted(archive.namelist())
            self.assertEqual(
                names,
                [
                    "AndroidManifest.xml",
                    "META-INF/com/android/build/gradle/aar-metadata.properties",
                    "R.txt",
                    "classes.jar",
                    "res/xml/network_security_config.xml",
                ],
            )
            manifest = archive.read("AndroidManifest.xml").decode("utf-8")
            self.assertIn('package="org.rustls.platformverifier"', manifest)
            self.assertIn('android:networkSecurityConfig="@xml/network_security_config"', manifest)
            self.assertEqual(archive.read("res/xml/network_security_config.xml"), nsc)
            with zipfile.ZipFile(__import__("io").BytesIO(archive.read("classes.jar"))) as jar:
                self.assertEqual(
                    jar.namelist(),
                    ["org/rustls/platformverifier/CertificateVerifier.class"],
                )

    def test_aar_rejects_non_zip_or_wrong_resource(self):
        with self.assertRaises(ValueError):
            verifier.create_aar_bytes(b"not a zip", b"<network-security-config/>")
        jar = verifier.make_classes_jar({"A.class": b"x"})
        with self.assertRaises(ValueError):
            verifier.create_aar_bytes(jar, b"<not-related/>")

    def test_kotlinc_command_contains_required_flags(self):
        kotlinc = Path("/opt/kotlinc/bin/kotlinc")
        command = verifier.kotlinc_command(
            kotlinc,
            Path("/sdk/android.jar"),
            Path("/tmp/classes"),
            Path("/opt/kotlinc/lib/kotlin-stdlib.jar"),
            Path("/src/CertificateVerifier.kt"),
        )
        self.assertEqual(command[0], str(kotlinc))
        joined = " ".join(command)
        for flag in ("-jvm-target 1.8", "-no-stdlib", "-no-reflect", "-classpath", "android.jar", "CertificateVerifier.kt"):
            self.assertIn(flag, joined)

    @unittest.skipUnless(os.name == "nt", "Windows batch launcher")
    def test_windows_compiler_keeps_classpath_in_one_argument(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp) / "tool chain"
            (base / "bin").mkdir(parents=True)
            java = base / "bin/java.exe"
            java.touch()
            command = verifier.kotlinc_command(
                base / "bin/kotlinc.bat", Path("android.jar"), Path("classes"),
                Path("stdlib.jar"), Path("Verifier.kt"), base,
            )
            self.assertEqual(command[0], str(java.resolve()))
            self.assertEqual(command[command.index("-classpath") + 1],
                             "android.jar;stdlib.jar;classes")

    def test_generated_manifest_keeps_test_disabled(self):
        self.assertIn("public static final boolean TEST = false;", verifier.BUILD_CONFIG_JAVA)


class OfflineWrapperTests(unittest.TestCase):
    def test_load_sha256sums_and_offline_fetch(self):
        import hashlib

        with tempfile.TemporaryDirectory() as temporary:
            artifacts = Path(temporary)
            payload = b"staged-artifact-bytes"
            name = "rustls-platform-verifier-0.2.0.aar"
            (artifacts / name).write_bytes(payload)
            digest = hashlib.sha256(payload).hexdigest()
            manifest = artifacts / "SHA256SUMS"
            manifest.write_text(f"{digest}  {name}\n# comment\n", encoding="utf-8")
            sums = build_offline.load_sha256sums(manifest)
            self.assertEqual(sums, {name: digest})
            fetch = build_offline.make_offline_fetch(artifacts, sums)
            self.assertEqual(
                fetch(name, "https://unused.invalid/x", "ignored"),
                artifacts / name,
            )
            # build.py passes artifact_dir/cache/offline keywords to fetch().
            self.assertEqual(
                fetch(
                    name,
                    "https://unused.invalid/x",
                    "ignored",
                    artifact_dir=artifacts,
                    cache=artifacts / "cache",
                    offline=True,
                ),
                artifacts / name,
            )
            # Missing entry must fail instead of falling back to the network.
            with self.assertRaises(ValueError):
                fetch("kotlin-stdlib-2.2.20.jar", "https://repo.maven.apache.org/...", "ignored")
            # Tampered bytes must fail.
            (artifacts / name).write_bytes(b"tampered")
            with self.assertRaises(ValueError):
                fetch(name, "https://unused.invalid/x", "ignored")

    def test_rejects_malformed_or_duplicate_sums(self):
        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary) / "SHA256SUMS"
            path.write_text("not-a-digest  file\n", encoding="utf-8")
            with self.assertRaises(ValueError):
                build_offline.load_sha256sums(path)
            path.write_text(
                "a" * 64 + "  file\n" + "b" * 64 + "  file\n",
                encoding="utf-8",
            )
            with self.assertRaises(ValueError):
                build_offline.load_sha256sums(path)
            path.write_text(("a" * 64) + "  ../escape\n", encoding="utf-8")
            with self.assertRaises(ValueError):
                build_offline.load_sha256sums(path)

    def test_sha256sums_parses_star_binary_marker(self):
        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary) / "SHA256SUMS"
            path.write_text("a" * 64 + " *kotlin-stdlib-2.2.20.jar\n", encoding="utf-8")
            self.assertEqual(
                build_offline.load_sha256sums(path),
                {"kotlin-stdlib-2.2.20.jar": "a" * 64},
            )

    def test_augment_build_args_forces_offline_unsigned_source_build(self):
        artifacts = Path("target/fdroid/artifacts")
        augmented = build_offline.augment_build_args(
            ["--sdk", "/sdk", "--profile", "release", "--abi", "arm64-v8a"],
            artifacts,
        )
        self.assertIn("--offline", augmented)
        signing_at = augmented.index("--signing")
        self.assertEqual(augmented[signing_at + 1], "unsigned")
        artifact_at = augmented.index("--artifact-dir")
        self.assertEqual(augmented[artifact_at + 1], str(artifacts))

        explicit = build_offline.augment_build_args(
            ["--signing", "unsigned", "--offline", "--artifact-dir", "/tmp/a"],
            artifacts,
        )
        self.assertEqual(explicit.count("--offline"), 1)
        self.assertEqual(explicit.count("--signing"), 1)
        self.assertEqual(explicit.count("--artifact-dir"), 1)
        equals_form = build_offline.augment_build_args(
            ["--signing=unsigned", "--artifact-dir=/tmp/a"],
            artifacts,
        )
        self.assertNotIn("--signing", equals_form)
        for rejected in (["--signing", "debug"], ["--signing", "release"], ["--signing"]):
            with self.subTest(rejected=rejected), self.assertRaises(ValueError):
                build_offline.augment_build_args(rejected, artifacts)


    def test_main_forwards_augmented_args_to_build_module_and_restores_argv(self):
        from unittest import mock

        with tempfile.TemporaryDirectory() as temporary:
            artifacts = Path(temporary)
            (artifacts / "artifact.bin").write_bytes(b"staged")
            digest = __import__("hashlib").sha256(b"staged").hexdigest()
            (artifacts / "SHA256SUMS").write_text(
                f"{digest}  artifact.bin\n", encoding="utf-8"
            )
            seen = {}

            class FakeBuild:
                fetch = None

                def main(self):
                    seen["argv"] = list(sys.argv)
                    seen["fetch"] = self.fetch

            original_argv = list(sys.argv)
            with mock.patch.object(
                build_offline, "load_build_module", return_value=FakeBuild()
            ):
                code = build_offline.main(
                    [
                        "--artifacts",
                        str(artifacts),
                        "--sdk",
                        "/sdk",
                        "--profile",
                        "release",
                        "--abi",
                        "arm64-v8a",
                    ]
                )
            self.assertEqual(code, 0)
            self.assertEqual(sys.argv, original_argv)
            self.assertEqual(seen["argv"][0], str(build_offline.DEFAULT_BUILD_SCRIPT))
            self.assertIn("--offline", seen["argv"])
            self.assertIn("--signing", seen["argv"])
            self.assertEqual(seen["argv"][seen["argv"].index("--signing") + 1], "unsigned")
            self.assertEqual(seen["fetch"]("artifact.bin", "ignored", "ignored"), artifacts / "artifact.bin")


class MetadataAndValidatorTests(unittest.TestCase):
    def test_metadata_is_parsed_equal_and_keeps_disabled_unsigned_build(self):
        import yaml

        org = yaml.safe_load((ROOT / "packaging/fdroid/org.jetfin.tv.yml").read_text("utf-8"))
        proposed = yaml.safe_load(
            (ROOT / "packaging/fdroid/recipes/proposed-build-metadata.yml").read_text("utf-8")
        )
        self.assertEqual(org, proposed)
        self.assertIn("disabled", org["Disabled"].lower())
        build = org["Builds"][0]
        self.assertEqual(build["commit"], "2b0811d0f8027184960431fd8c696679347b744e")
        self.assertIn("disable", build)
        self.assertEqual(
            build["output"], "target/android-tv/Jetfin-TV-1.0.16-arm64-v8a-unsigned.apk"
        )
        commands = "\n".join([*build["prebuild"], *build["build"]])
        self.assertIn('--ndk "$$NDK$$"', build["build"][-1])
        self.assertIn("meson", " ".join(build["sudo"]))
        self.assertIn("--signing unsigned", commands)
        self.assertNotIn("--signing debug", commands)
        self.assertNotIn("--signing release", commands)
        self.assertIn("packaging/fdroid/recipes/vendor_cargo.sh", commands)

    def test_metadata_validates(self):
        errors, _ = validate.check_metadata_yaml()
        self.assertEqual(errors, [])

    def test_only_exact_disabled_pin_can_differ_from_workspace_without_git(self):
        import yaml

        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            fdroid = root / "packaging/fdroid"
            shutil.copytree(RECIPES.parent, fdroid, ignore=shutil.ignore_patterns("__pycache__"))
            android = root / "packaging/android-tv"
            android.mkdir()
            for filename in ("build.py", "AndroidManifest.xml"):
                shutil.copyfile(ROOT / "packaging/android-tv" / filename, android / filename)
            shutil.copyfile(ROOT / "Cargo.lock", root / "Cargo.lock")
            # Keep the fixture ahead of the pinned release when the draft is refreshed.
            prefix, patch = validate.DRAFT_VERSION.rsplit(".", 1)
            next_version = f"{prefix}.{int(patch) + 1}"
            next_code = validate.expected_version_code(next_version)
            (root / "Cargo.toml").write_text(
                f'[workspace.package]\nversion = "{next_version}"\n', "utf-8"
            )
            self.assertEqual(validate.check_repo_cross_references(root), [])

            paths = [fdroid / "org.jetfin.tv.yml", fdroid / "recipes/proposed-build-metadata.yml"]
            original = paths[0].read_text("utf-8")
            for field, value in (
                ("Disabled", False), ("disable", None), ("commit", "a" * 40),
                ("CurrentVersion", next_version), ("CurrentVersionCode", next_code),
                ("versionName", next_version), ("versionCode", next_code),
                ("output", "wrong.apk"), ("Builds", [{}, {}]),
            ):
                with self.subTest(field=field):
                    doc = yaml.safe_load(original)
                    target = doc if field in doc else doc["Builds"][0]
                    target[field] = value
                    for path in paths:
                        path.write_text(yaml.safe_dump(doc), "utf-8")
                    errors, _ = validate.check_metadata_yaml(root)
                    self.assertTrue(errors)
                    self.assertTrue(any("workspace version" in error
                                        for error in validate.check_repo_cross_references(root)))

    def test_validator_does_not_depend_on_snap_or_nix(self):
        self.assertFalse(hasattr(validate, "check_nix"))
        self.assertFalse(hasattr(validate, "check_snap"))
        text = (RECIPES / "validate_recipes.py").read_text("utf-8")
        self.assertNotIn("packaging/snap", text)
        self.assertNotIn("packaging/stores/nix", text)

    def test_python_sources_compile(self):
        self.assertEqual(validate.check_python_syntax(), [])


if __name__ == "__main__":
    unittest.main()
