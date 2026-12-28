"""Development server CLI and detached supervisor in the originating toolset."""

import argparse
import contextlib
import hashlib
import http.client
import json
import os
from pathlib import Path
import re
import select
import signal
import socket
import subprocess
import sys
import time
import uuid

SOCKET = str(Path.home() / ".local/share/sulion-dev.sock")
JOB = ["sulion", "job", "run"]


def connect():
    sock = socket.socket(socket.AF_UNIX)
    try:
        try:
            sock.connect(SOCKET)
        except (FileNotFoundError, ConnectionRefusedError) as exc:
            raise ConnectionError(
                "The devbox HTTPS registry is unavailable on this node"
            ) from exc
        return sock.makefile("rwb", buffering=0)
    finally:
        sock.close()


def send(stream, obj):
    stream.write(json.dumps(obj).encode() + b"\n")


def receive(stream):
    line = stream.readline()
    if not line:
        raise ConnectionError("Development registry disconnected")
    data = json.loads(line)
    if "error" in data:
        raise ValueError(data["error"])
    return data


def request(msg):
    with connect() as stream:
        send(stream, msg)
        return receive(stream)


def workspace():
    cwd = Path.cwd().resolve()
    root = next((p for p in [cwd, *cwd.parents] if (p / ".git").exists()), cwd)
    bound = Path(os.environ.get("SULION_WORKSPACE_PATH", "/")).resolve()
    if (
        root == cwd
        and bound != Path("/")
        and cwd.is_relative_to(bound)
        and not (cwd / ".git").exists()
    ):
        root = bound
    repo = root.name
    suffix = ""
    if (root / ".git").is_file():
        if root == bound and os.environ.get("SULION_REPO_NAME"):
            repo = os.environ["SULION_REPO_NAME"]
        elif root.parent.parent.name == "workspaces":
            repo = root.parent.name
        suffix = "-" + hashlib.sha256(os.fsencode(root)).hexdigest()[:8]
    label = re.sub("[^a-z0-9]+", "-", repo.lower()).strip("-")
    return root, repo, label[: 63 - len(suffix)].rstrip("-") + suffix


def listeners():
    """IPv4 loopback-reachable listening socket inodes, keyed by port."""
    result = {}
    for protocol, hosts in (("tcp", {"0100007F", "00000000"}), ("tcp6", {"0" * 32})):
        table = Path("/proc/net") / protocol
        if table.exists():
            for line in table.read_text().splitlines()[1:]:
                fields = line.split()
                addr, port = fields[1].split(":")
                if fields[3] == "0A" and addr in hosts:
                    result[int(port, 16)] = f"socket:[{fields[9]}]"
    return result


def owner(pid, inode):
    with contextlib.suppress(OSError):
        for fd in Path(f"/proc/{pid}/fd").iterdir():
            with contextlib.suppress(OSError):
                if os.readlink(fd) == inode:
                    return True
    return False


def find_listeners(root, ports, session=None):
    for process in Path("/proc").iterdir():
        if not process.name.isdecimal():
            continue
        pid = int(process.name)
        try:
            if session is not None:
                if os.getsid(pid) != session:
                    continue
            elif not Path(os.readlink(process / "cwd")).is_relative_to(root):
                continue
            for port, inode in ports.items():
                if owner(pid, inode):
                    yield port, pid, inode
        except OSError:
            continue


def responds(port, hostname):
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=0.6)
    try:
        conn.request("HEAD", "/", headers={"Host": hostname})
        return conn.getresponse().status
    except (OSError, http.client.HTTPException):
        return None
    finally:
        conn.close()


def unmanaged(root, known):
    ports = {
        port: inode
        for port, inode in listeners().items()
        if port >= 1024 and port not in known
    }
    for port, pid, _ in find_listeners(root, ports):
        if responds(port, "localhost"):
            raise ValueError(
                f"Possible unregistered server for {root.name} on port {port} (PID {pid}). "
                f"Register it with --port {port} or use --dup to start another."
            )


def launch_command(argv, port):
    cmd = [v.replace("{port}", str(port)) for v in argv]
    if any(a == "--port" or a.startswith("--port=") for a in cmd):
        return cmd
    # Vite ignores PORT. Give direct and package-script launches a strict
    # port so fallback cannot point the proxy at somebody else's listener.
    vite = Path(cmd[0]).name == "vite"
    if cmd[0] in ("pnpm", "npm", "yarn", "bun") and len(cmd) > 1:
        script = cmd[2] if cmd[1] == "run" and len(cmd) > 2 else cmd[1]
        with contextlib.suppress(OSError, ValueError):
            body = (
                json.loads(Path("package.json").read_text())
                .get("scripts", {})
                .get(script, "")
            )
            vite = bool(re.match(r"^vite(?:\s|$)", body)) or script == "vite"
        if vite and cmd[0] == "npm" and "--" not in cmd:
            cmd.append("--")
    if vite:
        cmd.extend(["--host", "127.0.0.1", "--port", str(port), "--strictPort"])
    return cmd


