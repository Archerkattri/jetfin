"""Exercise the embedded macOS updater cleanup with disposable app directories."""

import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SOURCE = ROOT / "proofs/egui-client/src/worker/release_check.rs"


def resolve_posix_shell():
    if sys.platform == "win32":
        for env_key in ("ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA", "USERPROFILE"):
            base = os.environ.get(env_key)
            if not base:
                continue
            for rel in (
                r"Git\bin\sh.exe",
                r"Git\bin\bash.exe",
                r"Git\usr\bin\sh.exe",
                r"Programs\Git\bin\sh.exe",
                r"Programs\Git\bin\bash.exe",
            ):
                candidate = Path(base) / rel
                if candidate.is_file():
                    return str(candidate)
    for name in ("sh", "bash"):
        found = shutil.which(name)
        if found and not (sys.platform == "win32" and "system32" in found.lower()):
            return found
    return shutil.which("sh") or shutil.which("bash")


class MacRollback(unittest.TestCase):
    def test_cleanup(self):
        source = SOURCE.read_text(encoding="utf-8")
        script = source.split('let script = r#"', 1)[1].split('"#;', 1)[0].replace("\r\n", "\n")
        shell = resolve_posix_shell()
        self.assertIsNotNone(shell)
        subprocess.run([shell, "-n"], input=script.encode("utf-8"), check=True)
        cleanups = script.split("cleanup() {")[1:]
        self.assertEqual(len(cleanups), 2)
        for index, body in enumerate(cleanups):
            cleanup = "cleanup() {" + body.split("trap cleanup EXIT", 1)[0]
            modes = ["success", "restore", "occupied", "move_failed", "legacy"]
            if index == 0:
                modes.append("launch_failed")
            for mode in modes:
                with self.subTest(helper=index, mode=mode), tempfile.TemporaryDirectory() as tmp:
                    root = Path(tmp)
                    backup = root / "stage/Previous.app"
                    backup.mkdir(parents=True)
                    (backup / "old").touch()
                    dest = root / ("Old Name.app" if mode == "legacy" else "Jetfin.app")
                    launch = root / "Jetfin.app"
                    if mode in ("success", "occupied", "legacy", "launch_failed"):
                        launch.mkdir()
                        (launch / "other").touch()
                    prelude = """
set -eu
stage=stage
mnt=""
dest_app="$1"
launch_app=Jetfin.app
swapped=0
notify_failure() { :; }
open() { :; }
"""
                    if mode == "move_failed":
                        prelude += "mv() { return 1; }\n"
                    if mode == "launch_failed":
                        prelude += "swapped=1\n"
                    command = "true" if mode == "success" else "exit 23"
                    result = subprocess.run(
                        [shell, "-c", prelude + cleanup + "trap cleanup EXIT\n" + command,
                         "fixture", dest.name],
                        cwd=tmp, capture_output=True, text=True, timeout=30,
                    )
                    self.assertEqual(result.returncode, 0 if mode == "success" else 23,
                                     result.stderr)
                    if mode in ("occupied", "move_failed"):
                        self.assertTrue((backup / "old").exists())
                    else:
                        self.assertFalse(backup.parent.exists())
                    if mode in ("restore", "legacy", "launch_failed"):
                        self.assertTrue((dest / "old").exists())
                    if mode in ("success", "occupied", "legacy"):
                        self.assertTrue((launch / "other").exists())


if __name__ == "__main__":
    unittest.main()
