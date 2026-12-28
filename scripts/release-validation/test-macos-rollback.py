"""Exercise the embedded macOS updater cleanup with disposable app directories."""

import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SOURCE = ROOT / "proofs/egui-client/src/worker/release_check.rs"


class MacRollback(unittest.TestCase):
    def test_cleanup(self):
        source = SOURCE.read_text(encoding="utf-8")
        script = source.split('let script = r#"', 1)[1].split('"#;', 1)[0]
        shell = shutil.which("sh") or shutil.which("bash")
        self.assertIsNotNone(shell)
        subprocess.run([shell, "-n"], input=script, text=True, check=True)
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
                        cwd=tmp, capture_output=True, text=True, timeout=10,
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
