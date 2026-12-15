---
name: sulion-retrieve
description: Find original evidence from past Sulion sessions, such as a user instruction, an earlier tool result, a plan change, or work on a file.
---

# Sulion history retrieval

Run `sulion-retrieve help` to see available queries. Search is repository-scoped
by default. Use `--repo` for another known repository, or `--scope session
--session UUID` for one agent conversation.

```sh
sulion-retrieve sessions 'security breaches' --scope all
sulion-retrieve search 'words the user used' --include user --mode lexical --limit 8
sulion-retrieve search 'how the handoff was decided' --limit 8
```

For questions about which conversations covered a topic, use `sessions 'topic'`.
Use a short subject query. Follow `next_offset` with `--offset N` for more sessions.
Each match groups the relevant one-based turn ranges and lists their real
`turn_ids` in order. Open those IDs with `turn` before drawing conclusions.
Topic descriptions are navigation aids. Check warnings for incomplete coverage
and search transcript text for live or unindexed conversations.

Select `--include user` explicitly for user instructions. Use `--include
user-only` to limit results to transcript user text and exclude plan hits.
Use `--include tools` for tool operations, and `--include-low-value` when shell,
editor, or file-read mechanics are the evidence. Use `file-history PATH` for
turns that touched a repository-relative path.

Open promising hits with `turn SESSION_UUID TURN_ID` and, when necessary,
`operation SESSION_UUID TURN_ID ORDINAL` for the full retained tool record.
For plan hits use `plan PLAN_UUID --history` and open the linked source turns.
Read the underlying evidence before reporting what the user decided or what a
command returned.

Use `facets` to check indexed scope and `index-status` to check semantic lag.
Try lexical search when embeddings lag. Archived turns still have digests.
When exact operation output requires restoring an archived session, use the
authorized, session-specific `sulion archive restore --session SESSION_UUID`
path. Use retrieval for transcript history across the harnesses.
