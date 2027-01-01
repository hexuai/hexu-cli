#!/usr/bin/env python3
"""Checks that a built hexu keeps to clig.dev and clispec.dev, with a home and prefix of its own."""

import base64
import functools
import hashlib
import http.server
import json
import os
import platform
import socket
import struct
import subprocess
import sys
import tarfile
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path

PASEO = """#!/bin/sh
case "$1" in --unpack=*) ;; *) exit 1 ;; esac
mkdir "${1#--unpack=}" && cd "${1#--unpack=}" || exit 1
printf '#!/bin/sh\\necho %s\\n' > hexu-server
chmod 755 hexu-server
ln -s hexu-server paseo
printf '{"version":"1.2.3"}' > package.json
"""
# Older releases have the program only as `paseo`.
OLD_PASEO = PASEO.replace("ln -s hexu-server paseo", "mv hexu-server paseo")
UI = """#!/bin/sh
case "$1" in
  --version) echo "hexu-ui 0.0.0"; exit 0 ;;
  desktop-files) ;;
  *) exit 1 ;;
esac
printf '[Desktop Entry]\\nName=hexu\\nExec=hexu-ui\\nIcon=hexu\\n' > "$2/hexu.desktop"
: > "$2/hexu.png"
"""


def detect_host(hexu: str) -> str:
    name = Path(hexu).name.removesuffix(".exe")
    if name.startswith("hexu-") and name != "hexu-":
        return name.removeprefix("hexu-")
    os_name = "darwin" if sys.platform == "darwin" else "windows" if os.name == "nt" else sys.platform
    machine = platform.machine().lower()
    arch = {
        "x86_64": "x64",
        "amd64": "x64",
        "aarch64": "arm64",
        "arm64": "arm64",
    }.get(machine, machine)
    return f"{os_name}-{arch}"


