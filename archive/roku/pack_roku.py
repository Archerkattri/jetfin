"""Validate and package the Roku channel with stable ZIP metadata and entry order."""
import hashlib
import json
import re
import struct
import tomllib
import xml.etree.ElementTree as ET
import zipfile
import zlib
from pathlib import Path

ROOT = Path(__file__).resolve().parent
FOLDERS = {"source": {".brs"}, "components": {".xml", ".brs", ".json"}, "images": {".png"}}
SIZES = {
    "mm_icon_focus_fhd": (540, 405),
    "mm_icon_focus_hd": (290, 218),
    "splash_screen_fhd": (1920, 1080),
    "splash_screen_hd": (1280, 720),
    "splash_screen_sd": (720, 480),
}
BUILTIN_EXTENDS = {
    "Scene",
    "Task",
    "Group",
    "Rectangle",
    "Label",
    "Poster",
    "RowList",
    "Timer",
    "Video",
    "ContentNode",
}
MAX_SOURCE_BYTES = 512 * 1024


def check(condition, message):
    if not condition:
        raise ValueError(message)


def asset_files():
    files = {"manifest": (ROOT / "manifest").read_bytes()}
    for directory, extensions in FOLDERS.items():
        for path in (ROOT / directory).rglob("*"):
            check(path.is_file(), f"Unexpected directory {path.relative_to(ROOT)}")
            if path.is_file():
                check(path.suffix in extensions, f"Unsupported file type {path.relative_to(ROOT)}")
                data = path.read_bytes()
                check(len(data) <= MAX_SOURCE_BYTES or path.suffix == ".png",
                      f"{path.relative_to(ROOT)} exceeds the source size limit")
                files[path.relative_to(ROOT).as_posix()] = data
    for name in files:
        check(len(name.encode("ascii")) == len(name) and name.isprintable(),
              f"Non-ASCII or control character in path {name!r}")
    folded = {}
    for name in files:
        key = name.lower()
        check(key not in folded, f"Case-insensitive path collision: {folded.get(key)} and {name}")
        folded[key] = name
    return files


def png_size(data, *, rgba=False):
    check(data.startswith(b"\x89PNG\r\n\x1a\n"), "Invalid PNG signature")
    offset = 8
    chunks = []
    size = None
    while offset + 12 <= len(data):
        length, kind = struct.unpack_from(">I4s", data, offset)
        end = offset + 8 + length
        check(end + 4 <= len(data), "Truncated PNG chunk")
        value = data[offset + 8:end]
        crc, = struct.unpack_from(">I", data, end)
        check(zlib.crc32(kind + value) == crc, "Invalid PNG chunk CRC")
        chunks.append(kind)
        if kind == b"IHDR":
            width, height, depth, color, *_ = struct.unpack(">2I5B", value)
            expected_color = 6 if rgba else 2
            check(depth == 8 and color == expected_color, "PNG must be 8-bit RGBA" if rgba else "PNG must be opaque 8-bit RGB")
            size = width, height
        offset = end + 4
    check(chunks and chunks[0] == b"IHDR" and chunks[-1] == b"IEND" and b"IDAT" in chunks
          and b"tRNS" not in chunks and offset == len(data), "Invalid PNG structure")
    return size


def parse_manifest(data):
    check(data.endswith(b"\n"), "Roku manifest requires a final newline")
    text = data.decode("ascii")
    manifest = {}
    for number, line in enumerate(text.splitlines(), 1):
        if not line or line.startswith("#"):
            continue
        check("=" in line, f"manifest:{number}: expected key=value")
        key, value = line.split("=", 1)
        check(re.fullmatch(r"[a-z0-9_]+", key) is not None, f"manifest:{number}: invalid key {key!r}")
        check(key not in manifest, f"manifest:{number}: duplicate key {key}")
        manifest[key] = value
    return manifest


def strip_comments(line):
    result = []
    in_string = False
    index = 0
    while index < len(line):
        char = line[index]
        if in_string:
            result.append(char)
            if char == '"':
                if index + 1 < len(line) and line[index + 1] == '"':
                    result.append('"')
                    index += 2
                    continue
                in_string = False
            index += 1
            continue
        if char == '"':
            in_string = True
            result.append(char)
        elif char == "'":
            break
        else:
            result.append(char)
        index += 1
    check(not in_string, "unclosed quoted string")
    return "".join(result)


