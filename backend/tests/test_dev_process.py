"""Exercise the real registry, CLI and job runner with loopback-only servers."""

import concurrent.futures
import json
import os
from pathlib import Path
import shutil
import socket
import subprocess
import sys
import tempfile
import time
import unittest

ROOT = Path(__file__).resolve().parents[2]
CLI = ROOT / "backend/src/node_runtime/dev_process.py"
JOB = CLI.with_name("job_events.py")
PROXY = ROOT / "nix/dev-servers"
SERVE = [sys.executable, "-m", "http.server", "{port}", "--bind", "127.0.0.1"]


def eventually(check):
    for _ in range(100):
        if check():
            return
        time.sleep(0.1)
    raise AssertionError("Timed out waiting for server transition")


class DevProcess(unittest.TestCase):
    def setUp(self):
        home = tempfile.TemporaryDirectory()
        self.addCleanup(home.cleanup)
        self.home = Path(home.name)
        self.sock = self.home / ".local/share/sulion-dev.sock"
        self.sock.parent.mkdir(parents=True)
        self.cwd = self.home / "demo"
        (self.cwd / ".git").mkdir(parents=True)
        (self.cwd / "client").mkdir()
        (self.home / "www").mkdir()
        self.env = dict(
            os.environ,
            HOME=home.name,
            XDG_CACHE_HOME=str(self.home / ".cache"),
            SULION_PTY_ID="first",
            PATH=f"{home.name}:{os.environ['PATH']}",
        )
        if "SULION_TEST_BINARY" in os.environ:
            (self.home / "sulion").symlink_to(
                Path(os.environ["SULION_TEST_BINARY"]).resolve()
            )
            self.cli = ["sulion"]
        else:
            self.cli = [sys.executable, "-I", str(CLI)]
            self.executable("sulion", f'shift; exec {sys.executable} -I "{JOB}" "$@"')
        # Unit runs record the route file without requiring Caddy. With Caddy
        # and openssl on PATH, exercise the same API against a real TLS listener.
        self.https = bool(shutil.which("caddy") and shutil.which("openssl"))
        config = self.home / "Caddyfile"
        if self.https:
            with socket.socket() as probe:
                probe.bind(("127.0.0.1", 0))
                self.port = probe.getsockname()[1]
            subprocess.run(
                [
                    "openssl",
                    "req",
                    "-x509",
                    "-nodes",
                    "-days",
                    "1",
                    "-newkey",
                    "ec",
                    "-pkeyopt",
                    "ec_paramgen_curve:P-256",
                    "-subj",
                    "/CN=dev.local.ahara.io",
                    "-addext",
                    "subjectAltName=DNS:dev.local.ahara.io,DNS:*.dev.local.ahara.io",
                    "-keyout",
                    "privkey.pem",
                    "-out",
                    "fullchain.pem",
                ],
                check=True,
                cwd=home.name,
                stderr=subprocess.DEVNULL,
            )
            config.write_text(
                (PROXY / "Caddyfile")
                .read_text()
                .replace("/run/sulion-caddy", home.name)
                .replace("/var/lib/sulion-dev-tls", home.name)
                .replace("local.ahara.io,", f"local.ahara.io:{self.port},")
                .replace(
                    "local.ahara.io {",
                    f"local.ahara.io:{self.port} {{\n bind 127.0.0.1",
                )
            )
            self.spawn("caddy", "run", "--config", str(config))
            eventually((self.home / "admin.sock").exists)
        else:
            self.executable("caddy", "exit 0")
            (self.home / "admin.sock").touch()
        self.start_registry()

    def start_registry(self):
        self.registry = self.spawn(
            sys.executable,
            "-I",
            str(PROXY / "registry.py"),
            str(self.sock),
            str(self.home),
            str(self.home / "Caddyfile"),
        )
        eventually(self.sock.exists)

    def tearDown(self):
        for row in self.control("list")["servers"]:
            self.control("unregister", row["name"], "--path", row["path"])

    def executable(self, name, body):
        file = self.home / name
        file.write_text("#!/bin/sh\n" + body + "\n")
        file.chmod(0o755)

    def spawn(self, *cmd):
        proc = subprocess.Popen(
            cmd,
            cwd=self.home if cmd[0] == "caddy" else self.cwd,
            env=self.env,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        self.addCleanup(proc.wait, 10)
        self.addCleanup(proc.terminate)
        return proc

    def run_cli(self, *args, cwd=None, pty="first", fail=False):
        result = subprocess.run(
            [*self.cli, *args],
            cwd=cwd or self.cwd,
            env=dict(self.env, SULION_PTY_ID=pty),
            text=True,
            capture_output=True,
            timeout=30,
        )
        self.assertEqual(
            result.returncode == 0, not fail, (result.stderr, result.stdout)
        )
        return result.stderr if fail else json.loads(result.stdout)

    def register(self, *args, cmd=SERVE, **kwargs):
        return self.run_cli(
            "register", "process", "--json", *args, "--", *cmd, **kwargs
        )

    def control(self, action, *args, **kwargs):
        return self.run_cli("process", action, "--json", *args, **kwargs)

    def get(self, path, host="demo.dev.local.ahara.io"):
        return subprocess.check_output(
            [
                "curl",
                "--noproxy",
                "*",
                "--max-time",
                "4",
                "-fsS",
                "--resolve",
                f"{host}:{self.port}:127.0.0.1",
                "--cacert",
                str(self.home / "fullchain.pem"),
                f"https://{host}:{self.port}/{path}",
            ],
            text=True,
        )

    def test_race_reuse_dup_and_restart(self):
        with concurrent.futures.ThreadPoolExecutor(2) as pool:
            rows = list(pool.map(lambda p: self.register(pty=p), ["first", "second"]))
        self.assertEqual(sum(bool(r.get("existing")) for r in rows), 1)
        server = self.register(cwd=self.cwd / "client", pty="third")["server"]
        self.assertEqual({r["server"]["port"] for r in rows}, {server["port"]})
        self.assertEqual(server["url"], "https://demo.dev.local.ahara.io/")
        if self.https:
            self.assertIn("Directory listing", self.get(""))
            self.assertIn(server["url"], self.get("", "dev.local.ahara.io"))
        dup = self.register("--dup")["server"]
        self.assertEqual(dup["name"], "demo-2")
        self.assertNotEqual(server["port"], dup["port"])
        self.assertIn("HEAD", self.control("logs")["logs"])
        self.assertEqual(self.control("restart")["server"]["port"], server["port"])
        self.control("stop")
        self.control("stop", "demo-2")
        eventually(lambda: self.control("list")["servers"] == [])

    def test_dup_uses_first_available_hostname(self):
        self.assertEqual(self.register("--dup")["server"]["name"], "demo")
        self.assertEqual(self.register("--dup")["server"]["name"], "demo-2")
        self.assertEqual(self.register("--dup")["server"]["name"], "demo-3")
        self.control("stop")
        eventually(lambda: len(self.control("list")["servers"]) == 2)
        self.assertEqual(self.register("--dup")["server"]["name"], "demo")

    def test_agent_listeners_are_never_probed_or_attached(self):
        # Use real sockets and argv[0] aliases without starting actual agents.
        code = """from http.server import HTTPServer, BaseHTTPRequestHandler
from pathlib import Path
import sys
class Handler(BaseHTTPRequestHandler):
    def do_HEAD(self):
        Path("probed").touch()
        self.send_response(200)
        self.end_headers()
server = HTTPServer(("127.0.0.1", 0), Handler)
Path(sys.argv[1]).write_text(str(server.server_port))
server.serve_forever()
"""
        for name in ("agy", "claude", "codex", "codex-code-mode-host"):
            alias = self.home / name
            alias.symlink_to(sys.executable)
            port_file = self.cwd / (name + ".port")
            self.spawn(str(alias), "-c", code, str(port_file))
            eventually(port_file.exists)
            error = self.register("--port", port_file.read_text(), cmd=[], fail=True)
            self.assertIn("Refusing to proxy agent listener", error)
        self.assertEqual(self.register()["server"]["name"], "demo")
        self.assertFalse((self.cwd / "probed").exists())

    def test_launcher_child_is_excluded_but_its_dev_server_is_discoverable(self):
        alias = self.cwd / "sulion"
        alias.symlink_to(sys.executable)
        (self.cwd / "agent-launcher").write_text(
            """import subprocess, sys, signal
child = subprocess.Popen(sys.argv[1:])
signal.signal(signal.SIGTERM, lambda *_: child.terminate())
child.wait()
"""
        )
        agent = """from http.server import HTTPServer, SimpleHTTPRequestHandler
from pathlib import Path
import signal, subprocess, sys
server = HTTPServer(("127.0.0.1", 0), SimpleHTTPRequestHandler)
child = subprocess.Popen(sys.argv[1:])
def stop(*_):
    child.terminate()
    child.wait()
    sys.exit(0)
signal.signal(signal.SIGTERM, stop)
Path("internal.port").write_text(str(server.server_port))
server.serve_forever()
"""
        with socket.socket() as probe:
            probe.bind(("127.0.0.1", 0))
            port = str(probe.getsockname()[1])
        self.spawn(
            str(alias),
            "agent-launcher",
            sys.executable,
            "-c",
            agent,
            *[arg.replace("{port}", port) for arg in SERVE],
        )
        eventually(lambda: self.listening(port))
        internal = (self.cwd / "internal.port").read_text()
        self.assertIn(
            "agent listener", self.register("--port", internal, cmd=[], fail=True)
        )
        self.assertIn(f"--port {port}", self.register(fail=True))
        self.assertFalse(self.register("--port", port, cmd=[])["server"]["managed"])

    def test_pnpm_vite_arguments_follow_selected_package(self):
        (self.cwd / "package.json").write_text('{"scripts":{"dev":"other"}}')
        (self.cwd / "client/package.json").write_text('{"scripts":{"dev":"vite"}}')
        self.executable(
            "pnpm",
            """case "$*" in
  "--filter @demo/ui list --depth -1 --json")
    echo '[{"path":"client"}]'; exit 0;;
esac
printf '%s\\n' "$@" > args
exec python3 -m http.server "$PORT" --bind 127.0.0.1""",
        )
        for args in (
            ["--dir", "client", "dev"],
            ["-C", "client", "run", "dev"],
            ["--filter", "@demo/ui", "dev"],
            ["--filter", "@demo/ui", "run", "dev"],
            ["--dir=client", "dev", "--port={port}"],
            ["dev"],
        ):
            with self.subTest(args=args):
                row = self.register(cmd=["pnpm", *args])["server"]
                port = str(row["port"])
                expected = [arg.replace("{port}", port) for arg in args]
                if args[-1] == "dev" and len(args) > 1:
                    expected += ["--host", "127.0.0.1", "--port", port, "--strictPort"]
                self.assertEqual((self.cwd / "args").read_text().splitlines(), expected)
                self.control("stop")
                eventually(lambda: not self.control("list")["servers"])

    def test_wrong_port_warns_without_publishing_or_disrupting_a_slow_start(self):
        self.check_wrong_port("127.0.0.1")

    def test_ipv6_localhost_warning(self):
        try:
            with socket.socket(socket.AF_INET6) as probe:
                probe.bind(("::1", 0))
        except OSError:
            self.skipTest("IPv6 loopback unavailable")
        self.check_wrong_port("::1")

    def check_wrong_port(self, address):
        # Let the intended HTTP server start only after the diagnostic is visible.
        script = """import os, socket, sys, threading, time
from http.server import HTTPServer, SimpleHTTPRequestHandler
from pathlib import Path
class Other(HTTPServer):
    address_family = socket.AF_INET6 if sys.argv[1] == "::1" else socket.AF_INET
other = Other((sys.argv[1], 0), SimpleHTTPRequestHandler)
threading.Thread(target=other.serve_forever, daemon=True).start()
Path("other.port").write_text(str(other.server_port))
while not Path("continue").exists():
    time.sleep(0.05)
HTTPServer(("127.0.0.1", int(os.environ["PORT"])), SimpleHTTPRequestHandler).serve_forever()
"""
        with subprocess.Popen(
            [
                *self.cli,
                "register",
                "process",
                "--json",
                "--",
                sys.executable,
                "-c",
                script,
                address,
            ],
            cwd=self.cwd,
            env=self.env,
            text=True,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        ) as proc:
            try:
                eventually((self.cwd / "other.port").exists)
                other = (self.cwd / "other.port").read_text()
                eventually(
                    lambda: "Sulion is still waiting" in self.control("logs")["logs"]
                )
                (row,) = self.control("list")["servers"]
                self.assertEqual(row["status"], "starting")
                self.assertNotEqual(row["port"], int(other))
            finally:
                (self.cwd / "continue").touch()
            output, warning = proc.communicate(timeout=10)
            endpoint = "[::1]" if address == "::1" else address
            self.assertIn(endpoint + ":" + other, warning)
            self.assertIn(f"127.0.0.1:{row['port']}", warning)
            self.assertEqual(json.loads(output)["server"]["port"], row["port"])

    def test_restart_reports_failure_and_releases_the_name(self):
        cmd = [
            sys.executable,
            "-c",
            """import os, sys
from pathlib import Path
if Path("fail").exists():
    sys.exit("restart failed")
os.execvp(sys.argv[1], sys.argv[1:])""",
            *SERVE,
        ]
        self.register(cmd=cmd)
        (self.cwd / "fail").touch()
        self.assertIn("restart failed", self.control("restart", fail=True))
        eventually(lambda: not self.control("list")["servers"])
        self.assertEqual(self.register()["server"]["name"], "demo")

    def test_manual_listener_and_cleanup(self):
        with socket.socket() as probe:
            probe.bind(("127.0.0.1", 0))
            port = str(probe.getsockname()[1])
        proc = self.spawn(*[v.replace("{port}", port) for v in SERVE])
        eventually(lambda: self.listening(port))
        self.assertIn("--dup", self.register(fail=True))
        self.assertFalse(self.register("--port", port, cmd=[])["server"]["managed"])
        self.assertIn("Externally managed", self.control("stop", fail=True))
        self.control("unregister")
        self.assertIsNone(proc.poll())
        self.register("--port", port, cmd=[])
        proc.terminate()
        eventually(lambda: not self.control("list")["servers"])

    @staticmethod
    def listening(port):
        with socket.socket() as probe:
            return probe.connect_ex(("127.0.0.1", int(port))) == 0

    def test_paths_and_worktrees(self):
        self.register()
        cmd = [
            sys.executable,
            "-c",
            """from http.server import HTTPServer,BaseHTTPRequestHandler
import os
class Api(BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.end_headers()
        self.wfile.write(self.path.encode())
HTTPServer(('127.0.0.1',int(os.environ['PORT'])),Api).serve_forever()""",
        ]
        self.register("--path", "/api", cmd=cmd)
        if self.https:
            self.assertEqual(self.get("api/test"), "/api/test")
            self.assertIn("Directory listing", self.get(""))
        wt = self.home / "workspaces/demo/isolated"
        wt.mkdir(parents=True)
        (wt / ".git").write_text("gitdir: /tmp/worktree")
        self.assertRegex(self.register(cwd=wt)["server"]["name"], "^demo-[a-f0-9]{8}$")
        self.assertIn("another checkout", self.register("demo", cwd=wt, fail=True))
        self.assertIn("DNS label", self.register("bad.name", fail=True))
        self.assertIn("DNS label", self.register("--path", "/a *", fail=True))
        self.assertIn(
            "exited",
            self.register("crash", cmd=[sys.executable, "-c", "exit(1)"], fail=True),
        )

    def test_job_with_nested_process_group_survives_registry_restart(self):
        # Package managers can run scripts in their own process groups.
        cmd = [
            sys.executable,
            "-c",
            "import subprocess,sys; sys.exit(subprocess.Popen(sys.argv[1:],process_group=0).wait())",
            *SERVE,
        ]
        before = self.register(cmd=cmd)["server"]
        self.registry.terminate()
        self.registry.wait(timeout=5)
        self.sock.unlink(missing_ok=True)
        self.start_registry()
        eventually(
            lambda: any(r["status"] == "ready" for r in self.control("list")["servers"])
        )
        after = self.control("list")["servers"][0]
        self.assertEqual((before["port"], before["url"]), (after["port"], after["url"]))
        self.control("stop")
        self.assertFalse(self.listening(after["port"]))
