"""Node-wide process leases. Only a local Unix socket can change Caddy routes."""

import asyncio
import html
import json
from pathlib import Path
import re
import socket
import sys
import time
import uuid

DOMAIN = "dev.local.ahara.io"
LABEL = re.compile("[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?")
PATH = re.compile(r"/(?:[A-Za-z0-9_-]+(?:/[A-Za-z0-9_-]+)*)?")


def send(writer, data):
    writer.write(json.dumps(data).encode() + b"\n")


def write_atomic(path, text):
    temp = path.with_suffix(".new")
    temp.write_text(text)
    temp.replace(path)


def render(servers, directory):
    links, routes = [], []
    for i, row in enumerate(sorted(servers, key=lambda r: -len(r["path"]))):
        if row["status"] != "ready":
            continue
        name, path = row["name"], row["path"]
        links.append(f'<li><a href="{html.escape(row["url"])}">{name}{path}</a></li>')
        routes.extend([f"@s{i} {{", f"host {name}.{DOMAIN}"])
        if path != "/":
            routes.append(f"path {path} {path}/*")
        routes.extend(
            [
                "}",
                f"handle @s{i} {{",
                f"reverse_proxy 127.0.0.1:{row['port']} {{",
                "stream_close_delay 5m",
                "}",
                "}",
            ]
        )
    write_atomic(directory / "routes.caddy", "\n".join(routes) + "\n")
    write_atomic(
        directory / "www/index.html",
        """<!doctype html><html lang="en">
<meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>Development servers · Sulion</title>
<style>body{font:16px system-ui;background:#111921;color:#edf4ff;max-width:42rem;margin:8vh auto;padding:1rem}
h1{font-size:1.5rem}small{color:#90a4b5;letter-spacing:.1em}ul{padding:0;list-style:none}
a{display:block;padding:1rem 0;color:#74deca;border-bottom:1px solid #334351;overflow-wrap:anywhere}
a:hover{color:white}</style><small>SULION</small><h1>Development servers</h1>"""
        + (
            "<ul>" + "".join(sorted(links)) + "</ul>"
            if links
            else "<p>No servers running.</p>"
        )
        + "</html>",
    )