def code_only(line):
    result = []
    in_string = False
    index = 0
    while index < len(line):
        char = line[index]
        if in_string:
            if char == '"':
                if index + 1 < len(line) and line[index + 1] == '"':
                    index += 2
                    continue
                in_string = False
            index += 1
            continue
        if char == '"':
            in_string = True
            result.append('""')
            index += 1
            continue
        if char == "'":
            break
        result.append(char)
        index += 1
    check(not in_string, "unclosed quoted string")
    return " ".join("".join(result).split()).lower()


def check_brightscript(path, source):
    procedures = []
    names = set()
    stack = []
    for number, raw in enumerate(source.splitlines(), 1):
        try:
            line = code_only(raw)
        except ValueError as error:
            raise ValueError(f"{path}:{number}: {error}")
        if not line:
            continue
        location = f"{path}:{number}"

        end = re.fullmatch(r"end\s+(sub|function|if|for|while|try)", line)
        if end:
            kind = end.group(1)
            if kind in ("sub", "function"):
                check(len(stack) == 1 and stack[-1][0] == "proc" and stack[-1][1] == kind,
                      f"{location}: unexpected end {kind}")
                stack.pop()
            else:
                check(stack and stack[-1][0] == kind, f"{location}: unexpected end {kind}")
                stack.pop()
            continue
        if re.fullmatch(r"next(\s+[a-z_][a-z0-9_]*)?", line):
            check(stack and stack[-1][0] == "for", f"{location}: unexpected next")
            stack.pop()
            continue
        if re.fullmatch(r"wend", line):
            check(stack and stack[-1][0] == "while", f"{location}: unexpected wend")
            stack.pop()
            continue

        start = re.match(r"^(sub|function)\s+([a-z_][a-z0-9_]*)\s*\(", line)
        if start:
            check(not stack, f"{location}: nested procedure")
            tail = line[start.end():]
            check(")" in tail, f"{location}: procedure parameter list is not closed")
            name = start.group(2)
            check(name not in names, f"{location}: duplicate procedure {name}")
            names.add(name)
            procedures.append(name)
            stack.append(("proc", start.group(1), name))
            continue

        if re.match(r"^else\s*if\b", line):
            check(stack and stack[-1][0] == "if", f"{location}: else if outside if")
            continue
        if line == "else":
            check(stack and stack[-1][0] == "if", f"{location}: else outside if")
            continue
        if line.startswith("catch") and (line == "catch" or line.startswith("catch ")):
            check(stack and stack[-1][0] == "try", f"{location}: catch outside try")
            continue
        if line == "try":
            check(stack, f"{location}: try outside procedure")
            stack.append(("try",))
            continue

        if re.match(r"^if\b", line):
            check(stack, f"{location}: if outside procedure")
            match = re.search(r"\bthen\b(.*)$", line)
            if match is None:
                stack.append(("if",))
            else:
                tail = match.group(1).strip()
                if tail == "":
                    stack.append(("if",))
            continue
        if re.match(r"^for\b", line):
            check(stack, f"{location}: for outside procedure")
            stack.append(("for",))
            continue
        if re.match(r"^while\b", line):
            check(stack, f"{location}: while outside procedure")
            stack.append(("while",))
            continue
        if re.match(r"^(sub|function)\b", line):
            raise ValueError(f"{location}: malformed procedure declaration")

        check(stack, f"{location}: code outside procedure")

    check(not stack, f"{path}: missing or unclosed block")

    callbacks = set()
    node_ids = set()
    for raw in source.splitlines():
        no_comments = strip_comments(raw)
        for match in re.finditer(
                r'\.\s*observefield(?:scoped)?\s*\(\s*"[^"]*"\s*,\s*"([A-Za-z_][A-Za-z0-9_]*)"',
                no_comments, re.I):
            callbacks.add(match.group(1).lower())
        for match in re.finditer(r'\bfindnode\s*\(\s*"([A-Za-z_][A-Za-z0-9_]*)"\s*\)',
                                 no_comments, re.I):
            node_ids.add(match.group(1))
    task_functions = set()
    for raw in source.splitlines():
        no_comments = strip_comments(raw)
        for match in re.finditer(
                r'\bfunctionname\s*=\s*"([A-Za-z_][A-Za-z0-9_]*)"', no_comments, re.I):
            task_functions.add(match.group(1).lower())
    return {name.lower() for name in procedures}, callbacks, node_ids, task_functions