def check_install(hexu: str) -> None:
    """Installs and updates from a stand-in for GitHub whose programs are shell scripts."""
    host = detect_host(hexu)
    names = [f"hexu-server-{host}"] + (["hexu-ui-linux-x64"] if host == "linux-x64" else [])
    files: dict[str, bytes] = {}
    server_latest = "hexu-server-v1.2.3-1"
    ui_latest = "hexu-ui-v1.2.3-1"

    def release(server_tag: str, ui_tag: str, *programs: str) -> None:
        for name, program in zip(names, programs):
            if name.startswith("hexu-ui-"):
                repo, tag = "hexuai/hexu-ui", ui_tag
            else:
                repo, tag = "hexuai/hexu-server", server_tag
            digest = hashlib.sha256(program.encode()).hexdigest()
            files[f"/{repo}/releases/download/{tag}/{name}"] = program.encode()
            files[f"/{repo}/releases/download/{tag}/{name}.sha256"] = f"{digest}  {name}\n".encode()

    class GitHub(BaseHTTPRequestHandler):
        def do_GET(self) -> None:
            self.serve_asset(send_body=True)

        def do_HEAD(self) -> None:
            self.serve_asset(send_body=False)

        def serve_asset(self, *, send_body: bool) -> None:
            path = self.path
            latest_tag = (
                server_latest
                if path == "/hexuai/hexu-server/releases/latest"
                else ui_latest
                if path == "/hexuai/hexu-ui/releases/latest"
                else None
            )
            body = files.get(path, b"")
            self.send_response(302 if latest_tag is not None else 200 if path in files else 404)
            if latest_tag is not None:
                self.send_header("Location", path.replace("latest", f"tag/{latest_tag}"))
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            if send_body:
                self.wfile.write(body)

        def log_message(self, format: str, *args: object) -> None:
            pass

    server = HTTPServer(("127.0.0.1", 0), GitHub)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    with tempfile.TemporaryDirectory() as root:
        env = {
            **os.environ,
            "HOME": root,
            "XDG_CONFIG_HOME": root,
            "HEXU_PREFIX": root,
            "PASEO_HOME": f"{root}/daemon",
            "HEXU_GITHUB": f"http://127.0.0.1:{server.server_port}",
        }
        # It would go before PASEO_HOME.
        env.pop("HEXU_HOME", None)

        def run(*args: str) -> subprocess.CompletedProcess[str]:
            return subprocess.run(
                [hexu, *args], check=False, env=env, capture_output=True, text=True, timeout=60
            )

        def installed() -> tuple[str, bool]:
            paseo = subprocess.run(
                [f"{root}/bin/hexu-server"], check=True, capture_output=True, text=True, timeout=60
            )
            entry = Path(root) / "share/applications/hexu.desktop"
            assert entry.exists() == (Path(root) / "bin/hexu-ui").exists()
            return paseo.stdout.strip(), entry.exists()

        opt, links = Path(root) / "opt/hexu", Path(root) / "bin"
        links.mkdir()
        other = links / "paseo"
        other.write_text("other install", encoding="utf-8")
        has_ui = len(names) > 1
        apps_dir = Path(root) / "share/applications"
        release(server_latest, ui_latest, PASEO % "one", UI)
        done = run("install")
        assert done.returncode == 0 and json.loads(done.stdout)["changed"], done
        assert f"left {other}, not a hexu link" in done.stderr, done
        assert str(other) not in run("doctor").stdout
        assert installed() == ("one", has_ui)
        if has_ui:
            assert "Name=hexu" in (apps_dir / "hexu.desktop").read_text(encoding="utf-8")
        assert other.read_text(encoding="utf-8") == "other install"
        commands = ["hexu-server", "hexu-ui"][: len(names)]
        assert sorted(os.listdir(links)) == sorted(["paseo", *commands]), "a draft stays"
        for command in commands:
            assert os.readlink(links / command) == str(opt / "current" / command)
        assert json.loads(run("install").stdout)["changed"] is False

        server_latest = "hexu-server-v1.2.3-2"
        ui_latest = "hexu-ui-v1.2.3-2"
        release(server_latest, ui_latest, OLD_PASEO % "two", "#!/bin/sh\nexit 127\n")
        done = run("install")
        assert done.returncode == 0 and ("left out hexu-ui" in done.stderr) == has_ui, done
        assert installed() == ("two", has_ui)
        assert other.read_text(encoding="utf-8") == "other install"
        other.unlink()
        (links / "hexu-server").rename(other)
        done = run("update", "--only-daemon")
        assert done.returncode == 0 and json.loads(done.stdout)["changed"], done
        assert installed() == ("two", has_ui)
        assert os.readlink(other) == os.readlink(links / "hexu-server") == str(opt / "current/paseo")
        assert str(other) not in run("doctor").stdout
        other.unlink()
        assert str(other) in run("doctor").stdout
        assert run("rollback").returncode == 0
        assert os.readlink(other) == os.readlink(links / "hexu-server") == str(opt / "current/hexu-server")
        assert os.readlink(opt / "current/paseo") == "hexu-server"
        assert run("rollback").returncode == 0 and installed() == ("two", has_ui)
        other.unlink()
        other.symlink_to("/another/installation/paseo")

        server_latest = "hexu-server-v1.2.3-3"
        ui_latest = "hexu-ui-v1.2.3-3"
        release(server_latest, ui_latest, PASEO % "three", UI)
        tamper_repo = "hexuai/hexu-ui" if has_ui else "hexuai/hexu-server"
        tamper_tag = ui_latest if has_ui else server_latest
        files[f"/{tamper_repo}/releases/download/{tamper_tag}/{names[-1]}"] += b"#"
        done = run("install")
        assert done.returncode != 0 and "checksum mismatch" in done.stderr, done
        release(server_latest, ui_latest, "#!/bin/sh\nexit 1\n", UI)
        done = run("install")
        assert done.returncode != 0 and "could not unpack itself" in done.stderr, done
        assert installed() == ("two", has_ui)

        local = Path(root) / names[0]
        local.write_text(PASEO % "local", encoding="utf-8")
        assert "does not exist" in run("install", str(local)).stderr
        digest = hashlib.sha256(local.read_bytes()).hexdigest()
        Path(f"{local}.sha256").write_text(f"{digest}  {names[0]}\n", encoding="utf-8")
        assert run("install", str(local)).returncode == 0
        assert installed() == ("local", has_ui)

        kept = [f"paseo-1.2.3-porffor-{host}{revision}" for revision in ("", "-2", "-3")]
        assert os.readlink(opt / "current") == kept[2]
        assert (opt / "previous").read_text() == f"{kept[1]}\n"
        assert run("rollback").returncode == 0
        assert os.readlink(opt / "current") == kept[1] and installed() == ("two", has_ui)
        assert sorted(os.listdir(links)) == sorted(["paseo", *commands]), "a draft stays"
        store = ["versions"] if has_ui else []
        assert sorted(os.listdir(opt)) == ["current", *kept, "previous", "release", *store]
        assert run("remove").returncode == 0
        assert os.readlink(other) == "/another/installation/paseo"
        assert not (links / "hexu-server").is_symlink()

        other.unlink()
        assert run("install", str(local)).returncode == 0
        assert os.readlink(other) == os.readlink(links / "hexu-server") == str(opt / "current/hexu-server")
        # An earlier link of hexu keeps working. Installing creates none.
        assert sorted(os.listdir(links)) == ["hexu-server", "paseo"]
        (links / "hexud").symlink_to(opt / "current/paseo")
        assert json.loads(run("install", str(local)).stdout)["changed"] is True
        assert os.readlink(links / "hexud") == str(opt / "current/hexu-server")
        assert run("remove").returncode == 0 and os.listdir(links) == []
        (links / "hexu-server").write_text("other", encoding="utf-8")
        done = run("install", str(local))
        assert done.returncode == 4 and os.listdir(links) == ["hexu-server"], done
        assert (links / "hexu-server").read_text(encoding="utf-8") == "other"

        # Exercise `hexu update --check`, `--only hexu-ui`, and Linux `--appimage`.
        (links / "hexu-server").unlink()
        server_latest = "hexu-server-v1.2.3-4"
        ui_latest = "hexu-ui-v1.2.3-4"
        release(server_latest, ui_latest, PASEO % "four", UI)
        if has_ui:
            appimage_name = "hexu-ui-linux-x64.AppImage"
            appimage_body = (UI + "# appimage-v4\n").encode()
            appimage_sum = hashlib.sha256(appimage_body).hexdigest()
            files[f"/hexuai/hexu-ui/releases/download/{ui_latest}/{appimage_name}"] = appimage_body
            files[f"/hexuai/hexu-ui/releases/download/{ui_latest}/{appimage_name}.sha256"] = f"{appimage_sum}  {appimage_name}\n".encode()
        chk = json.loads(run("update", "--check").stdout)
        assert chk["tag"] == server_latest and chk["paseo_update_available"] is True and chk["update_available"] is True, chk
        done = run("install")
        assert done.returncode == 0 and installed() == ("four", has_ui), done
        chk_done = json.loads(run("update", "--check", "--only", "hexud").stdout)
        assert chk_done["paseo_update_available"] is False and chk_done["update_available"] is False, chk_done
        if has_ui:
            up_img = run("update", "--only", "hexu-ui", "--appimage")
            assert up_img.returncode == 0 and json.loads(up_img.stdout)["hexu_ui_changed"] is True, up_img
            assert os.readlink(links / "hexu-ui") == str(opt / "current" / "hexu-ui.AppImage")
            chk_img = json.loads(run("update", "--check", "--only", "hexu-ui", "--appimage").stdout)
            assert chk_img["hexu_ui_update_available"] is False, chk_img
            # Updating again is a no-op when SHA-256 matches.
            up_again = run("update", "--only", "hexu-ui")
            assert up_again.returncode == 0 and json.loads(up_again.stdout)["hexu_ui_changed"] is False, up_again
            # Newer AppImages are in the package releases of hexuai/hexu.
            ui_latest = "hexu-ui-v1.2.3-5"
            package = f"/hexuai/hexu/releases/download/hexu-packages-v1.2.3-5/{appimage_name}"
            package_body = (UI + "# appimage-v5\n").encode()
            files[package] = package_body + b"#"
            files[f"{package}.sha256"] = f"{hashlib.sha256(package_body).hexdigest()}  {appimage_name}\n".encode()
            damaged = run("update", "--only", "hexu-ui")
            assert damaged.returncode != 0 and "checksum mismatch" in damaged.stderr, damaged
            files[package] = package_body
            up_package = run("update", "--only", "hexu-ui")
            assert up_package.returncode == 0 and json.loads(up_package.stdout)["hexu_ui_changed"] is True, up_package
            assert (opt / "current/hexu-ui.AppImage").read_bytes() == package_body
            assert (opt / "current/.hexu-ui-tag").read_text(encoding="utf-8") == f"{ui_latest}\n"
            # An older release does not replace it.
            ui_latest = "hexu-ui-v1.2.3-4"
            older = run("update", "--only", "hexu-ui")
            assert older.returncode == 0 and json.loads(older.stdout)["hexu_ui_changed"] is False, older
            assert (opt / "current/hexu-ui.AppImage").read_bytes() == package_body
            done = run("install", str(local))
            assert done.returncode == 0, done
            assert installed() == ("local", True)
            assert (opt / "current/hexu-ui.AppImage").read_bytes() == package_body
            assert (opt / "current/.hexu-ui-tag").read_text(encoding="utf-8") == "hexu-ui-v1.2.3-5\n"
        assert run("remove").returncode == 0
    server.shutdown()


