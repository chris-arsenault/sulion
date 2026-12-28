"""Run and subscribe to commands in the current workspace terminal."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import signal
import subprocess
import sys
import time


def directory(name):
    if not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9._-]{0,95}", name):
        raise ValueError(
            "use a short job name containing letters, digits, dots, dashes or underscores"
        )
    owner = os.environ.get("SULION_PTY_ID") or str(Path.cwd())
    scope = hashlib.sha256(owner.encode()).hexdigest()
    return (
        Path(os.environ.get("XDG_CACHE_HOME", Path.home() / ".cache"))
        / "sulion/jobs"
        / scope
        / name
    )


def run(args, argv):
    ready = re.compile(args.ready) if args.ready else None
    matches = [re.compile(p) for p in args.match]
    path = directory(args.name)
    path.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
    try:
        path.mkdir(mode=0o700)
    except FileExistsError:
        raise ValueError(
            f"job {args.name!r} already exists in this terminal; choose a fresh name"
        ) from None
    owner_tmp = path / ".owner.tmp"
    owner_tmp.write_text(str(os.getpid()))
    os.replace(owner_tmp, path / "owner")
    with (path / "events").open("x") as stream, (path / "output").open("xb") as output:
        sequence = 0

        def publish(event, **data):
            nonlocal sequence
            sequence += 1
            line = json.dumps(
                {"job": args.name, "sequence": sequence, "event": event, **data}
            )
            print(line, file=stream, flush=True)
            print(line, flush=True)

        try:
            proc = subprocess.Popen(
                argv,
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
                stdin=subprocess.DEVNULL,
                start_new_session=True,
            )
        except OSError as error:
            publish("exit", exit_code=127, detail=str(error))
            return 127

        def forward(signum, _frame):
            try:
                os.killpg(proc.pid, signum)
            except ProcessLookupError:
                pass

        for signum in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
            signal.signal(signum, forward)
        try:
            publish(
                "started",
                pid=proc.pid,
                output=str(path / "output"),
                command=argv,
                pty=os.environ.get("SULION_PTY_ID"),
            )
            for raw in proc.stdout:
                output.write(raw)
                output.flush()
                line = raw.decode(errors="replace").rstrip("\r\n")
                if ready and ready.search(line):
                    publish("ready", line=line)
                    ready = None
                for pattern in matches:
                    if pattern.search(line):
                        publish("match", pattern=pattern.pattern, line=line)
            code = proc.wait()
            publish("exit", exit_code=code)
            return code if code >= 0 else 128 - code
        finally:
            if proc.poll() is None:
                forward(signal.SIGTERM, None)
                proc.wait()


def consume(stream, after, event, follow):
    sequence = 0
    pending = ""
    while True:
        chunk = stream.readline()
        if not chunk:
            if pending.strip():
                line = pending
                pending = ""
            else:
                break
        elif not chunk.endswith("\n"):
            pending += chunk
            continue
        else:
            line = pending + chunk
            pending = ""
        if not line.strip():
            continue
        sequence += 1
        data = json.loads(line)
        # Event logs from earlier versions have the same one-record-per-line format.
        data.setdefault("sequence", sequence)
        kind = data["event"]
        if sequence > after and (event is None or kind in (event, "exit")):
            print(json.dumps(data), flush=True)
            if event:
                return 0 if kind == event else 1
        if kind == "exit":
            return int(event is not None)
    if follow:
        raise ValueError("job owner stopped without recording an exit event")
    return 0


def wait_for_job_files(path, timeout=2.0):
    deadline = time.monotonic() + timeout
    while not ((path / "owner").is_file() and (path / "events").is_file()):
        if time.monotonic() >= deadline:
            break
        time.sleep(0.025)


def read_events(path, after, event=None, follow=False):
    if after < 0:
        raise ValueError("expected a nonnegative event sequence")
    if not follow:
        with (path / "events").open() as stream:
            return consume(stream, after, event, False)
    wait_for_job_files(path)
    pid = int((path / "owner").read_text())
    with subprocess.Popen(
        ["tail", "-n", "+1", "-f", f"--pid={pid}", str(path / "events")],
        stdout=subprocess.PIPE,
        text=True,
    ) as tail:
        try:
            return consume(tail.stdout, after, event, True)
        finally:
            tail.terminate()


def main(argv):
    parser = argparse.ArgumentParser(prog="sulion job", description=__doc__)
    commands = parser.add_subparsers(dest="action", required=True)
    start = commands.add_parser(
        "run", help="run NAME [--ready REGEX] [--match REGEX] -- COMMAND ..."
    )
    start.add_argument("name")
    start.add_argument("--ready")
    start.add_argument("--match", action="append", default=[])
    subscribe = commands.add_parser(
        "wait", help="subscribe to a recorded or future event"
    )
    subscribe.add_argument("name")
    subscribe.add_argument("event", choices=["started", "ready", "match", "exit"])
    subscribe.add_argument("--after", type=int, default=0, metavar="SEQUENCE")
    tail = commands.add_parser("tail")
    tail.add_argument("name")
    tail.add_argument("--lines", type=int, default=30)
    events = commands.add_parser("events")
    events.add_argument("name")
    events.add_argument("--after", type=int, default=0, metavar="SEQUENCE")
    events.add_argument(
        "--follow",
        action="store_true",
        help="stream existing and new events through exit",
    )
    rest = []
    if argv[:1] == ["run"] and "--" in argv:
        index = argv.index("--")
        argv, rest = argv[:index], argv[index + 1 :]
    args = parser.parse_args(argv)
    if args.action == "run":
        if not rest:
            parser.error("expected -- COMMAND after the job options")
        return run(args, rest)
    path = directory(args.name)
    if args.action == "wait":
        return read_events(path, args.after, args.event, follow=True)
    if args.action == "events":
        return read_events(path, args.after, follow=args.follow)
    else:
        if args.lines < 0:
            raise ValueError("expected a nonnegative line count")
        return subprocess.call(["tail", "-n", str(args.lines), str(path / "output")])
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main(sys.argv[1:]))
    except (ValueError, OSError, re.error) as e:
        sys.exit(f"sulion job: {e}")