def validate_component(path, data, files, component_names, brightscript):
    component = ET.fromstring(data)
    stem = Path(path).stem
    check(component.tag == "component" and component.attrib.get("name") == stem,
          f"{path} component name must match file name")
    extends = component.attrib.get("extends", "")
    check(extends in BUILTIN_EXTENDS or extends in component_names,
          f"{path} extends unknown component {extends!r}")
    scripts = []
    for script in component.findall("script"):
        uri = script.attrib.get("uri", "")
        check(uri.startswith("pkg:/") and uri.endswith(".brs"),
              f"{path} script must be a pkg:/ .brs file")
        check(uri[5:] in files, f"{path} has missing script {uri}")
        scripts.append(uri[5:])
    check(scripts, f"{path} has no script")

    for node in component.iter():
        for attr, value in node.attrib.items():
            if value.startswith("pkg:/"):
                check(value[5:] in files, f"{path} has missing reference {value}")
            if attr == "itemComponentName":
                check(value in component_names, f"{path} references unknown component {value}")
                check(value != stem, f"{path} cannot use itself as itemComponentName")
            if attr == "onChange":
                check(re.fullmatch(r"[A-Za-z_][A-Za-z0-9_]*", value) is not None,
                      f"{path} has invalid onChange callback {value!r}")
    ids = []
    for node in component.iter():
        if "id" in node.attrib:
            ids.append(node.attrib["id"])
    check(len(ids) == len(set(ids)), f"{path} has duplicate node ids")

    procedures = set()
    callbacks = set()
    found_nodes = set()
    task_functions = set()
    owners = {}
    for script_path in scripts:
        procs, cbs, nodes, funcs = brightscript[script_path]
        for name in procs:
            check(name not in owners, f"{path} defines procedure {name} in both {owners.get(name)} and {script_path}")
            owners[name] = script_path
        procedures.update(procs)
        callbacks.update(cbs)
        found_nodes.update(nodes)
        task_functions.update(funcs)
    for node in component.iter():
        handler = node.attrib.get("onChange")
        if handler:
            check(handler.lower() in procedures,
                  f"{path} onChange callback {handler} is not defined in the component scripts")
    for callback in callbacks:
        check(callback in procedures,
              f"{path} ObserveField callback {callback} is not defined in the component scripts")
    for function_name in task_functions:
        check(function_name in procedures,
              f"{path} task function {function_name} is not defined in the component scripts")
    for node_id in found_nodes:
        check(node_id in ids, f"{path} FindNode({node_id!r}) is not defined in the component XML")
    return owners