def check_transcribe(folder: Path, run) -> None:
    """A release's transcribe.json makes hexu fetch that library, only with its checksum, and do without it."""
    library = folder / "upstream" / "libtranscribe.so"
    library.parent.mkdir(parents=True)
    library.write_text("library", encoding="utf-8")
    served = folder / "served"
    served.mkdir()
    with tarfile.open(served / "library.tar.gz", "w:gz") as archive:
        archive.add(library.parent, arcname="build")
    handler = functools.partial(http.server.SimpleHTTPRequestHandler, directory=str(served))
    with http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        url = f"http://127.0.0.1:{server.server_port}/library.tar.gz"
        digest = hashlib.sha256((served / "library.tar.gz").read_bytes()).hexdigest()

        def release(name: str, sha256: str) -> str:
            """A hexu-server stand-in whose files hold a manifest."""
            manifest = json.dumps({"version": "1", "url": url, "sha256": sha256})
            program = folder / name
            program.write_text(f"{PASEO % name}printf '%s' '{manifest}' > transcribe.json\n", encoding="utf-8")
            line = f"{hashlib.sha256(program.read_bytes()).hexdigest()}  {name}\n"
            Path(f"{program}.sha256").write_text(line, encoding="utf-8")
            return str(program)

        current = folder.parent / "opt" / "hexu" / "current"
        installed = current / "transcribe"
        done = run("install", release("bad-library", "0" * 64))
        assert done.returncode == 0 and "checksum mismatch for transcribe.cpp" in done.stderr, done
        assert current.exists() and not installed.exists()
        assert sorted(path.name for path in current.resolve().glob("transcribe*")) == ["transcribe.json"]
        done = run("install", release("good-library", digest))
        assert done.returncode == 0, done
        assert (installed / "libtranscribe.so").read_text(encoding="utf-8") == "library"
        assert run("remove").returncode == 0
        server.shutdown()


def check_bundled_plugins(folder: Path, paseo_home: Path, hexu: str, base_env: dict[str, str]) -> None:
    """Checks bundled plugin seeding, update refresh, user preservation and deletion respect in native hexu."""
    folder.mkdir(parents=True, exist_ok=True)
    env = {**base_env, "PASEO_HOME": str(paseo_home)}

    def run(*args: str) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            [hexu, *args],
            check=False,
            env=env,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            timeout=60,
        )

    def make_release(name: str, ver: str) -> str:
        program = folder / name
        program.write_text(
            f"{PASEO % name}"
            "mkdir -p plugins/sortie plugins/alias plugins/user-owned\n"
            'printf \'{"id":"sortie"}\' > plugins/sortie/paseo-plugin.json\n'
            f"printf 'sortie-{ver}\\n' > plugins/sortie/index.server.ts\n"
            'printf \'{"id":"alias"}\' > plugins/alias/paseo-plugin.json\n'
            f"printf 'alias-{ver}\\n' > plugins/alias/index.server.ts\n"
            'printf \'{"id":"user-owned"}\' > plugins/user-owned/paseo-plugin.json\n'
            f"printf 'bundled-user-{ver}\\n' > plugins/user-owned/index.server.ts\n",
            encoding="utf-8",
        )
        line = f"{hashlib.sha256(program.read_bytes()).hexdigest()}  {name}\n"
        Path(f"{program}.sha256").write_text(line, encoding="utf-8")
        return str(program)

    plugins_dir = paseo_home / "plugins"
    user_dir = plugins_dir / "user-owned"
    user_dir.mkdir(parents=True, exist_ok=True)
    (user_dir / "index.server.ts").write_text("custom-user\n", encoding="utf-8")

    done = run("install", make_release("plugins-v1", "v1"))
    assert done.returncode == 0, done
    assert (plugins_dir / "sortie" / "index.server.ts").read_text(encoding="utf-8") == "sortie-v1\n"
    assert (plugins_dir / "sortie" / ".hexu-bundled").is_file()
    assert (plugins_dir / "alias" / "index.server.ts").read_text(encoding="utf-8") == "alias-v1\n"
    assert (user_dir / "index.server.ts").read_text(encoding="utf-8") == "custom-user\n"
    assert not (user_dir / ".hexu-bundled").exists()
    state = json.loads((plugins_dir / ".hexu-seeded.json").read_text(encoding="utf-8"))
    assert state["seeded"] == ["alias", "sortie"], state
    assert (os.stat(plugins_dir / ".hexu-seeded.json").st_mode & 0o777) == 0o600
    cfg = json.loads((paseo_home / "config.json").read_text(encoding="utf-8"))
    assert cfg["pluginsEnabled"] is True
    assert set(cfg["plugins"]) == {"alias", "sortie"}, cfg

    # User deletes alias; next release must update sortie and NOT re-seed alias.
    for child in (plugins_dir / "alias").iterdir():
        child.unlink()
    (plugins_dir / "alias").rmdir()

    done2 = run("install", make_release("plugins-v2", "v2"))
    assert done2.returncode == 0, done2
    assert (plugins_dir / "sortie" / "index.server.ts").read_text(encoding="utf-8") == "sortie-v2\n"
    assert not (plugins_dir / "alias").exists()
    assert (user_dir / "index.server.ts").read_text(encoding="utf-8") == "custom-user\n"

    # Explicit `hexu plugins sync` is idempotent.
    sync_out = run("plugins", "sync", "--home", str(paseo_home))
    assert sync_out.returncode == 0, sync_out
    sync_data = json.loads(sync_out.stdout)
    assert sync_data["changed"] is False, sync_data
    assert sync_data["unchanged"] == ["sortie"], sync_data
    assert sync_data["skipped_user"] == ["user-owned"], sync_data
    assert sync_data["skipped_removed"] == ["alias"], sync_data
    assert run("remove").returncode == 0


