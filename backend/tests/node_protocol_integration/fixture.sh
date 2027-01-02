#!/bin/bash
set -eu
root=$(dirname "$0")
# Must run inside an isolated plan worktree, never directly in canonical checkout.
[[ "$PWD" != "$root/game" ]]
branch=$(git rev-parse --abbrev-ref HEAD)
[[ "$branch" == sulion/plan/* ]]

printf '%s\n' "$PWD" > "$root/worker-$SULION_PTY_ID.pwd"
printf '%s\n' "$*" > "$root/worker-$SULION_PTY_ID.args"
"$root/sulion" plan --json current > "$root/worker-$SULION_PTY_ID.node.json"

if [[ "$1" == --print ]]; then
    [[ "$*" == *"--session-id $SULION_PTY_ID"* ]]
    python3 - <<'PY'
import json, os, socket
s = socket.socket(socket.AF_UNIX)
s.connect(os.environ["SULION_CORRELATE_SOCK"])
pty = os.environ["SULION_PTY_ID"]
s.sendall(json.dumps(dict(pty_id=pty, session_uuid=pty, agent="claude-code")).encode() + b"\n")
assert s.recv(10) == b"ok\n"
PY
else
    [[ "$*" == *"exec"* ]]
    exec 4>>"$root/sessions/rollout-2026-12-16T01-53-43-$SULION_PTY_ID.jsonl"
    printf '{"kind":"response_item"}\n' >&4
fi

if [[ "$*" == *"MODE_COMMIT_CLEAN"* ]]; then
    printf 'shipped from worker\n' > feature.txt
    git add feature.txt
    git -c user.name="Worker" -c user.email="worker@test" commit -m "feat: add feature" >/dev/null
    "$root/sulion" plan evidence "Committed feature.txt on isolated worktree" --ref "feature.txt" >/dev/null
elif [[ "$*" == *"MODE_COMMIT_CONFLICT"* ]]; then
    printf 'worker-side conflict\n' > shared.txt
    git add shared.txt
    git -c user.name="Worker" -c user.email="worker@test" commit -m "worker: conflict edit" >/dev/null
elif [[ "$*" == *"MODE_COMMIT_CANCEL"* ]]; then
    printf 'discarded work\n' > canceled.txt
    git add canceled.txt
    git -c user.name="Worker" -c user.email="worker@test" commit -m "wip: will cancel" >/dev/null
elif [[ "$*" == *"MODE_SLEEP"* ]]; then
    exec sleep 30
fi