def validate(files):
    manifest = parse_manifest(files["manifest"])
    check(manifest.get("title") == "Jetfin" and manifest.get("ui_resolutions") == "fhd"
          and manifest.get("supports_input_launch") == "1", "Missing required Jetfin manifest fields")
    version = ".".join(manifest.get(k, "") for k in ("major_version", "minor_version", "build_version"))
    check(re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", version), "Invalid manifest version")
    workspace = tomllib.loads((ROOT.parents[1] / "Cargo.toml").read_text("utf-8"))
    # Roku's three numeric fields cannot encode the dev suffix. Keep it on
    # the archive so a nightly cannot overwrite the stable ZIP.
    release = workspace["workspace"]["package"]["version"]
    check(re.fullmatch(re.escape(version) + r"(?:-dev\.[1-9][0-9]*)?", release),
          f"manifest version {version} must match workspace version {release}")
    for key in ("major_version", "minor_version", "build_version"):
        check(manifest.get(key, "").isdigit(), f"manifest {key} must be digits")
    check(manifest.get("splash_min_time", "0").isdigit(), "manifest splash_min_time must be digits")

    shade_path = "images/backdrop-shade.png"
    rgba_assets = {
        shade_path,
        "images/pill-white-l.png",
        "images/pill-white-r.png",
        "images/pill-dark-l.png",
        "images/pill-dark-r.png",
        "images/pill-nav-l.png",
        "images/pill-nav-r.png",
        "images/pill-ring-l.png",
        "images/pill-ring-r.png",
        "images/media-ring.png",
        "images/episode-ring.png",
        "images/person-ring.png",
        "images/dot-active.png",
        "images/dot-inactive.png",
        "images/avatar-circle.png",
        "images/search-icon.png",
    }
    pngs = {path: png_size(data, rgba=path in rgba_assets)
            for path, data in files.items() if path.endswith(".png")}
    for key, size in SIZES.items():
        uri = manifest.get(key, "")
        check(uri.startswith("pkg:/images/") and uri[5:] not in rgba_assets and pngs.get(uri[5:]) == size,
              f"{key} requires an opaque {size} PNG")
    for value in manifest.values():
        if value.startswith("pkg:/"):
            check(value[5:] in pngs, f"Missing manifest image {value}")

    xml_paths = sorted(path for path in files if path.endswith(".xml"))
    component_names = {Path(path).stem for path in xml_paths}
    brightscript = {}
    counts = dict(xml=0, json=0, brs=0)
    for path, data in sorted(files.items()):
        suffix = Path(path).suffix
        if suffix == ".xml":
            counts["xml"] += 1
        elif suffix == ".json":
            json.loads(data)
            counts["json"] += 1
        elif suffix == ".brs":
            try:
                source = data.decode("utf-8")
            except UnicodeDecodeError as error:
                raise ValueError(f"{path}: invalid UTF-8: {error}")
            brightscript[path] = check_brightscript(path, source)
            counts["brs"] += 1

    for path in xml_paths:
        validate_component(path, files[path], files, component_names, brightscript)
    check("source/main.brs" in brightscript, "source/main.brs is required")
    check("main" in brightscript["source/main.brs"][0], "source/main.brs must define Main")
    check("source/main.brs" not in {
        script for script in brightscript if script.startswith("components/")
    }, "main.brs must live in source")

    for path, data in files.items():
        if suffix_is_text(path):
            text = data.decode("utf-8")
            for ref in re.findall(r"pkg:/[A-Za-z0-9_./-]+", text):
                check(ref[5:] in files, f"{path} references missing asset {ref}")

    check("source/main.brs" in files and counts["xml"] and pngs, "Incomplete channel layout")
    print(f"Validated manifest, {len(pngs)} PNGs, {counts['xml']} XML, "
          f"{counts['json']} JSON, {counts['brs']} BrightScript files "
          f"({len(set().union(*[v[0] for v in brightscript.values()]))} procedures, block/callback checks)")
    return release


def suffix_is_text(path):
    return path == "manifest" or Path(path).suffix in {".xml", ".json", ".brs"}


def package():
    files = asset_files()
    version = validate(files)
    dist = ROOT / "dist"
    dist.mkdir(exist_ok=True)
    archive = dist / f"jetfin-roku-{version}.zip"
    with zipfile.ZipFile(archive, "w", compression=zipfile.ZIP_STORED) as output:
        for path, data in sorted(files.items()):
            entry = zipfile.ZipInfo(path, (1980, 1, 1, 0, 0, 0))
            entry.create_system = 3
            entry.external_attr = 0o100644 << 16
            output.writestr(entry, data)
    with zipfile.ZipFile(archive) as output:
        check(output.testzip() is None, "ZIP CRC verification failed")
        check(set(output.namelist()) == set(files), "Unexpected files in sideload ZIP")
        check({name.split("/")[0] for name in output.namelist()} == {"manifest", *FOLDERS}, "Incorrect ZIP root")
        check(output.namelist() == sorted(output.namelist()), "ZIP entries are not sorted")
        print(f"ZIP verified with {len(output.namelist())} root-relative entries")
    digest = hashlib.sha256(archive.read_bytes()).hexdigest()
    archive.with_suffix(".zip.sha256").write_bytes(f"{digest}  {archive.name}\n".encode("ascii"))
    print(f"Created {archive.relative_to(ROOT)} and .sha256")
    print(f"SHA-256 {digest}")


if __name__ == "__main__":
    package()
