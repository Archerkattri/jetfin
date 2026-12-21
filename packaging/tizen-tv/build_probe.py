#!/usr/bin/env python3
"""Build and verify the unsigned Jetfin Tizen packaging probe (.wgt).

The probe is a minimal Tizen Web widget that checks the supported retail TV
package container and widget manifest fields. It is deliberately NOT a Jetfin
client: it has no Jellyfin API code, network access, playback, or egui code.
The archive is unsigned and therefore cannot be installed on a retail TV or
uploaded to Samsung TV Seller Office without Samsung signing certificates.
"""

from __future__ import annotations

import argparse
import hashlib
import re
import struct
import sys
import tomllib
import zipfile
import zlib
from pathlib import Path
import xml.etree.ElementTree as ET

ROOT = Path(__file__).resolve().parents[2]
HERE = Path(__file__).resolve().parent
PROBE = HERE / "probe"
ICON_RGBA = ROOT / "packaging/icons/kattri-128.rgba"
DEFAULT_OUT = ROOT / "target/tizen-tv"
FILES = ("config.xml", "icon.png", "index.html", "main.js")
ICON_SIZE = 128

WIDGET_NS = "http://www.w3.org/ns/widgets"
TIZEN_NS = "http://tizen.org/ns/widgets"
SCREEN_FEATURE = "http://tizen.org/feature/screen.size.normal.1080.1920"
ZIP_TIMESTAMP = (1980, 1, 1, 0, 0, 0)
VERSION_PATTERN = re.compile(r"^(\d+)\.(\d+)\.(\d+)$")


def workspace_version() -> str:
    manifest = tomllib.loads((ROOT / "Cargo.toml").read_text("utf-8"))
    version = manifest["workspace"]["package"]["version"]
    validate_version(version)
    return version


def validate_version(version: str) -> tuple[int, int, int]:
    """Validate the Tizen TV Seller Office package version range."""
    match = VERSION_PATTERN.fullmatch(version)
    if not match:
        raise ValueError(f"workspace version {version!r} is not x.y.z")
    major, minor, patch = (int(part) for part in match.groups())
    if not (0 <= major <= 255 and 0 <= minor <= 255 and 0 <= patch <= 65535):
        raise ValueError(f"workspace version {version!r} is outside Tizen TV package limits")
    return major, minor, patch


def make_icon_png(rgba: bytes) -> bytes:
    if len(rgba) != ICON_SIZE * ICON_SIZE * 4:
        raise ValueError(f"expected {ICON_SIZE * ICON_SIZE * 4} RGBA bytes, got {len(rgba)}")

    rows = bytearray()
    stride = ICON_SIZE * 4
    for row in range(ICON_SIZE):
        rows.append(0)
        rows.extend(rgba[row * stride : (row + 1) * stride])

    def chunk(kind: bytes, data: bytes) -> bytes:
        checksum = zlib.crc32(kind + data) & 0xFFFFFFFF
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", checksum)

    header = struct.pack(">IIBBBBB", ICON_SIZE, ICON_SIZE, 8, 6, 0, 0, 0)
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", header)
        + chunk(b"IDAT", zlib.compress(bytes(rows), 9))
        + chunk(b"IEND", b"")
    )


def stamped_config(version: str) -> bytes:
    validate_version(version)
    text = (PROBE / "config.xml").read_text("utf-8")
    placeholder = 'version="0.0.0"'
    if text.count(placeholder) != 1:
        raise ValueError("probe config.xml must contain exactly one version=\"0.0.0\" placeholder")
    return text.replace(placeholder, f'version="{version}"', 1).encode("utf-8")


def validate_config(config: bytes, version: str, present_files: set[str]) -> dict[str, str]:
    root = ET.fromstring(config)
    if root.tag != f"{{{WIDGET_NS}}}widget":
        raise ValueError("config.xml root must be a W3C widget element")
    if root.get("version") != version:
        raise ValueError(f"config.xml version {root.get('version')!r} does not match {version!r}")

    name = root.findtext(f"{{{WIDGET_NS}}}name")
    if not name or name != "Jetfin Tizen Probe":
        raise ValueError("config.xml must name the probe, not the Jetfin client")

    content = root.find(f"{{{WIDGET_NS}}}content")
    content_src = content.get("src") if content is not None else None
    if content_src not in present_files:
        raise ValueError("config.xml content start file is missing from the package")

    icon = root.find(f"{{{WIDGET_NS}}}icon")
    icon_src = icon.get("src") if icon is not None else None
    if icon_src not in present_files:
        raise ValueError("config.xml icon file is missing from the package")

    features = {item.get("name") for item in root.findall(f"{{{WIDGET_NS}}}feature")}
    if SCREEN_FEATURE not in features:
        raise ValueError("config.xml must declare the TV screen-size feature")

    application = root.find(f"{{{TIZEN_NS}}}application")
    if application is None:
        raise ValueError("config.xml is missing tizen:application")
    package = application.get("package", "")
    app_id = application.get("id", "")
    required_version = application.get("required_version", "")
    if not package or app_id != f"{package}.JetfinProbe":
        raise ValueError("tizen:application id does not match its package id")
    if not re.fullmatch(r"\d+\.\d+", required_version):
        raise ValueError(f"tizen:application required_version {required_version!r} is not x.y")

    profile = root.find(f"{{{TIZEN_NS}}}profile")
    if profile is None or profile.get("name") != "tv-samsung":
        raise ValueError("config.xml must select the tv-samsung profile")

    return {
        "version": version,
        "package": package,
        "application_id": app_id,
        "content": content_src,
        "icon": icon_src,
    }


