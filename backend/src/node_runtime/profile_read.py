"""Rank recorded call stacks by time or sample count."""

import argparse
from collections import Counter
import json
from pathlib import Path
import re


def v8(data):
    nodes = {n["id"]: n for n in data["nodes"]}
    parents = {
        child: n["id"] for n in nodes.values() for child in n.get("children", [])
    }
    samples = data.get("samples")
    deltas = data.get("timeDeltas")
    if deltas is not None and (samples is None or len(samples) != len(deltas)):
        raise ValueError("sample and timeDelta counts differ")
    counts = Counter()
    if samples is None:
        counts.update({n["id"]: n.get("hitCount", 0) for n in nodes.values()})
    else:
        for i, node in enumerate(samples):
            counts[node] += deltas[i] if deltas is not None else 1

    def frame(node):
        f = nodes[node]["callFrame"]
        return {
            "name": f.get("functionName") or "(anonymous)",
            "source": f.get("url") or None,
            "line": f["lineNumber"] + 1 if f.get("lineNumber", -1) >= 0 else None,
        }

    ranked = []
    for node, weight in counts.most_common():
        if not weight:
            continue
        path, visited = [], set()
        while node is not None:
            if node in visited:
                raise ValueError("cycle in sampled call tree")
            visited.add(node)
            path.append(frame(node))
            node = parents.get(node)
        ranked.append({"weight": weight, "stack": path[::-1]})
    return ("microseconds" if deltas is not None else "samples"), ranked


def mac_sample(source):
    graph = source.partition("Call graph:")[2]
    if not graph:
        raise ValueError("expected a V8 CPU profile or a macOS sample call graph")
    stack, rows = [], []
    for line in graph.splitlines():
        match = re.match(r"^([\s+!:|]+)(\d+)\s+(.+?)\s*$", line)
        if not match:
            if rows and line.strip() and not line[0].isspace():
                break
            continue
        prefix, count, name = match.groups()
        depth = len(prefix.expandtabs())
        while stack and stack[-1][0] >= depth:
            stack.pop()
        row = {"weight": int(count), "stack": [s[1] for s in stack] + [name]}
        if stack:
            stack[-1][2]["weight"] -= int(count)
        stack.append((depth, name, row))
        rows.append(row)
    if not rows:
        raise ValueError("no sampled stacks in call graph")
    return "samples", sorted(
        (r for r in rows if r["weight"] > 0), key=lambda r: r["weight"], reverse=True
    )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(prog="sulion profile", description=__doc__)
    parser.add_argument("path", type=Path)
    parser.add_argument("--limit", type=int, default=15)
    args = parser.parse_args()
    try:
        if args.limit < 1:
            raise ValueError("limit must be positive")
        text = args.path.read_text()
        unit, rows = (
            v8(json.loads(text)) if text.lstrip().startswith("{") else mac_sample(text)
        )
        print(
            json.dumps(
                {
                    "path": str(args.path),
                    "unit": unit,
                    "total": sum(r["weight"] for r in rows),
                    "stacks": rows[: args.limit],
                    "truncated": len(rows) > args.limit,
                },
                indent=2,
            )
        )
    except (OSError, ValueError, KeyError, TypeError) as e:
        parser.exit(1, f"sulion profile: {e}\n")
