"""Drive the packaged standalone mpv over JSON IPC and classify real rendered PNGs.

Usage: python standalone_pgs.py <mpv.com> <media.mkv> <output-directory>
No server, network, installs, or third-party Python packages are used.
"""
from __future__ import annotations

import json
import os
import pathlib
import subprocess
import sys
import time

from pgs_acceptance import decode_png, sha256


def metrics(path: pathlib.Path) -> dict[str, object]:
    width, height, pixels = decode_png(path)
    red = blue = visible = 0
    for offset in range(0, len(pixels), 4):
        r, g, b = pixels[offset : offset + 3]
        visible += max(r, g, b) > 16
        red += r >= 200 and g <= 80 and b <= 80
        blue += b >= 200 and r <= 80 and g <= 80
    return {"path": str(path), "sha256": sha256(path), "width": width, "height": height,
            "visible_pixels": visible, "red_pixels": red, "blue_pixels": blue}


def main() -> None:
    if len(sys.argv) != 4:
        raise SystemExit("usage: standalone_pgs.py <mpv.com> <media.mkv> <output-directory>")
    mpv, media, output = (pathlib.Path(value).resolve() for value in sys.argv[1:])
    if mpv.suffix.lower() == ".com":
        mpv = mpv.with_suffix(".exe")
    output.mkdir(parents=True, exist_ok=True)
    port_file = output / "ipc-port.txt"
    port_file.unlink(missing_ok=True)
    ipc_path = pathlib.Path(r"\\.\pipe\kattri-pgs-" + str(os.getpid()))
    ipc_path.unlink(missing_ok=True)
    command = [str(mpv), "--no-config", "--idle=yes", "--vo=gpu", "--ao=null", "--hwdec=no",
               "--pause=yes", "--sid=no", "--input-ipc-server=" + str(ipc_path)]
    runtime_dir = mpv.parent.parent / "dev"
    environment = dict(os.environ)
    environment["PATH"] = str(mpv.parent) + os.pathsep + str(runtime_dir) + os.pathsep + environment.get("PATH", "")
    log = (output / "mpv.log").open("wb")
    process = subprocess.Popen(command, stdout=log, stderr=subprocess.STDOUT, env=environment,
                               creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
                               cwd=str(mpv.parent))
    client = None
    reader = None
    records = []
    try:
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline:
            if process.poll() is not None:
                raise RuntimeError(f"mpv exited {process.returncode}")
            try:
                client = open(str(ipc_path), "r+b", buffering=0)
                reader = client
                break
            except OSError:
                if client is not None:
                    client.close()
            time.sleep(0.05)
        if client is None or reader is None:
            raise RuntimeError("mpv IPC port did not become ready")

        def request(command_name: str, *args: object) -> dict[str, object]:
            payload = {"command": [command_name, *args], "request_id": int(time.monotonic_ns())}
            started = time.perf_counter()
            client.write((json.dumps(payload) + "\n").encode())
            while True:
                line = reader.readline()
                if not line:
                    raise RuntimeError("mpv IPC closed")
                reply = json.loads(line)
                if reply.get("request_id") == payload["request_id"]:
                    elapsed = time.perf_counter() - started
                    if reply.get("error") != "success":
                        raise RuntimeError(f"{payload}: {reply}")
                    records.append({"command": payload, "elapsed_seconds": elapsed, "reply": reply})
                    return reply

        request("loadfile", str(media), "replace")
        time.sleep(1)
        request("set", "pause", "yes")
        request("seek", 2, "absolute+exact")
        time.sleep(0.5)
        captures = [
            ("disabled-red-paused", "no", 2, "yes"),
            ("enabled-red-paused", "1", 2, "yes"),
            ("enabled-red-playing", "1", 2, "no"),
            ("enabled-blue-paused-seek", "1", 7, "yes"),
            ("enabled-blue-playing-seek", "1", 7, "no"),
            ("disabled-blue-paused", "no", 7, "yes"),
        ]
        if media.stem != "pgs-red-blue":
            captures = [("local-reference-paused", "no", 5, "yes"),
                        ("local-reference-playing", "no", 5, "no")]
        for name, sid, position, paused in captures:
            request("set", "pause", "yes")
            request("set", "sid", sid)
            request("seek", position, "absolute+exact")
            time.sleep(0.25)
            request("set", "pause", paused)
            time.sleep(0.25 if paused == "yes" else 0.6)
            path = output / f"{name}.png"
            path.unlink(missing_ok=True)
            request("screenshot-to-file", str(path), "subtitles")
            deadline = time.monotonic() + 5
            while not path.exists() and time.monotonic() < deadline:
                time.sleep(0.02)
            if not path.exists():
                raise RuntimeError(f"screenshot file missing: {path}")
            values = request("get_property", "time-pos")
            paused_value = request("get_property", "pause")
            sid_value = request("get_property", "sid")
            print(json.dumps({"capture": name, "requested_sid": sid, "requested_position": position,
                              "requested_paused": paused, "time_pos": values.get("data"),
                              "pause": paused_value.get("data"), "sid": sid_value.get("data"),
                              **metrics(path)}, sort_keys=True))
        request("quit")
    finally:
        if client is not None:
            client.close()
        if process.poll() is None:
            process.terminate()
            try:
                process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait(timeout=5)
        log.close()
        (output / "commands.json").write_text(json.dumps({"argv": command, "exit_code": process.returncode,
                                                          "media_sha256": sha256(media), "records": records}, indent=2) + "\n")


if __name__ == "__main__":
    main()
