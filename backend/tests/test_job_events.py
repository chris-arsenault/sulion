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
