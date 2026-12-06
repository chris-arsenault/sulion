import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
import urllib.request


class JobEvents(unittest.TestCase):
    def test_subscriber_gets_readiness_while_command_is_live(self):
        cli = Path(__file__).resolve().parents[1] / "src/node_runtime/job_events.py"
        command = (
            [os.environ["SULION_TEST_BINARY"], "job"]
            if "SULION_TEST_BINARY" in os.environ
            else [sys.executable, "-I", str(cli)]
        )
        server = """from http.server import HTTPServer, BaseHTTPRequestHandler
class Health(BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(204)
        self.end_headers()
server = HTTPServer(('127.0.0.1', 0), Health)
print('LISTEN', server.server_port, flush=True)
server.timeout = 30
server.handle_request()
server.handle_request()
server.server_close()
"""
        with tempfile.TemporaryDirectory() as cache:
            env = dict(os.environ, XDG_CACHE_HOME=cache)

            def read(*args):
                return subprocess.check_output(
                    [*command, *args], text=True, env=env, timeout=15
                )

            with subprocess.Popen(
                [
                    *command,
                    "run",
                    "http",
                    "--ready",
                    "LISTEN",
                    "--match",
                    "GET /health",
                    "--",
                    sys.executable,
                    "-u",
                    "-c",
                    server,
                ],
                stdout=subprocess.PIPE,
                text=True,
                env=env,
            ) as owner:
                self.assertEqual(
                    json.loads(owner.stdout.readline())["event"], "started"
                )
                ready = json.loads(read("wait", "http", "ready"))
                self.assertIsNone(owner.poll())
                port = int(ready["line"].split()[1])
                cursor = str(ready["sequence"])
                with subprocess.Popen(
                    [*command, "events", "http", "--follow", "--after", cursor],
                    stdout=subprocess.PIPE,
                    text=True,
                    env=env,
                ) as subscriber:
                    for request in ("first", "second"):
                        with urllib.request.urlopen(
                            f"http://127.0.0.1:{port}/health?{request}", timeout=5
                        ) as response:
                            self.assertEqual(response.status, 204)
                    output, _ = subscriber.communicate(timeout=10)
                received = [json.loads(line) for line in output.splitlines()]
                self.assertEqual(
                    [e["event"] for e in received], ["match", "match", "exit"]
                )
                first, second, _ = received
                self.assertIn("first", first["line"])
                self.assertIn("second", second["line"])
                next_match = read(
                    "wait", "http", "match", "--after", str(first["sequence"])
                )
                self.assertEqual(json.loads(next_match), second)
                self.assertEqual(
                    json.loads(read("wait", "http", "exit"))["exit_code"], 0
                )
                self.assertEqual(owner.wait(timeout=5), 0)
                self.assertIn(
                    "GET /health", json.loads(read("wait", "http", "match"))["line"]
                )
                self.assertIn("GET /health", read("tail", "http"))
                reused = subprocess.run(
                    [*command, "run", "http", "--", sys.executable, "-c", "pass"],
                    text=True,
                    capture_output=True,
                    env=env,
                )
                self.assertNotEqual(reused.returncode, 0)
                self.assertIn("already exists", reused.stderr)

    def test_debug_waits_for_initialize_before_forwarding_requests(self):
        debug_cli = (
            Path(__file__).resolve().parents[1] / "src/node_runtime/debug_session.py"
        )
        fake_adapter = """import json, sys, time
def read_msg():
    headers = {}
    while True:
        line = sys.stdin.buffer.readline()
        if not line:
            return None
        if not line.strip():
            break
        k, v = line.decode('ascii').split(':', 1)
        headers[k.lower()] = v.strip()
    return json.loads(sys.stdin.buffer.read(int(headers['content-length'])))
def send_msg(obj):
    data = json.dumps(obj).encode()
    sys.stdout.buffer.write(f'Content-Length: {len(data)}\\r\\n\\r\\n'.encode() + data)
    sys.stdout.buffer.flush()
seen = []
while True:
    msg = read_msg()
    if msg is None:
        break
    cmd = msg['command']
    seen.append(cmd)
    if cmd == 'initialize':
        time.sleep(0.15)
        send_msg({'type': 'response', 'command': 'initialize', 'request_seq': msg['seq'], 'success': True, 'seq': 1})
    elif cmd == 'threads':
        send_msg({'type': 'response', 'command': 'threads', 'request_seq': msg['seq'], 'success': True, 'body': {'seen': seen}, 'seq': 2})
    elif cmd == 'disconnect':
        send_msg({'type': 'response', 'command': 'disconnect', 'request_seq': msg['seq'], 'success': True, 'seq': 3})
        break
"""
        proc = subprocess.run(
            [
                sys.executable,
                "-I",
                str(debug_cli),
                sys.executable,
                "-u",
                "-c",
                fake_adapter,
            ],
            input='{"command":"threads"}\n{"command":"disconnect"}\n',
            text=True,
            capture_output=True,
            timeout=10,
        )
        self.assertEqual(proc.returncode, 0, proc.stderr)
        messages = [json.loads(line) for line in proc.stdout.splitlines()]
        self.assertEqual(
            [m["command"] for m in messages], ["initialize", "threads", "disconnect"]
        )
