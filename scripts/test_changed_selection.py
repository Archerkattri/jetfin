"""Regression cases for the local Rust test selector."""
import unittest

from scripts.test_changed import select


class SelectionTests(unittest.TestCase):
    packages = {"crates/a": "alpha", "proofs/b": "beta"}

    def test_mixed_package_edits(self):
        paths = ["crates/a/src/lib.rs", "crates/a/src/sub/mod.rs", "proofs/b/tests/check.rs"]
        self.assertEqual(select(paths, self.packages), ["alpha", "beta"])

    def test_full_workspace_fallback(self):
        self.assertEqual(select([], self.packages), [])
        for path in ("Cargo.lock", "crates/a/build.rs", "other/src/foo.rs", "crates/a/src/data.bin"):
            with self.subTest(path=path):
                self.assertEqual(select(["crates/a/src/lib.rs", path], self.packages), [])


if __name__ == "__main__":
    unittest.main()
