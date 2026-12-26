#!/usr/bin/env python3
"""Regenerate or verify NOTICE and THIRD_PARTY_LICENSES.md from Cargo.lock."""

from __future__ import annotations

import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tomllib

ROOT = Path(__file__).resolve().parents[1]
NOTICE = ROOT / "NOTICE"
THIRD_PARTY = ROOT / "THIRD_PARTY_LICENSES.md"

TABLE_ROW_RE = re.compile(r"^\| ([^\s|]+) \| ([0-9][^\s|]*) \| (.*?) \|$", re.M)


def parse_existing_sections(text: str) -> tuple[str, str]:
    marker = "| Crate | Version | License |\n| --- | --- | --- |\n"
    idx = text.index(marker)
    header = text[: idx + len(marker)]
    tail_idx = text.find("\n## libmpv", idx)
    tail = text[tail_idx:] if tail_idx != -1 else "\n"
    return header, tail


def parse_table_pairs(text: str) -> set[tuple[str, str]]:
    return {(name, version) for name, version, _ in TABLE_ROW_RE.findall(text)}


def parse_existing_licenses(text: str) -> dict[tuple[str, str], str]:
    return {(name, version): lic.strip() for name, version, lic in TABLE_ROW_RE.findall(text)}


def lock_packages() -> set[tuple[str, str]]:
    data = tomllib.loads((ROOT / "Cargo.lock").read_text("utf-8"))
    return {
        (pkg["name"], pkg["version"])
        for pkg in data["package"]
        if "source" in pkg
    }


def metadata_licenses() -> dict[tuple[str, str], str]:
    out = subprocess.check_output(
        ["cargo", "metadata", "--format-version", "1", "--locked", "--offline"],
        cwd=ROOT,
        text=True,
    )
    meta = json.loads(out)
    result: dict[tuple[str, str], str] = {}
    for pkg in meta["packages"]:
        if not pkg.get("source"):
            continue
        lic = pkg.get("license") or pkg.get("license_file") or "SEE-UPSTREAM"
        result[(pkg["name"], pkg["version"])] = lic
    return result


def cargo_registry_license(name: str, version: str) -> str | None:
    cargo_home = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo"))
    src_root = cargo_home / "registry" / "src"
    if not src_root.is_dir():
        return None
    target_dir = f"{name}-{version}"
    for index_dir in src_root.iterdir():
        manifest = index_dir / target_dir / "Cargo.toml"
        if manifest.is_file():
            data = tomllib.loads(manifest.read_text("utf-8"))
            pkg = data.get("package", {})
            lic = pkg.get("license")
            if isinstance(lic, str) and lic.strip():
                return lic.strip()
            lic_file = pkg.get("license-file")
            if isinstance(lic_file, str) and lic_file.strip():
                return lic_file.strip()
    return None


def build_table(lock: set[tuple[str, str]]) -> str:
    meta = metadata_licenses()
    existing = parse_existing_licenses(NOTICE.read_text("utf-8"))
    rows: list[str] = []
    missing_lic: list[str] = []
    for name, version in sorted(lock, key=lambda pair: (pair[0].lower(), pair[0], pair[1])):
        lic = meta.get((name, version))
        if not lic or lic == "SEE-UPSTREAM":
            reg_lic = cargo_registry_license(name, version)
            if reg_lic:
                lic = reg_lic
        if not lic or lic == "SEE-UPSTREAM":
            lic = existing.get((name, version), "SEE-UPSTREAM")
        if lic == "SEE-UPSTREAM":
            missing_lic.append(f"{name} {version}")
        rows.append(f"| {name} | {version} | {lic} |")
    if missing_lic:
        print(f"warning: unresolved license string for {len(missing_lic)} crates: {missing_lic[:10]}", file=sys.stderr)
    return "\n".join(rows) + "\n"


def check_freshness() -> int:
    lock = lock_packages()
    notice_text = NOTICE.read_text("utf-8")
    third_text = THIRD_PARTY.read_text("utf-8") if THIRD_PARTY.exists() else notice_text
    notice_pairs = parse_table_pairs(notice_text)
    third_pairs = parse_table_pairs(third_text)
    missing = sorted(lock - notice_pairs)
    stale = sorted(notice_pairs - lock)
    if missing or stale or notice_pairs != third_pairs:
        print(
            f"NOTICE/THIRD_PARTY_LICENSES mismatch: "
            f"missing={len(missing)}, stale={len(stale)}, tables_equal={notice_pairs == third_pairs}",
            file=sys.stderr,
        )
        return 1
    print(f"OK: {len(lock)} locked third-party crates match NOTICE and any local mirror")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="Verify freshness without writing")
    args = parser.parse_args()
    if args.check:
        return check_freshness()
    lock = lock_packages()
    header, tail = parse_existing_sections(NOTICE.read_text("utf-8"))
    rendered = header + build_table(lock) + tail
    NOTICE.write_text(rendered, encoding="utf-8", newline="\n")
    THIRD_PARTY.write_text(rendered, encoding="utf-8", newline="\n")
    print(f"Updated NOTICE and THIRD_PARTY_LICENSES.md with {len(lock)} external crates.")
    return check_freshness()


if __name__ == "__main__":
    raise SystemExit(main())