def staged_files(version: str) -> dict[str, bytes]:
    return {
        "config.xml": stamped_config(version),
        "icon.png": make_icon_png(ICON_RGBA.read_bytes()),
        "index.html": (PROBE / "index.html").read_bytes(),
        "main.js": (PROBE / "main.js").read_bytes(),
    }


def write_widget(out_path: Path, files: dict[str, bytes]) -> None:
    out_path.parent.mkdir(parents=True, exist_ok=True)
    temporary = out_path.with_name(out_path.name + ".tmp")
    try:
        with zipfile.ZipFile(temporary, "w", compression=zipfile.ZIP_DEFLATED) as archive:
            for name in FILES:
                info = zipfile.ZipInfo(name, date_time=ZIP_TIMESTAMP)
                info.compress_type = zipfile.ZIP_DEFLATED
                info.create_system = 0
                info.external_attr = 0
                archive.writestr(info, files[name], compress_type=zipfile.ZIP_DEFLATED, compresslevel=9)
        temporary.replace(out_path)
    finally:
        temporary.unlink(missing_ok=True)


def verify_package(path: Path, version: str) -> dict[str, str]:
    try:
        with zipfile.ZipFile(path) as archive:
            names = archive.namelist()
            if len(names) != len(set(names)):
                raise ValueError("package contains duplicate entries")
            if set(names) != set(FILES):
                raise ValueError(
                    f"probe package entries {sorted(names)} do not match {sorted(FILES)}; "
                    "signed or modified packages are outside this probe's verification scope"
                )
            if archive.testzip() is not None:
                raise ValueError("package archive failed its CRC check")
            files = {name: archive.read(name) for name in FILES}
    except zipfile.BadZipFile as error:
        raise ValueError(f"{path} is not a readable zip archive: {error}") from error

    if not files["index.html"]:
        raise ValueError("index.html is empty")
    if b"not the Jetfin client" not in files["index.html"]:
        raise ValueError("index.html must identify the probe as not the Jetfin client")
    if not files["main.js"]:
        raise ValueError("main.js is empty")
    if files["icon.png"] != make_icon_png(ICON_RGBA.read_bytes()):
        raise ValueError("icon.png does not match the repository Jetfin icon")
    return validate_config(files["config.xml"], version, set(FILES))


def build(out_dir: Path) -> Path:
    version = workspace_version()
    files = staged_files(version)
    validate_config(files["config.xml"], version, set(FILES))
    target = out_dir / f"jetfin-tizen-probe-{version}.wgt"
    write_widget(target, files)
    verify_package(target, version)
    return target


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        while chunk := handle.read(1024 * 1024):
            digest.update(chunk)
    return digest.hexdigest()


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument(
        "--out-dir",
        type=Path,
        default=DEFAULT_OUT,
        help=f"output directory (default: {DEFAULT_OUT})",
    )
    parser.add_argument(
        "--verify",
        type=Path,
        metavar="WGT",
        help="verify an existing unsigned probe package instead of building one",
    )
    args = parser.parse_args(argv)

    try:
        if args.verify is not None:
            summary = verify_package(args.verify, workspace_version())
            print(f"Verified unsigned Tizen probe: {args.verify}")
            print(f"Application ID: {summary['application_id']} (version {summary['version']})")
            return 0

        target = build(args.out_dir)
    except (OSError, ValueError, ET.ParseError) as error:
        print(f"error: {error}", file=sys.stderr)
        return 1

    print(f"Built unsigned Tizen probe package: {target}")
    print(f"SHA-256: {sha256_file(target)}")
    print("Contents: " + ", ".join(FILES))
    print(
        "Status: UNSIGNED packaging probe, not the Jetfin client. It cannot be installed on a "
        "retail TV or uploaded to TV Seller Office without Samsung signing certificates."
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
