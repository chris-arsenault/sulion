"""Read a conflict region and prepare its exact text for the native editor."""

import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess


def regions(source, width):
    lines = source.splitlines()
    result = []
    state = None
    marker_re = re.compile(
        r"^(?:(?:<{%d}|\|{%d}|>{%d})(?: .*)?|={%d})$" % ((width,) * 4)
    )
    for n, line in enumerate(lines, 1):
        if not marker_re.fullmatch(line):
            continue
        mark = line[0]
        if mark == "<" and state is None:
            current = {"start": n, "ours": [], "base": None, "theirs": []}
            state = "ours"
        elif state is None:
            # Ignore stray divider lines (e.g. "=======") outside an open conflict.
            continue
        elif mark == "|" and state == "ours":
            current["ours"] = lines[current["start"] : n - 1]
            current["base"] = []
            base_start = n
            state = "base"
        elif mark == "=" and state in ("ours", "base"):
            start = current["start"] if state == "ours" else base_start
            current[state] = lines[start : n - 1]
            theirs_start = n
            state = "theirs"
        elif mark == ">" and state == "theirs":
            current["theirs"] = lines[theirs_start : n - 1]
            current.update(end=n, old="\n".join(lines[current["start"] - 1 : n]))
            result.append(current)
            state = None
        else:
            raise ValueError(f"unexpected conflict marker at line {n}")
    if state is not None:
        raise ValueError("unterminated conflict region")
    return result


def conflict_marker_width(path):
    checked = subprocess.run(
        ["git", "check-attr", "-z", "conflict-marker-size", "--", str(path)],
        capture_output=True,
    )
    if checked.returncode == 0:
        parts = checked.stdout.split(b"\0")
        if len(parts) >= 3 and parts[2].isdigit() and int(parts[2]) > 0:
            return int(parts[2])
    return 7


def main():
    parser = argparse.ArgumentParser(prog="sulion conflict", description=__doc__)
    parser.add_argument("path", type=Path, nargs="?")
    parser.add_argument("region", type=int, nargs="?")
    args = parser.parse_args()
    if not args.path:
        print(
            subprocess.check_output(
                ["git", "diff", "--name-only", "--diff-filter=U"], text=True
            ),
            end="",
        )
        return
    raw = args.path.read_bytes()
    matches = regions(raw.decode(), conflict_marker_width(args.path))
    selection = [
        {
            "number": n,
            "start": r["start"],
            "end": r["end"],
            "has_base": r["base"] is not None,
        }
        for n, r in enumerate(matches, 1)
    ]
    if args.region is not None:
        if not 1 <= args.region <= len(matches):
            raise ValueError(f"expected a region between 1 and {len(matches)}")
        selection = matches[args.region - 1]
    print(
        json.dumps(
            {
                "path": str(args.path),
                "snapshot": hashlib.sha256(raw).hexdigest(),
                "selection": selection,
            },
            indent=2,
        )
    )


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, subprocess.CalledProcessError) as e:
        raise SystemExit(f"sulion conflict: {e}")
