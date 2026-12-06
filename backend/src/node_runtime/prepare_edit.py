"""Prepare native editor arguments from a versioned source read."""

import argparse
import hashlib
import json
from pathlib import Path
import sys


def indentation(line):
    return line[: len(line) - len(line.lstrip(" \t"))]


def occurrences(lines, pattern):
    return [
        i
        for i in range(len(lines) - len(pattern) + 1)
        if lines[i : i + len(pattern)] == pattern
    ]


def resolve(lines, current_snapshot, snapshot, edit):
    old = edit["old"].splitlines()
    new = edit["new"].splitlines()
    start = edit["start"] - 1
    if not old or start < 0:
        raise ValueError("each hunk needs a positive start line and nonempty old text")
    if current_snapshot == snapshot:
        if lines[start : start + len(old)] != old:
            raise ValueError(f"read context differs at line {start + 1}")
        return start, len(old), new
    # Ignore indentation and trailing whitespace only. Keep interior text exact.
    matches = occurrences(
        [s.strip(" \t") for s in lines], [s.strip(" \t") for s in old]
    )
    if len(matches) != 1:
        candidates = [(i + 1, lines[i]) for i in matches[:8]]
        raise ValueError(
            f"target moved or is ambiguous; reread lines {candidates or [start + 1]}"
        )
    start = matches[0]
    paired = [(a, b) for a, b in zip(old, lines[start : start + len(old)]) if a.strip()]
    if not paired:
        raise ValueError("cannot relocate a whitespace-only target")
    previous = min((indentation(a) for a, _ in paired), key=len)
    present = min((indentation(b) for _, b in paired), key=len)
    if any(
        not a.startswith(previous)
        or not b.startswith(present)
        or indentation(a)[len(previous) :] != indentation(b)[len(present) :]
        for a, b in paired
    ):
        raise ValueError(f"relative indentation changed; reread line {start + 1}")
    if previous != present:
        if any(line.strip() and not line.startswith(previous) for line in new):
            raise ValueError("replacement indentation needs a fresh read")
        new = [present + line[len(previous) :] if line.strip() else "" for line in new]
    return start, len(old), new


def prepare_file(path, snapshot, edits):
    path = path.resolve(strict=True)
    if any(c in str(path) for c in "\r\n"):
        raise ValueError("native patch paths must fit on one line")
    if not isinstance(edits, list) or not edits:
        raise ValueError("provide a JSON array of replacement hunks")
    if len(snapshot) != 64 or any(c not in "0123456789abcdef" for c in snapshot):
        raise ValueError("expected the SHA-256 snapshot from a source read")
    raw = path.read_bytes()
    current = hashlib.sha256(raw).hexdigest()
    lines = raw.decode().splitlines()
    hunks = sorted(
        (resolve(lines, current, snapshot, e) for e in edits), key=lambda h: h[0]
    )
    if any(b[0] < a[0] + a[1] for a, b in zip(hunks, hunks[1:])):
        raise ValueError("overlapping hunks; combine the replacements")
    patch = [f"*** Update File: {path}"]
    replacements = []
    cursor = 0
    for i, (start, length, new) in enumerate(hunks):
        end = start + length
        left, right = start, end
        next_start = hunks[i + 1][0] if i + 1 < len(hunks) else len(lines)
        while len(occurrences(lines, lines[left:right])) != 1:
            if left > cursor:
                left -= 1
            elif right < next_start:
                right += 1
            else:
                raise ValueError(
                    f"native edit context is ambiguous at line {start + 1}"
                )
        # Replacing lines with nothing needs at least one anchor line so string
        # replacement deletes the line break too instead of leaving a blank line.
        if not new and left == start and right == end:
            if left > cursor:
                left -= 1
            elif right < next_start:
                right += 1
        before, after = lines[left:start], lines[end:right]
        patch.extend(
            [
                "@@",
                *(" " + s for s in before),
                *("-" + s for s in lines[start:end]),
                *("+" + s for s in new),
                *(" " + s for s in after),
            ]
        )
        old_string = "\n".join(lines[left:right])
        new_string = "\n".join(before + new + after)
        if not new and not before and not after and raw.endswith(b"\n"):
            old_string += "\n"
        replacements.append(
            {
                "old_string": old_string,
                "new_string": new_string,
            }
        )
        cursor = right
    return {
        "path": str(path),
        "snapshot": current,
        "replacements": replacements,
    }, "\n".join(patch)


def native_patch(sections):
    return (
        "\n".join(["*** Begin Patch", *sections, "*** End Patch"]) if sections else None
    )


def prepare_report(report, action=None):
    root = Path(report["root"]["path"]).resolve(strict=True)
    proposal = report.get("report", report)
    if isinstance(proposal, list):
        if action is None or not 1 <= action <= len(proposal):
            raise ValueError(
                "select one code action with --action NUMBER (starting at 1)"
            )
        proposal = proposal[action - 1]
    elif action is not None:
        raise ValueError("--action requires a code action list")
    native = proposal.get("native", {})
    if "files" not in native:
        raise ValueError(
            native.get("unavailable", "no native text edits in this proposal")
        )
    prepared = []
    sections = []
    for file in native["files"]:
        path = (root / file["path"]).resolve(strict=True)
        if not path.is_relative_to(root):
            raise ValueError("edit target leaves the workspace")
        if file["hunks"]:
            details, section = prepare_file(path, file["snapshot"], file["hunks"])
            prepared.append(details)
            sections.append(section)
    return {"files": prepared, "patch": native_patch(sections)}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(prog="sulion-code prepare", description=__doc__)
    parser.add_argument("path", type=Path)
    parser.add_argument("snapshot", nargs="?")
    parser.add_argument(
        "hunks", nargs="?", help="JSON array of {start,old,new}, or - to read stdin"
    )
    parser.add_argument("--action", type=int, help="select one numbered code action")
    args = parser.parse_args()
    try:
        if str(args.path) == "-" and args.snapshot is None and args.hunks is None:
            result = prepare_report(json.load(sys.stdin), args.action)
        elif args.snapshot and args.hunks and args.action is None:
            result, section = prepare_file(
                args.path,
                args.snapshot,
                json.load(sys.stdin) if args.hunks == "-" else json.loads(args.hunks),
            )
            result["patch"] = native_patch([section])
        else:
            parser.error("expected PATH SNAPSHOT HUNKS or - [--action NUMBER]")
        print(json.dumps(result, ensure_ascii=False))
    except (OSError, ValueError, KeyError, TypeError, AttributeError) as e:
        parser.exit(1, f"sulion-code prepare: {e}\n")