def check_status(folder: Path, hexu: str, base_env: dict[str, str]) -> None:
    """Checks rich hexu status output across stopped, healthy, and unresponsive daemon states."""
    folder.mkdir(parents=True, exist_ok=True)
    paseo_home = folder / "home"
    paseo_home.mkdir(parents=True, exist_ok=True)
    state_file = folder / "mock-daemon-status.json"
    env = {**base_env, "PASEO_HOME": str(paseo_home)}

    def run(*args: str) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            [hexu, *args],
            check=False,
            env=env,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            timeout=15,
        )

    # Install a mock release whose hexud returns the JSON stored in state_file.
    program = folder / "hexud-status-test"
    program.write_text(
        "#!/bin/sh\n"
        'case "$1" in --unpack=*) ;; *) exit 1 ;; esac\n'
        'mkdir "${1#--unpack=}" && cd "${1#--unpack=}" || exit 1\n'
        f"cat <<'EOF' > hexud\n"
        "#!/bin/sh\n"
        '[ "$1" = --version ] && echo 0.23.0 && exit\n'
        f'cat "{state_file}"\n'
        "EOF\n"
        "chmod 755 hexud\n"
        'printf \'{"version":"0.23.0"}\' > package.json\n',
        encoding="utf-8",
    )
    digest = hashlib.sha256(program.read_bytes()).hexdigest()
    Path(f"{program}.sha256").write_text(f"{digest}  {program.name}\n", encoding="utf-8")
    assert run("install", str(program)).returncode == 0

    # 1. Stopped daemon
    state_file.write_text(json.dumps({"pid": None, "listen": None}), encoding="utf-8")
    stopped_res = run("status")
    assert stopped_res.returncode == 0, stopped_res
    stopped = json.loads(stopped_res.stdout)
    assert stopped["tag"] == f"local:{program.name}"
    assert stopped["version"] == "0.23.0"
    assert stopped["home"] == str(paseo_home)
    assert stopped["daemon"]["running"] is False
    assert stopped["daemon"]["status"] == "stopped"
    assert stopped["daemon"]["pid"] is None
    assert stopped["daemon"]["uptime_seconds"] is None
    stopped_text = run("-o", "text", "status")
    assert stopped_text.returncode == 0 and "hexu  stopped" in stopped_text.stdout, stopped_text

    # 2. Running healthy daemon with local /api/health endpoint
    class HealthHandler(BaseHTTPRequestHandler):
        def do_GET(self) -> None:
            if self.path == "/api/health":
                body = b'{"status":"ok","timestamp":"2026-12-29T18:00:00.000Z"}'
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)
            else:
                self.send_response(404)
                self.end_headers()

        def log_message(self, format: str, *args: object) -> None:
            pass

    health_server = HTTPServer(("127.0.0.1", 0), HealthHandler)
    threading.Thread(target=health_server.serve_forever, daemon=True).start()
    sleeper = subprocess.Popen(["sleep", "30"])
    try:
        listen_ok = f"127.0.0.1:{health_server.server_port}"
        state_file.write_text(
            json.dumps(
                {
                    "pid": sleeper.pid,
                    "listen": listen_ok,
                    "startedAt": "2026-12-29T15:30:00.000Z",
                    "daemonVersion": "0.23.0",
                    "serverId": "srv_check",
                    "hostname": "checkhost",
                    "connectedDaemon": "reachable",
                    "providers": [{"provider": "claude", "available": True}],
                }
            ),
            encoding="utf-8",
        )
        healthy_res = run("status")
        assert healthy_res.returncode == 0, healthy_res
        healthy = json.loads(healthy_res.stdout)
        d = healthy["daemon"]
        assert d["running"] is True and d["pid"] == sleeper.pid and d["listen"] == listen_ok, d
        assert d["status"] == "healthy", d
        assert isinstance(d["uptime_seconds"], int) and d["uptime_seconds"] >= 0, d
        assert isinstance(d["started_at"], str) and d["started_at"].endswith("Z"), d
        assert isinstance(d["health_latency_ms"], int) and d["health_latency_ms"] >= 0, d
        assert d["providers_available"] == 1 and d["providers_total"] == 1, d
        if sys.platform == "linux":
            assert isinstance(d["rss_bytes"], int) and d["rss_bytes"] > 0, d
            assert isinstance(d["executable"], str) and len(d["executable"]) > 0, d
        healthy_text = run("-o", "text", "status")
        assert healthy_text.returncode == 0, healthy_text
        assert "hexu  healthy" in healthy_text.stdout, healthy_text.stdout
        assert "Process" in healthy_text.stdout and "up " in healthy_text.stdout, healthy_text.stdout

        # 3. Running unresponsive daemon (stalled socket must time out quickly without hanging)
        stalled = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        stalled.bind(("127.0.0.1", 0))
        stalled.listen(1)
        stalled_port = stalled.getsockname()[1]
        accepted: list[socket.socket] = []

        def accept_and_hold() -> None:
            try:
                conn, _ = stalled.accept()
                accepted.append(conn)
                time.sleep(2)
            except OSError:
                pass

        threading.Thread(target=accept_and_hold, daemon=True).start()
        try:
            state_file.write_text(
                json.dumps(
                    {
                        "pid": sleeper.pid,
                        "listen": f"127.0.0.1:{stalled_port}",
                        "connectedDaemon": "unreachable",
                    }
                ),
                encoding="utf-8",
            )
            t0 = time.monotonic()
            unresp_res = run("status")
            elapsed = time.monotonic() - t0
            assert unresp_res.returncode == 0, unresp_res
            assert elapsed < 3.0, f"hexu status hung on unresponsive daemon ({elapsed:.2f}s)"
            unresp = json.loads(unresp_res.stdout)
            assert unresp["daemon"]["running"] is True, unresp
            assert unresp["daemon"]["status"] == "unresponsive", unresp
            assert unresp["daemon"]["health_error"], unresp
            unresp_text = run("-o", "text", "status")
            assert "hexu  unresponsive" in unresp_text.stdout, unresp_text.stdout
        finally:
            for conn in accepted:
                conn.close()
            stalled.close()
    finally:
        sleeper.terminate()
        sleeper.wait(timeout=5)
        health_server.shutdown()

    assert run("remove").returncode == 0


