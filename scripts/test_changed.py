"""Run a local Cargo test pass for edited packages. Full CI remains authoritative."""
import argparse
import json
import os
from pathlib import Path
import subprocess

ROOT = Path(__file__).resolve().parents[1]


def changed_paths(base):
    # Disabling rename detection includes both sides of moves between packages.
    paths = set()
    for args in (["diff", "--no-renames", "--name-only", "-z", "--end-of-options", base, "--"],
                 ["ls-files", "--others", "--exclude-standard", "-z"]):
        data = subprocess.check_output(["git", *args], cwd=ROOT)
        paths.update(os.fsdecode(item) for item in data.split(b"\0") if item)
    return paths


def select(paths, packages):
    """Return an empty list for a full run when scope is uncertain."""
    names = set()
    for path in paths:
        folder, sep, _ = path.rpartition("/")
        if not sep or not path.endswith(".rs"):
            return []
        while folder and folder not in packages:
            folder = folder.rpartition("/")[0]
        if not folder or not path.startswith((folder + "/src/", folder + "/tests/")):
            return []
        names.add(packages[folder])
    return sorted(names)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--base", default="HEAD", help="Git revision to compare with the working tree")
    parser.add_argument("--dry-run", action="store_true")
    args = parser.parse_args()
    paths = changed_paths(args.base)
    metadata = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--locked", "--offline", "--no-deps", "--format-version", "1"],
        cwd=ROOT,
    ))
    packages = {Path(pkg["manifest_path"]).parent.relative_to(ROOT).as_posix(): pkg["name"]
                for pkg in metadata["packages"]}
    names = select(paths, packages)
    command = ["cargo", "test", "--locked"]
    if names:
        for name in names:
            command.extend(["-p", name])
    else:
        command.append("--workspace")
    print(" ".join(command), flush=True)
    if not args.dry_run:
        return subprocess.call(command, cwd=ROOT)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
