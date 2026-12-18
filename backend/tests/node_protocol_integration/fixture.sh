#!/bin/bash
set -eu
root=$(dirname "$0")
[[ "$PWD" == "$root/game" ]]
[[ "$*" == *"single 'quoted' value"* ]]
[[ "$*" == *'Read $(touch injected)'* ]]
if [[ "$1" == --print ]]; then
    [[ "$*" == *"--model sonnet"* ]]
    [[ "$*" == *"--session-id $SULION_PTY_ID"* ]]
    python3 - <<'PY'
import json, os, socket
s = socket.socket(socket.AF_UNIX)
s.connect(os.environ["SULION_CORRELATE_SOCK"])
pty = os.environ["SULION_PTY_ID"]
s.sendall(json.dumps(dict(pty_id=pty,session_uuid=pty,agent="claude-code")).encode()+b"\n")
assert s.recv(10) == b"ok\n"
PY
    "$root/sulion" plan start "Backlog" --phase "Future" --all-pending
    "$root/sulion" plan status paused
    "$root/sulion" plan start "Fixture work" --phase "Check the game"
    "$root/sulion" plan phase assign 1 engine
    "$root/sulion" plan rollover --to Backlog --phases 1
    "$root/sulion" project velocity game > "$root/deferred.json"
    "$root/sulion" plan rollover --plan Backlog --to "Fixture work" --phases 2
    "$root/sulion" message send engine handoff
else
    [[ "$*" == *"exec --model gpt-6-astra"* ]]
    "$root/sulion" plan --json current > "$root/attached.json"
    exec 4>>"$root/sessions/rollout-2026-12-16T01-53-43-$SULION_PTY_ID.jsonl"
    exec sleep 20
fi