def check_term_and_events(folder: Path, hexu: str, base_env: dict[str, str]) -> None:
    """Exercises native hexu term and hexu events against a minimal RFC 6455 mock daemon."""
    folder.mkdir(parents=True, exist_ok=True)
    paseo_home = folder / "home"
    paseo_home.mkdir(parents=True, exist_ok=True)
    env = {**base_env, "PASEO_HOME": str(paseo_home)}
    ws_guid = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"

    terminals: list[dict] = []
    sent_inputs: list[tuple[str, str]] = []
    lock = threading.Lock()
    stop_flag = threading.Event()

    def recv_exact(conn: socket.socket, n: int) -> bytes:
        chunks = bytearray()
        while len(chunks) < n:
            part = conn.recv(n - len(chunks))
            if not part:
                raise EOFError
            chunks.extend(part)
        return bytes(chunks)

    def send_frame(conn: socket.socket, opcode: int, payload: bytes) -> None:
        header = bytearray([0x80 | (opcode & 0x0F)])
        length = len(payload)
        if length < 126:
            header.append(length)
        elif length < 65536:
            header.append(126)
            header.extend(struct.pack("!H", length))
        else:
            header.append(127)
            header.extend(struct.pack("!Q", length))
        conn.sendall(bytes(header) + payload)

    def send_session(conn: socket.socket, message: dict) -> None:
        send_frame(conn, 0x1, json.dumps({"type": "session", "message": message}).encode("utf-8"))

    def read_frame(conn: socket.socket) -> tuple[int, bytes]:
        b0, b1 = recv_exact(conn, 2)
        opcode = b0 & 0x0F
        masked = (b1 & 0x80) != 0
        length = b1 & 0x7F
        if length == 126:
            length = struct.unpack("!H", recv_exact(conn, 2))[0]
        elif length == 127:
            length = struct.unpack("!Q", recv_exact(conn, 8))[0]
        mask = recv_exact(conn, 4) if masked else b""
        data = bytearray(recv_exact(conn, length))
        if masked:
            for i in range(length):
                data[i] ^= mask[i & 3]
        return opcode, bytes(data)

    def handle_client(conn: socket.socket) -> None:
        try:
            conn.settimeout(5.0)
            req = b""
            while b"\r\n\r\n" not in req:
                part = conn.recv(4096)
                if not part:
                    return
                req += part
            header_text = req.split(b"\r\n\r\n", 1)[0].decode("utf-8", "replace")
            key = ""
            for line in header_text.split("\r\n")[1:]:
                if line.lower().startswith("sec-websocket-key:"):
                    key = line.split(":", 1)[1].strip()
            accept = base64.b64encode(hashlib.sha1((key + ws_guid).encode("ascii")).digest()).decode("ascii")
            conn.sendall(
                (
                    "HTTP/1.1 101 Switching Protocols\r\n"
                    "Upgrade: websocket\r\n"
                    "Connection: Upgrade\r\n"
                    f"Sec-WebSocket-Accept: {accept}\r\n\r\n"
                ).encode("ascii")
            )

            while not stop_flag.is_set():
                opcode, payload = read_frame(conn)
                if opcode == 0x8:
                    send_frame(conn, 0x8, b"")
                    return
                if opcode == 0x9:
                    send_frame(conn, 0xA, payload)
                    continue
                if opcode != 0x1:
                    continue
                msg = json.loads(payload.decode("utf-8"))
                if msg.get("type") == "hello":
                    send_session(conn, {"type": "status", "payload": {"status": "server_info", "serverId": "srv_py"}})
                    continue
                if msg.get("type") != "session":
                    continue
                inner = msg["message"]
                mtype = inner.get("type")
                req_id = inner.get("requestId", "")
                if mtype == "open_project_request":
                    send_session(
                        conn,
                        {
                            "type": "open_project_response",
                            "payload": {"requestId": req_id, "workspace": {"id": "ws_py"}, "error": None},
                        },
                    )
                elif mtype == "create_terminal_request":
                    with lock:
                        term = {
                            "id": f"trm_py_{len(terminals) + 1}",
                            "name": inner.get("name", "term"),
                            "cwd": inner.get("cwd", str(folder)),
                            "workspaceId": inner.get("workspaceId", "ws_py"),
                            "activity": {"state": "working", "changedAt": 1},
                        }
                        terminals.append(term)
                    send_session(
                        conn,
                        {
                            "type": "create_terminal_response",
                            "payload": {"requestId": req_id, "terminal": term, "error": None},
                        },
                    )
                elif mtype == "list_terminals_request":
                    with lock:
                        snapshot = list(terminals)
                    send_session(
                        conn,
                        {"type": "list_terminals_response", "payload": {"requestId": req_id, "terminals": snapshot}},
                    )
                elif mtype == "capture_terminal_request":
                    lines = ["\x1b[32mok\x1b[0m", "done"] if inner.get("stripAnsi") is False else ["ok", "done"]
                    send_session(
                        conn,
                        {
                            "type": "capture_terminal_response",
                            "payload": {
                                "requestId": req_id,
                                "terminalId": inner.get("terminalId"),
                                "lines": lines,
                                "totalLines": 2,
                            },
                        },
                    )
                elif mtype == "terminal_input":
                    sent_inputs.append((inner.get("terminalId", ""), inner.get("message", {}).get("data", "")))
                elif mtype == "subscribe_terminal_request":
                    tid = inner.get("terminalId")
                    send_session(
                        conn,
                        {
                            "type": "subscribe_terminal_response",
                            "payload": {"requestId": req_id, "terminalId": tid, "slot": 1, "error": None},
                        },
                    )
                    send_session(
                        conn,
                        {"type": "terminal_stream_exit", "payload": {"terminalId": tid, "exitCode": 7}},
                    )
                elif mtype == "kill_terminal_request":
                    tid = inner.get("terminalId")
                    with lock:
                        terminals[:] = [t for t in terminals if t["id"] != tid]
                    send_session(
                        conn,
                        {"type": "kill_terminal_response", "payload": {"requestId": req_id, "terminalId": tid, "success": True}},
                    )
                elif mtype == "session.events.set_subscription.request":
                    send_session(
                        conn,
                        {"type": "session.events.set_subscription.response", "payload": {"requestId": req_id}},
                    )
                    send_session(
                        conn,
                        {
                            "type": "terminal_attention_required",
                            "payload": {
                                "terminalId": "trm_py_1",
                                "workspaceId": "ws_py",
                                "reason": "finished",
                                "title": "Build",
                                "body": "done",
                                "shouldNotify": False,
                            },
                        },
                    )
                    time.sleep(0.05)
                    send_frame(conn, 0x8, b"")
                    return
        except (EOFError, OSError):
            pass
        finally:
            conn.close()

    listener = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    listener.bind(("127.0.0.1", 0))
    listener.listen(8)
    listener.settimeout(0.2)
    port = listener.getsockname()[1]

    def accept_loop() -> None:
        while not stop_flag.is_set():
            try:
                client, _ = listener.accept()
                threading.Thread(target=handle_client, args=(client,), daemon=True).start()
            except socket.timeout:
                continue
            except OSError:
                break

    thread = threading.Thread(target=accept_loop, daemon=True)
    thread.start()

    host_url = f"ws://127.0.0.1:{port}/ws"

    def run(*args: str) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            [hexu, *args],
            check=False,
            env=env,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            text=True,
            timeout=15,
        )

    try:
        ran = run("term", "run", "--host", host_url, "--label", "smoke", "--", "echo", "hi")
        assert ran.returncode == 0, ran
        ran_data = json.loads(ran.stdout)
        assert ran_data["id"] == "trm_py_1" and ran_data["label"] == "smoke", ran_data

        listed = run("term", "list", "--host", host_url)
        assert listed.returncode == 0, listed
        listed_data = json.loads(listed.stdout)
        assert len(listed_data["items"]) == 1 and listed_data["items"][0]["label"] == "smoke", listed_data

        cap = run("term", "capture", "smoke", "--host", host_url, "--lines", "2")
        assert cap.returncode == 0 and json.loads(cap.stdout)["lines"] == ["ok", "done"], cap

        cap_raw = run("term", "capture", "smoke", "--host", host_url, "--raw")
        assert cap_raw.returncode == 0 and json.loads(cap_raw.stdout)["lines"][0] == "\x1b[32mok\x1b[0m", cap_raw

        sent = run("term", "send", "smoke", "ls", "Enter", "--host", host_url)
        assert sent.returncode == 0 and sent_inputs[-1] == ("trm_py_1", "ls\r"), (sent, sent_inputs)

        waited = run("term", "wait", "smoke", "--host", host_url)
        assert waited.returncode == 7 and json.loads(waited.stdout)["exit_code"] == 7, waited

        killed = run("term", "kill", "smoke", "--host", host_url)
        assert killed.returncode == 0 and json.loads(killed.stdout)["killed"] is True, killed

        ev = run("events", "--host", host_url, "--type", "terminal", "--json")
        assert ev.returncode == 0, ev
        ev_lines = [json.loads(line) for line in ev.stdout.strip().splitlines() if line.strip()]
        assert len(ev_lines) == 1 and ev_lines[0]["type"] == "terminal_attention_required", ev_lines
    finally:
        stop_flag.set()
        listener.close()
        thread.join(timeout=2)


