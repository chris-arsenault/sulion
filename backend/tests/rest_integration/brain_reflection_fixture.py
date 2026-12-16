#!/usr/bin/env python3
"""Drive the real CLI through the test PTY, using only fixture data."""
import json
import os
from pathlib import Path
import subprocess
import sys
import time

root = Path(__file__).parent
args = sys.argv
assert "--mcp-config" not in args and "--print" in args
assert args[args.index("--model") + 1] == "sonnet"
session = args[args.index("--session-id") + 1]
assert os.environ["SULION_PTY_ID"] == session
(root / "last-session-id").write_text(session)
(root / "last-brief").write_text(args[-1])
# Make sure the controller can still serve another request while this runs.
for _ in range(500):
    if (root / "probe-complete").exists():
        break
    time.sleep(0.02)
else:
    raise AssertionError("loopback blocked during reflection")


def brain(*command, personal=True):
    scope = ["--tenant", "personal"] if personal else []
    return json.loads(subprocess.check_output(
        [root / "sulion", "brain", "--json", *scope, *command]
    ))


assert not brain("leads", personal=False)["user_followups"]
leads = brain("leads", "--repo", "reflect-repo")
turns, plans, deployments = [], [], []
if leads["user_followups"]:
    turn = leads["user_followups"][0]
    opened = brain("activity", "open", turn["session_uuid"], str(turn["turn_id"]))
    locator = opened["parts"][0]["locator"]
    evidence = [{"role": "correction", "source": locator}]
    for plan in leads["plan_changes"]:
        key = {k: plan[k] for k in ("plan_id", "event_id")}
        evidence.append({"role": "motivation", "source": {"kind": "plan_event", **key}})
        plans.append(key)
    for deployment in leads["deployments"]:
        deployments.append(deployment["id"])
        evidence.append({"role": "verification", "source": {"kind": "deployment", "deployment_id": deployment["id"]}})
    episode = brain("episode", "create", "--repo", "reflect-repo", "--title", "Correction",
                    "--summary", "Use shared tools", "--evidence-json", json.dumps(evidence))
    memory = brain("create", "--kind", "lesson", "--title", "Shared tools", "--body",
                   "Agents investigate leads through shared tools.", "--authority", "inference",
                   "--repo", "reflect-repo", "--evidence-json", json.dumps([
                       {"role": "derivation", "source": {"kind": "episode", "episode_id": episode["id"]}},
                       {"role": "correction", "source": locator}]))
    brain("inquiry", "open", "--repo", "reflect-repo", "--question", "Check plan anchors?",
          "--evidence-json", json.dumps([{"role": "support", "source": {"kind": "memory",
          "memory_id": memory["memory_id"], "revision": memory["revision"]}}]))
    turns.append({k: turn[k] for k in ("session_uuid", "turn_id")})
bf = brain("backfill-status")
if not bf["complete"] and bf.get("next_slice_since"):
    historical = brain("leads", "--repo", "reflect-repo", "--since", bf["next_slice_since"],
                       "--until", bf["next_slice_until"])
    for turn in historical["user_followups"]:
        turns.append({k: turn[k] for k in ("session_uuid", "turn_id")})
    brain("advance-backfill", bf["next_slice_since"])
if turns or plans or deployments:
    brain("mark-reviewed", json.dumps(dict(turns=turns, plan_events=plans, deployments=deployments)))
