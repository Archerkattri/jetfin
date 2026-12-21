#!/usr/bin/env python3
"""Tests for the unsigned Tizen packaging probe builder."""

from __future__ import annotations

import subprocess
import sys
import tempfile
import unittest
import zipfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

import build_probe  # noqa: E402


class BuildProbeTests(unittest.TestCase):
    def test_build_is_reproducible(self) -> None:
        with tempfile.TemporaryDirectory() as first, tempfile.TemporaryDirectory() as second:
            one = build_probe.build(Path(first))
            two = build_probe.build(Path(second))
            self.assertEqual(one.name, f"jetfin-tizen-probe-{build_probe.workspace_version()}.wgt")
            self.assertEqual(one.read_bytes(), two.read_bytes())
            self.assertEqual(build_probe.sha256_file(one), build_probe.sha256_file(two))

    def test_package_has_only_unsigned_probe_entries(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            target = build_probe.build(Path(directory))
            with zipfile.ZipFile(target) as archive:
                self.assertEqual(archive.namelist(), list(build_probe.FILES))
                self.assertNotIn("author-signature.xml", archive.namelist())
                self.assertNotIn("signature1.xml", archive.namelist())
                self.assertTrue(archive.read("icon.png").startswith(b"\x89PNG\r\n\x1a\n"))

            summary = build_probe.verify_package(target, build_probe.workspace_version())
            self.assertEqual(summary["application_id"], "kattrijetf.JetfinProbe")
            self.assertEqual(summary["version"], build_probe.workspace_version())

    def test_verify_rejects_missing_entry(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            target = build_probe.build(Path(directory))
            tampered = Path(directory) / "tampered.wgt"
            with zipfile.ZipFile(target) as source, zipfile.ZipFile(tampered, "w") as sink:
                for name in build_probe.FILES:
                    if name != "main.js":
                        sink.writestr(name, source.read(name))
            with self.assertRaisesRegex(ValueError, "do not match"):
                build_probe.verify_package(tampered, build_probe.workspace_version())

    def test_verify_rejects_non_zip(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            bogus = Path(directory) / "bogus.wgt"
            bogus.write_bytes(b"not a zip")
            with self.assertRaisesRegex(ValueError, "not a readable zip archive"):
                build_probe.verify_package(bogus, build_probe.workspace_version())

    def test_version_ranges(self) -> None:
        self.assertEqual(build_probe.validate_version("1.0.12"), (1, 0, 12))
        for bad in ("1.0", "1.0.0.1", "1.256.0", "1.0.65536", "x.y.z"):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                build_probe.validate_version(bad)

    def test_cli_build_then_verify(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            script = HERE / "build_probe.py"
            built = subprocess.run(
                [sys.executable, str(script), "--out-dir", directory],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(built.returncode, 0, built.stderr)
            self.assertIn("UNSIGNED packaging probe", built.stdout)
            target = Path(directory) / f"jetfin-tizen-probe-{build_probe.workspace_version()}.wgt"
            self.assertTrue(target.is_file())

            verified = subprocess.run(
                [sys.executable, str(script), "--verify", str(target)],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(verified.returncode, 0, verified.stderr)
            self.assertIn("Verified unsigned Tizen probe", verified.stdout)


if __name__ == "__main__":
    unittest.main()
