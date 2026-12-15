#!/usr/bin/env python3
"""Fixture stand-in for ~/.local/bin/claude driving the real shared BrainMcp endpoint,
including daily leads, 14-day historical backfill slices, and reviewed checkpoints."""
import json
import os
import pathlib
import sys
import urllib.request


def mcp_call(url: str, req_id: int, method: str, params=None):
    payload = {"jsonrpc": "2.0", "id": req_id, "method": method}
    if params is not None:
        payload["params"] = params
    req = urllib.request.Request(
        url,
        data=json.dumps(payload).encode("utf-8"),
        headers={
            "Content-Type": "application/json",
            "Accept": "application/json, text/event-stream",
            "MCP-Protocol-Version": "2025-11-25",
        },
        method="POST",
    )
    with urllib.request.urlopen(req, timeout=15) as resp:
        return json.loads(resp.read().decode("utf-8"))


def main():
    home = pathlib.Path(os.environ["HOME"])
    args = sys.argv[1:]

    if "auth" in args and "status" in args:
        subscribed = (home / "fixture-subscribed").exists()
        print(
            json.dumps(
                {
                    "loggedIn": subscribed,
                    "authMethod": "claude.ai" if subscribed else None,
                    "apiProvider": "firstParty" if subscribed else None,
                    "subscriptionType": "max" if subscribed else "free",
                }
            )
        )
        return 0

    assert args.count("--model") == 1 and args[args.index("--model") + 1] == "sonnet"
    assert "--no-session-persistence" not in args, "reflection must persist observable session"
    assert "--session-id" in args, "reflection must pass pre-registered --session-id"
    session_id = args[args.index("--session-id") + 1]
    assert "--mcp-config" in args, "reflection must pass --mcp-config"
    brief = args[args.index("-p") + 1]
    mcp_cfg = json.loads(pathlib.Path(args[args.index("--mcp-config") + 1]).read_text())
    url = mcp_cfg["mcpServers"]["brain"]["url"]

    calls_file = home / "fixture-calls"
    calls = int(calls_file.read_text()) if calls_file.exists() else 0
    calls_file.write_text(str(calls + 1))
    (home / "last-session-id").write_text(session_id)
    (home / "last-brief").write_text(brief)

    init = mcp_call(
        url,
        1,
        "initialize",
        {
            "protocolVersion": "2025-11-25",
            "capabilities": {},
            "clientInfo": {"name": "fixture-claude", "version": "1"},
        },
    )
    assert "tools" in init["result"]["capabilities"], init

    # Part 1: daily window leads
    leads_resp = mcp_call(
        url,
        2,
        "tools/call",
        {"name": "list_activity_leads", "arguments": {"repository": "reflect-repo"}},
    )
    leads = leads_resp["result"]["structuredContent"]

    reviewed_turns = []
    reviewed_plans = []
    reviewed_deploys = []

    if leads["user_followups"]:
        turn = leads["user_followups"][0]
        opened = mcp_call(
            url,
            3,
            "tools/call",
            {
                "name": "open_turn",
                "arguments": {
                    "session_uuid": turn["session_uuid"],
                    "turn_id": turn["turn_id"],
                },
            },
        )["result"]["structuredContent"]
        block_locator = opened["parts"][0]["locator"]

        ep_evidence = [{"role": "correction", "source": block_locator, "note": "User correction"}]
        for pc in leads["plan_changes"]:
            ep_evidence.append(
                {
                    "role": "motivation",
                    "source": {
                        "kind": "plan_event",
                        "plan_id": pc["plan_id"],
                        "event_id": pc["event_id"],
                    },
                }
            )
            reviewed_plans.append({"plan_id": pc["plan_id"], "event_id": pc["event_id"]})
        for dep in leads["deployments"]:
            ep_evidence.append(
                {
                    "role": "verification",
                    "source": {"kind": "deployment", "deployment_id": dep["id"]},
                }
            )
            reviewed_deploys.append(dep["id"])

        ep = mcp_call(
            url,
            4,
            "tools/call",
            {
                "name": "upsert_episode",
                "arguments": {
                    "title": "Shared Brain tool correction",
                    "summary": "User corrected runner-selected batches to shared agent tools.",
                    "repository": "reflect-repo",
                    "state": "resolved",
                    "evidence": ep_evidence,
                },
            },
        )["result"]["structuredContent"]

        mem = mcp_call(
            url,
            5,
            "tools/call",
            {
                "name": "create_memory",
                "arguments": {
                    "kind": "lesson",
                    "title": "Agents explore through shared Brain tools",
                    "body": "Reflection agents must discover leads and open turns via shared Brain tools.",
                    "authority": "inference",
                    "confidence": 0.9,
                    "repository": "reflect-repo",
                    "applicability": ["brain-reflection"],
                    "evidence": [
                        {"role": "derivation", "source": {"kind": "episode", "episode_id": ep["id"]}},
                        {"role": "correction", "source": block_locator},
                    ],
                },
            },
        )["result"]["structuredContent"]

        mcp_call(
            url,
            6,
            "tools/call",
            {
                "name": "open_inquiry",
                "arguments": {
                    "question": "Should reflection also check cross-repo plan anchors?",
                    "priority": "high",
                    "repository": "reflect-repo",
                    "evidence": [
                        {
                            "role": "support",
                            "source": {
                                "kind": "memory",
                                "memory_id": mem["memory_id"],
                                "revision": mem["revision"],
                            },
                        }
                    ],
                },
            },
        )
        reviewed_turns.append(
            {"session_uuid": turn["session_uuid"], "turn_id": turn["turn_id"]}
        )

    # Part 2: check backfill status and process one 14-day slice if pending.
    bf = mcp_call(
        url,
        7,
        "tools/call",
        {"name": "get_backfill_status", "arguments": {}},
    )["result"]["structuredContent"]
    if not bf["complete"] and bf.get("next_slice_since") and bf.get("next_slice_until"):
        hist_leads = mcp_call(
            url,
            8,
            "tools/call",
            {
                "name": "list_activity_leads",
                "arguments": {
                    "repository": "reflect-repo",
                    "since": bf["next_slice_since"],
                    "until": bf["next_slice_until"],
                    "only_unreviewed": True,
                },
            },
        )["result"]["structuredContent"]
        for turn in hist_leads["user_followups"]:
            reviewed_turns.append(
                {"session_uuid": turn["session_uuid"], "turn_id": turn["turn_id"]}
            )
        mcp_call(
            url,
            9,
            "tools/call",
            {
                "name": "advance_backfill_cursor",
                "arguments": {"covered_through": bf["next_slice_since"]},
            },
        )

    if reviewed_turns or reviewed_plans or reviewed_deploys:
        mcp_call(
            url,
            10,
            "tools/call",
            {
                "name": "mark_reviewed",
                "arguments": {
                    "turns": reviewed_turns,
                    "plan_events": reviewed_plans,
                    "deployments": reviewed_deploys,
                },
            },
        )

    print("incidental final message ignored by Sulion")
    return 0


if __name__ == "__main__":
    sys.exit(main())