class Server:
    def __init__(self, row, argv, attached):
        self.row = row
        self.argv = argv
        self.listener = attached
        self.job = None
        self.session = None
        self.log = None

    def logs(self):
        if not self.log or not self.log.exists():
            return ""
        with self.log.open("rb") as output:
            output.seek(max(0, self.log.stat().st_size - 16384))
            return output.read().decode(errors="replace")

    def start(self, stream):
        row = self.row
        port = row["port"]
        host = row["url"].split("/")[2]
        if self.argv:
            if port in listeners():
                raise ValueError(f"Port {port} is already in use")
            name = "dev-" + uuid.uuid4().hex
            env = dict(
                os.environ,
                HOST="127.0.0.1",
                PORT=str(port),
                SULION_DEV_URL=row["url"],
                __VITE_ADDITIONAL_SERVER_ALLOWED_HOSTS=host,
            )
            self.job = subprocess.Popen(
                [*JOB, name, "--", *launch_command(self.argv, port)],
                stdout=subprocess.PIPE,
                env=env,
                text=True,
            )
            first = self.job.stdout.readline()
            if not first:
                raise ValueError("Could not launch Sulion job")
            event = json.loads(first)
            if event["event"] != "started":
                raise ValueError(event.get("detail", "Job exited at startup"))
            self.session = event["pid"]
            self.log = Path(event["output"])
            self.listener = None
        deadline = time.monotonic() + 90
        while time.monotonic() < deadline:
            if self.job and self.job.poll() is not None:
                raise ValueError(f"Server exited during startup. {self.logs()[-1000:]}")
            if not self.listener and (inode := listeners().get(port)):
                self.listener = next(
                    find_listeners(None, {port: inode}, self.session), None
                )
            if self.listener and self.alive():
                status = responds(port, host)
                if status:
                    if status == 403 and responds(port, "localhost") != 403:
                        raise ValueError(
                            f"Server rejected hostname {host}. Add it to the allowed hosts."
                        )
                    return
            if select.select([stream], [], [], 0.15)[0]:
                self.startup_request(stream, receive(stream))
        raise ValueError(
            f"No HTTP listener on 127.0.0.1:{port}. Pass --port '{{port}}' to the command."
        )

    def alive(self):
        if not self.listener:
            return False
        _, pid, inode = self.listener
        return (not self.job or self.job.poll() is None) and owner(pid, inode)

    def signal_job(self, sig):
        # sulion job starts a fresh session. pnpm may give each child a
        # separate process group, so signal every group in that session.
        groups = set()
        for proc in Path("/proc").glob("[0-9]*"):
            pid = int(proc.name)
            with contextlib.suppress(OSError):
                if os.getsid(pid) == self.session:
                    groups.add(os.getpgid(pid))
        for group in groups:
            with contextlib.suppress(ProcessLookupError):
                os.killpg(group, sig)

    def stop(self):
        if self.job:
            if self.session:
                self.signal_job(signal.SIGTERM)
            else:
                self.job.terminate()
            try:
                self.job.wait(timeout=4)
            except subprocess.TimeoutExpired:
                if self.session:
                    self.signal_job(signal.SIGKILL)
                self.job.kill()
                self.job.wait()
            self.job.stdout.close()
            self.job = self.session = None

    def startup_request(self, stream, req):
        if req["action"] == "unregister" or (req["action"] == "stop" and self.argv):
            self.stop()
            send(stream, {"reply": req["token"], "result": {"server": self.row}})
            raise ValueError("Server startup cancelled")
        result = (
            {"logs": self.logs()}
            if req["action"] == "logs" and self.job
            else {"error": "Server is still starting"}
        )
        send(stream, {"reply": req["token"], "result": result})

    def publish(self, stream, status):
        send(stream, {"status": status})
        while True:
            msg = receive(stream)
            if msg.get("published"):
                self.row["status"] = status
                return
            self.startup_request(stream, msg)

    def reconnect(self):
        # Host releases can replace the registry while toolset jobs survive.
        # Reclaim the exact route, never override a newly claimed name.
        for _ in range(30):
            if not self.alive() or not Path(SOCKET).parent.exists():
                break
            try:
                stream = connect()
                try:
                    send(stream, dict(self.row, action="register"))
                    claim = receive(stream)
                    if claim.get("existing"):
                        raise ValueError("Route has been reassigned")
                    self.row = claim["server"]
                    self.publish(stream, "ready")
                    return stream
                except Exception:
                    stream.close()
                    raise
            except OSError:
                time.sleep(1)
        raise ConnectionError("Could not restore development server registration")

    def supervise(self, stream, report):
        try:
            self.start(stream)
            self.publish(stream, "ready")
            send(report, {"server": self.row})
            report.close()
            while self.alive():
                if not select.select([stream], [], [], 1)[0]:
                    continue
                try:
                    req = receive(stream)
                except ConnectionError:
                    stream.close()
                    stream = self.reconnect()
                    continue
                action = req["action"]
                result = {"server": self.row}
                if action == "unregister" or (action == "stop" and self.argv):
                    self.publish(stream, "stopping")
                    self.stop()
                    send(stream, {"reply": req["token"], "result": result})
                    return
                if not self.argv:
                    result = {
                        "error": "Externally managed server. Use unregister to detach it."
                    }
                elif action == "logs":
                    result["logs"] = self.logs()
                elif action == "restart":
                    self.publish(stream, "starting")
                    self.stop()
                    try:
                        self.start(stream)
                        self.publish(stream, "ready")
                    except (ValueError, OSError) as exc:
                        send(
                            stream,
                            {"reply": req["token"], "result": {"error": str(exc)}},
                        )
                        return
                send(stream, {"reply": req["token"], "result": result})
        except (ValueError, OSError) as exc:
            if not report.closed:
                send(report, {"error": str(exc)})
        finally:
            self.stop()
            stream.close()