def main() -> None:
    hexu = str(Path(sys.argv[1]).resolve())
    if not hexu.endswith(".exe"):
        check_install(hexu)
    with tempfile.TemporaryDirectory() as root:
        # Nothing listens on port 9, so no command reaches GitHub.
        env = {
            **os.environ,
            "HOME": root,
            "USERPROFILE": root,
            "XDG_CONFIG_HOME": root,
            "HEXU_PREFIX": root,
            "PASEO_HOME": str(Path(root) / "daemon home"),
            "HEXU_GITHUB": "http://127.0.0.1:9",
        }
        # It would go before PASEO_HOME.
        env.pop("HEXU_HOME", None)
        # Keep the isolated temp XDG_CONFIG_HOME from talking to a host user systemd session.
        env.pop("DBUS_SESSION_BUS_ADDRESS", None)
        env.pop("XDG_RUNTIME_DIR", None)

        def run(*args: str) -> subprocess.CompletedProcess[str]:
            done = subprocess.run(
                [hexu, *args],
                check=False,
                env=env,
                stdin=subprocess.DEVNULL,
                capture_output=True,
                text=True,
                timeout=60,
            )
            assert (
                "\033" not in done.stdout + done.stderr
            ), f"{args}: escape codes without a terminal"
            return done

        def data(*args: str) -> dict:
            done = run(*args)
            assert done.returncode == 0, f"{args}: {done}"
            return json.loads(done.stdout)

        schema = data("schema")
        assert not os.listdir(root), "hexu schema wrote files"
        codes = {error["kind"]: error["exit_code"] for error in schema["errors"]}
        assert len(set(codes.values())) == len(codes), "two error kinds share an exit code"
        for command in schema["commands"]:
            assert set(command["errors"]) <= set(codes), command["name"]
            topic = run("help", *command["name"].split())
            assert topic.returncode == 0 and "USAGE" in topic.stdout, command["name"]
        assert "schema" in run("--help").stdout
        assert run().stdout == run("--help").stdout == run("help").stdout
        assert [c["name"] for c in data("schema", "config", "set")["commands"]] == ["config set"]

        def fails(kind: str, *args: str) -> dict:
            done = run(*args)
            error = json.loads(done.stderr.splitlines()[-1])["error"]
            assert (error["kind"], done.returncode, done.stdout) == (
                kind,
                codes[kind],
                "",
            ), f"{args}: {done}"
            text = run("-o", "text", *args)
            assert text.returncode == codes[kind] and text.stderr.startswith(
                "hexu: "
            ), f"{args}: {text}"
            return error

        assert fails("usage", "statsu")["hint"] == "did you mean: hexu status"
        assert (
            fails("usage", "config", "memory", "3G")["hint"]
            == "did you mean: hexu config set memory 3G"
        )
        fails("usage", "status", "--bogus")
        fails("usage", "remove", "extra")
        fails("usage", "config", "set", "memory")
        fails("usage", "config", "set", "memory", "10M")
        fails("not_found", "start")
        fails("unavailable", "install")

        assert data("status")["tag"] is None
        assert data("doctor")["home"] == env["PASEO_HOME"]
        assert data("releases")["items"] == []
        assert data("prune", "--dry-run")["changed"] is False
        fails("not_found", "rollback")
        links = Path(root) / "bin"
        links.mkdir()
        cli = links / ("hexu-server.cmd" if os.name == "nt" else "hexu-server")
        original = links / ("paseo.cmd" if os.name == "nt" else "paseo")
        for path in (cli, original):
            path.write_text("other install", encoding="utf-8")
        release = Path(root) / "opt/hexu/old"
        release.mkdir(parents=True)
        (release / ".hexu-tag").write_text("legacy", encoding="utf-8")
        (release / ("paseo.exe" if os.name == "nt" else "paseo")).touch()
        fails("conflict", "rollback", "legacy")
        assert cli.read_text(encoding="utf-8") == "other install"
        cli.unlink()
        assert data("rollback", "legacy")["changed"]
        if os.name == "nt":
            assert str(release / "paseo.exe") in cli.read_text(encoding="utf-8")
        else:
            # The temporary folder of macOS is behind a link.
            assert cli.resolve() == (release / "paseo").resolve()
        assert data("remove")["changed"]
        assert original.read_text(encoding="utf-8") == "other install"
        assert not cli.exists() and not cli.is_symlink()
        fails("usage", "status", "--follow")
        fails("usage", "status", "--fix")
        fails("usage", "logs", "--lines=abc")

        # Exercise hexu migrate in non-interactive JSON mode (dry-run, fix, idempotency).
        mig_release = Path(root) / "opt/hexu/paseo-0.23.0-porffor-test"
        mig_release.mkdir(parents=True)
        (mig_release / ".hexu-tag").write_text("v0.23.0-test\n", encoding="utf-8")
        mig_bin = mig_release / ("hexu-server.exe" if os.name == "nt" else "hexu-server")
        mig_bin.write_text("#!/bin/sh\necho ok\n", encoding="utf-8")
        if os.name == "nt":
            (Path(root) / "opt/hexu/current").write_text(f"{mig_release.name}\n", encoding="utf-8")
        else:
            os.symlink(mig_release.name, Path(root) / "opt/hexu/current")
            os.symlink(str(Path(root) / "opt/hexu/current/hexu-server"), cli)
        # original (bin/paseo) currently holds "other install"
        dry_mig = data("migrate", "--dry-run", "--apply")
        assert dry_mig["dry_run"] is True and dry_mig["changed"] is False
        assert dry_mig["applied"] == []
        assert any(f["id"] == "links.foreign_paseo" for f in dry_mig["findings"]), dry_mig
        assert original.read_text(encoding="utf-8") == "other install"
        if os.name == "posix":
            # Only Linux has systemd.
            unit_file = Path(root) / "systemd/user/paseo.service"
            hexu_unit = unit_file.with_name("hexu.service")
            if sys.platform == "linux":
                unit_file.parent.mkdir(parents=True, exist_ok=True)
                unit_file.write_text(
                    "[Service]\nExecStart=/usr/bin/paseo daemon run --home %h/.paseo\n",
                    encoding="utf-8",
                )
            fix_mig = data("migrate", "--fix")
            assert fix_mig["changed"] is True
            assert (links / "paseo.pre-hexu-migrate.bak").read_text(encoding="utf-8") == "other install"
            assert original.resolve() == mig_bin.resolve()
            if sys.platform == "linux":
                assert "/usr/bin/paseo daemon run" in unit_file.read_text(encoding="utf-8")
                taken_over = hexu_unit.read_text(encoding="utf-8")
                assert "hexu-server daemon run" in taken_over and "Conflicts=paseo.service" in taken_over
            again_mig = data("migrate", "--fix")
            assert again_mig["changed"] is False and again_mig["applied"] == []
            unit_file.unlink(missing_ok=True)
            hexu_unit.unlink(missing_ok=True)
            (links / "paseo.pre-hexu-migrate.bak").unlink()
        assert data("remove")["changed"]
        fails("not_found", "logs")
        home = Path(env["PASEO_HOME"])
        home.mkdir()
        (home / "config.json").write_text(
            json.dumps({"log": {"file": {"path": "custom.log"}}}), encoding="utf-8"
        )
        (home / "custom.log").write_bytes(b"first\nsecond\nthird")
        assert data("logs", "--lines", "2")["text"] == "second\nthird"
        assert data("logs", "--lines=0")["text"] == ""
        assert data("remove")["changed"] is False
        assert data("config", "set", "memory", "3g")["changed"] is True
        assert data("config", "--json", "set", "memory", "3G")["changed"] is False
        assert run("-o", "text", "config", "get", "memory").stdout == "3G\n"
        assert data("config", "get", "cpu")["value"] == "95%"
        for value in ("50%", "100%", "2.5", "none"):
            assert data("config", "set", "cpu", value)["value"] == value
        for value in ("0%", "101%", "0.05", "8G"):
            fails("usage", "config", "set", "cpu", value)
        assert data("config", "unset", "cpu")["value"] == "95%"
        assert data("config", "get", "tmp-mount")["value"] == "none"
        fails("usage", "config", "set", "tmp-mount", "relative/path")
        assert data("config", "set", "tmp-mount", "tmpfs")["value"] == "tmpfs"
        assert data("config", "set", "tmp-mount", "/mnt/paseo tmp")["value"] == "/mnt/paseo tmp"
        assert data("config", "unset", "tmp-mount")["value"] == "none"
        for name in ("cache-mount", "var-tmp-mount", "scratch-mount", "npm-mount"):
            assert data("config", "get", name)["value"] == "none"
            fails("usage", "config", "set", name, "relative/path")
            assert data("config", "set", name, "/mnt/paseo tmp")["value"] == "/mnt/paseo tmp"
            assert data("config", "unset", name)["value"] == "none"
        assert data("config", "get", "ugit")["value"] == "auto"
        fails("usage", "config", "set", "ugit", "maybe")
        (home / "config.json").write_text(
            json.dumps({"daemon": {"git": {"useUgit": False}}}), encoding="utf-8"
        )
        assert data("config", "get", "ugit", "--home", str(home))["value"] == "false"
        assert data("config", "unset", "memory")["value"] == "80%"
        assert data("config", "get", "worktrees-root")["value"] == "auto"
        fails("usage", "config", "set", "worktrees-root", " ")
        (home / "config.json").write_text(
            json.dumps({"worktrees": {"root": "/mnt/paseo xfs/worktrees"}}), encoding="utf-8"
        )
        assert data("config", "get", "worktrees-root")["value"] == "/mnt/paseo xfs/worktrees"
        assert (
            fails("usage", "config", "workspace-sandbox", "auto")["hint"]
            == "did you mean: hexu config set workspace-sandbox auto"
        )
        for name in (
            "workspace-sandbox",
            "workspace-memory",
            "workspace-swap",
            "workspace-cpu",
            "workspace-tasks",
        ):
            assert data("config", "get", name)["value"] == "none"
        fails("usage", "config", "set", "workspace-sandbox", "bogus")
        fails("usage", "config", "set", "workspace-memory", "4M")
        fails("usage", "config", "set", "workspace-memory", "101%")
        fails("usage", "config", "set", "workspace-swap", "-1G")
        fails("usage", "config", "set", "workspace-cpu", "0%")
        fails("usage", "config", "set", "workspace-cpu", "0.05")
        fails("usage", "config", "set", "workspace-tasks", "8")
        fails("usage", "config", "set", "workspace-tasks", "abc")
        (home / "config.json").write_text(
            json.dumps(
                {
                    "daemon": {
                        "workspaceSandbox": {
                            "mode": "cgroup",
                            "memory": "2G",
                            "swap": "0",
                            "cpu": "50%",
                            "tasks": 256,
                        }
                    }
                }
            ),
            encoding="utf-8",
        )
        assert data("config", "get", "workspace-sandbox")["value"] == "cgroup"
        assert data("config", "get", "workspace-memory")["value"] == "2G"
        assert data("config", "get", "workspace-swap")["value"] == "0"
        assert data("config", "get", "workspace-cpu")["value"] == "50%"
        assert data("config", "get", "workspace-tasks")["value"] == "256"
        cfg_names = {item["name"] for item in data("config")["items"]}
        assert {
            "workspace-sandbox",
            "workspace-memory",
            "workspace-swap",
            "workspace-cpu",
            "workspace-tasks",
        } <= cfg_names
        (Path(root) / ".hexu" / "config.json").write_text("{")
        fails("parse", "config")
        assert sorted(os.listdir(Path(root) / ".hexu")) == ["config.json", "config.json.lock"], "a draft stays"
        (Path(root) / ".hexu" / "config.json").write_text("{")
        fails("parse", "config")

        if os.name == "posix":
            check_transcribe(Path(root) / "transcribe", run)
            check_bundled_plugins(Path(root) / "bundled-plugins", Path(root) / "plugins-home", hexu, env)
            check_status(Path(root) / "status-check", hexu, env)
            check_term_and_events(Path(root) / "term-events-check", hexu, env)
    print("hexu-check: passed")


main()