class Registry:
    def __init__(self, directory, config):
        self.directory = directory
        self.config = config
        self.rows = {}
        self.owners = {}
        self.pending = {}
        self.dirty = asyncio.Event()
        self.lock = asyncio.Lock()

    async def publish(self):
        async with self.lock:
            render(self.rows.values(), self.directory)
            if not (self.directory / "admin.sock").exists():
                self.dirty.set()
                return False
            proc = await asyncio.create_subprocess_exec(
                "caddy",
                "reload",
                "--config",
                self.config,
                "--adapter",
                "caddyfile",
                "--address",
                f"unix/{self.directory}/admin.sock",
            )
            if await proc.wait():
                self.dirty.set()
                return False
            self.dirty.clear()
            return True

    async def reconcile(self):
        # Also clear obsolete routes after a registry restart. A missing
        # certificate at first boot is recoverable on the next enrollment.
        self.dirty.set()
        while True:
            await self.dirty.wait()
            if not await self.publish():
                await asyncio.sleep(5)

    def claim(self, request, writer):
        name, path = request["name"], request["path"]
        workspace = request["workspace"]
        if not LABEL.fullmatch(name) or not PATH.fullmatch(path):
            raise ValueError("Expected a DNS label and a path like /api")
        existing = [r for r in self.rows.values() if r["name"] == name]
        same = next(
            (r for r in existing if r["workspace"] == workspace and r["path"] == path),
            None,
        )
        if same and not request.get("dup"):
            send(writer, {"existing": True, "server": same})
            return None
        if existing and request.get("dup"):
            used = {r["name"] for r in self.rows.values()}
            i = 2
            while True:
                suffix = f"-{i}"
                label = name[: 63 - len(suffix)].rstrip("-") + suffix
                if label not in used:
                    name = label
                    break
                i += 1
        elif any(r["workspace"] != workspace for r in existing):
            raise ValueError(
                f"{name} belongs to another checkout. Choose a name or use --dup"
            )
        used_ports = {r["port"] for r in self.rows.values()}
        port = request.get("port")
        if port is None:
            while True:
                with socket.socket() as probe:
                    probe.bind(("127.0.0.1", 0))
                    port = probe.getsockname()[1]
                if port not in used_ports:
                    break
        if type(port) is not int or not 1024 <= port <= 65535 or port in used_ports:
            raise ValueError(f"Port {port} is reserved or in use")
        row = dict(
            id=uuid.uuid4().hex,
            name=name,
            path=path,
            workspace=workspace,
            repo=request["repo"],
            port=port,
            pty=request.get("pty"),
            started=int(time.time()),
            managed=request["managed"],
            status="starting",
            url=f"https://{name}.{DOMAIN}{path}",
        )
        self.rows[row["id"]] = row
        self.owners[row["id"]] = writer
        send(writer, {"server": row})
        return row

    async def lease(self, request, reader, writer):
        # No await between lookup and reservation, even for a slow start.
        row = self.claim(request, writer)
        if not row:
            return
        key = row["id"]
        try:
            while line := await reader.readline():
                msg = json.loads(line)
                if "status" in msg:
                    row["status"] = msg["status"]
                    if await self.publish():
                        send(writer, {"published": True})
                    else:
                        send(
                            writer,
                            {
                                "error": "HTTPS proxy unavailable. Check Caddy and enrollment."
                            },
                        )
                elif "reply" in msg:
                    future = self.pending.get((key, msg["reply"]))
                    if future and not future.done():
                        future.set_result(msg["result"])
        finally:
            del self.rows[key], self.owners[key]
            for (owner, _), future in self.pending.items():
                if owner == key and not future.done():
                    future.set_result({"error": "Server exited"})
            if row["status"] == "ready":
                await self.publish()

    async def control(self, req):
        action = req["action"]
        if action == "list":
            return {
                "servers": list(self.rows.values()),
                "proxy": not self.dirty.is_set(),
            }
        if action not in ("logs", "stop", "unregister", "restart"):
            raise ValueError("Unknown process action")
        row = next(
            (
                r
                for r in self.rows.values()
                if (
                    r["id"] == req["id"]
                    if "id" in req
                    else (r["name"], r["path"]) == (req["name"], req["path"])
                )
            ),
            None,
        )
        if not row or ("pty" in req and row["pty"] != req["pty"]):
            raise ValueError("No matching development server")
        token = uuid.uuid4().hex
        key = (row["id"], token)
        future = self.pending[key] = asyncio.get_running_loop().create_future()
        try:
            send(self.owners[row["id"]], {"action": action, "token": token})
            # Allow the 90s readiness window plus shutdown and route reloads.
            return await asyncio.wait_for(future, 110 if action == "restart" else 15)
        finally:
            self.pending.pop(key)

    async def handle(self, reader, writer):
        try:
            req = json.loads(await asyncio.wait_for(reader.readline(), 5))
            if req["action"] == "register":
                await self.lease(req, reader, writer)
            else:
                send(writer, await self.control(req))
        except (OSError, ValueError, TypeError, KeyError, TimeoutError) as e:
            send(writer, {"error": str(e) or "Server did not respond"})
        finally:
            writer.close()


async def main(sock, directory, config):
    registry = Registry(Path(directory), config)
    # systemd owns the socket path, which is outside the service sandbox.
    listener = (
        {"sock": socket.socket(fileno=3), "cleanup_socket": False}
        if sock == "systemd"
        else {"path": sock}
    )
    server = await asyncio.start_unix_server(
        registry.handle, limit=256 * 1024, **listener
    )
    await asyncio.gather(server.serve_forever(), registry.reconcile())


if __name__ == "__main__":
    asyncio.run(main(*sys.argv[1:]))