def register(args, command):
    root, repo, name = workspace()
    name = args.name or name
    attached = None
    if not command:
        if not args.port:
            raise ValueError(
                "Specify --port for an existing server or -- COMMAND to launch"
            )
        inode = listeners().get(args.port)
        if inode:
            attached = next(find_listeners(root, {args.port: inode}), None)
        if not attached:
            raise ValueError(f"No listener belonging to {root} on port {args.port}")
    stream = connect()
    send(
        stream,
        dict(
            action="register",
            name=name,
            path=args.path,
            workspace=str(root),
            repo=repo,
            port=args.port,
            pty=os.environ.get("SULION_PTY_ID"),
            managed=bool(command),
            dup=args.dup,
        ),
    )
    claim = receive(stream)
    if claim.get("existing"):
        stream.close()
        return claim
    if command and not args.dup and args.path == "/":
        # Reserve before scanning so simultaneous callers see "starting".
        try:
            rows = request({"action": "list"})["servers"]
            unmanaged(
                root, {r["port"] for r in rows if r["id"] != claim["server"]["id"]}
            )
        except Exception:
            stream.close()
            raise
    read, write = os.pipe()
    if os.fork() == 0:
        os.close(read)
        os.setsid()
        with open(os.devnull, "r+b") as null:
            for fd in (0, 1, 2):
                os.dup2(null.fileno(), fd)
        try:
            with os.fdopen(write, "wb", 0) as report:
                Server(claim["server"], command, attached).supervise(stream, report)
        finally:
            os._exit(0)
    stream.close()
    os.close(write)
    with os.fdopen(read, "rb") as report:
        return receive(report)


def main(argv):
    parser = argparse.ArgumentParser(prog="sulion " + argv[0])
    command = []
    if argv[0] == "register" and "--" in argv:
        split = argv.index("--")
        command, argv = argv[split + 1 :], argv[:split]
    if argv[0] == "register":
        parser.add_argument("kind", choices=["process"])
        parser.add_argument("name", nargs="?")
        parser.add_argument("--port", type=int)
        parser.add_argument("--dup", action="store_true")
    else:
        parser.add_argument(
            "action", choices=["list", "logs", "restart", "stop", "unregister"]
        )
        parser.add_argument("name", nargs="?")
    parser.add_argument("--path", default="/")
    parser.add_argument("--json", action="store_true")
    args = parser.parse_args(argv[1:])
    if argv[0] == "register":
        data = register(args, command)
    else:
        data = request(
            dict(action=args.action, name=args.name or workspace()[2], path=args.path)
        )
    if args.json:
        print(json.dumps(data))
    elif "servers" in data:
        for row in data["servers"]:
            print(row["status"], row["url"], row["port"], row["workspace"])
        if not data["servers"]:
            print("No registered development servers")
        if not data["proxy"]:
            print("HTTPS proxy unavailable", file=sys.stderr)
    elif "logs" in data:
        print(data["logs"], end="")
    else:
        row = data["server"]
        if data.get("existing"):
            status = "running" if row["status"] == "ready" else row["status"]
            print(
                f"{row['repo']} server is already {status} on port {row['port']}. Use --dup for another instance."
            )
            print("Owner:", row["pty"] or row["workspace"])
        elif argv[0] == "process":
            print(
                {
                    "stop": "Stopped",
                    "unregister": "Unregistered",
                    "restart": "Restarted",
                }[args.action],
                row["name"],
            )
        else:
            print("Ready on port", row["port"])
        print(row["url"])


if __name__ == "__main__":
    try:
        main(sys.argv[1:])
    except (OSError, ValueError) as e:
        sys.exit(f"sulion process: {e}")
