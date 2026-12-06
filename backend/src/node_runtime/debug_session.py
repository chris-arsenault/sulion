"""Run a workspace DAP adapter interactively. Send one JSON request per line."""

import argparse
import json
import os
import queue
import shutil
import subprocess
import sys
import threading


def receive(stream):
    while True:
        headers = {}
        while True:
            line = stream.readline()
            if not line:
                return
            if not line.strip():
                break
            key, value = line.decode("ascii").split(":", 1)
            headers[key.lower()] = value.strip()
        size = int(headers["content-length"])
        if size < 0:
            raise ValueError("negative DAP message length")
        data = stream.read(size)
        if len(data) != size:
            raise ValueError("incomplete DAP message")
        yield json.loads(data)


def session(adapter):
    proc = subprocess.Popen(adapter, stdin=subprocess.PIPE, stdout=subprocess.PIPE)
    incoming = queue.SimpleQueue()
    closed = object()
    initialized = threading.Event()

    def read_commands():
        with os.fdopen(os.dup(sys.stdin.fileno()), "rb", buffering=0) as source:
            for line in source:
                incoming.put(line)
        incoming.put(None)

    def relay():
        try:
            for message in receive(proc.stdout):
                print(json.dumps(message, ensure_ascii=False), flush=True)
                if (
                    message.get("type") == "response"
                    and message.get("command") == "initialize"
                ):
                    initialized.set()
        except (ValueError, KeyError, OSError) as e:
            print(f"sulion debug: {e}", file=sys.stderr)
        finally:
            initialized.set()
            incoming.put(closed)

    thread = threading.Thread(target=relay, daemon=True)
    thread.start()
    threading.Thread(target=read_commands, daemon=True).start()
    seq = 0
    disconnected = False

    def send(command, arguments):
        nonlocal seq
        seq += 1
        data = json.dumps(
            dict(type="request", seq=seq, command=command, arguments=arguments)
        ).encode()
        proc.stdin.write(f"Content-Length: {len(data)}\r\n\r\n".encode() + data)
        proc.stdin.flush()

    try:
        send(
            "initialize",
            dict(
                clientID="sulion",
                adapterID=os.path.basename(adapter[0]),
                linesStartAt1=True,
                columnsStartAt1=True,
                pathFormat="path",
            ),
        )
        initialized.wait(timeout=10)
        while True:
            line = incoming.get()
            if line is closed:
                break
            if line is None:
                if proc.poll() is None:
                    send("disconnect", {})
                    disconnected = True
                break
            try:
                request = json.loads(line)
                command = request["command"]
                if not isinstance(command, str) or not isinstance(
                    request.get("arguments", {}), dict
                ):
                    raise ValueError("expected command and arguments object")
            except (ValueError, KeyError, TypeError) as e:
                print(f"sulion debug: {e}", file=sys.stderr)
                continue
            send(command, request.get("arguments", {}))
            if command == "disconnect":
                disconnected = True
                break
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            if not disconnected:
                raise
    finally:
        proc.stdin.close()
        if proc.poll() is None:
            proc.terminate()
            try:
                proc.wait(timeout=2)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()
        thread.join(timeout=2)
    return 0 if disconnected and proc.returncode in (0, -15, -9) else proc.returncode


if __name__ == "__main__":
    parser = argparse.ArgumentParser(
        prog="sulion debug",
        description=__doc__,
        epilog='Example: sulion debug gdb -q -nx -i=dap. Send {"command":"threads"} to inspect threads.',
    )
    parser.add_argument(
        "adapter", nargs=argparse.REMAINDER, help="adapter executable and its arguments"
    )
    args = parser.parse_args()
    if not args.adapter or not shutil.which(args.adapter[0]):
        parser.exit(
            1,
            f"sulion debug: adapter unavailable: {args.adapter or 'specify an executable'}\n",
        )
    try:
        sys.exit(session(args.adapter))
    except (OSError, ValueError, subprocess.TimeoutExpired) as e:
        parser.exit(1, f"sulion debug: {e}\n")
