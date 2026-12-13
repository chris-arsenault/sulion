---
name: sulion-brain
description: Recall or record durable engineering knowledge in Sulion Brain, including prior decisions, repository conventions, verified gotchas, and unresolved questions.
---

# Sulion Brain

Run `sulion brain help` before the first Brain command. If
`SULION_BRAIN_CONTEXT_FILE` is set and startup guidance was not already supplied,
read that file. Use `sulion brain recall 'topic'` for repository-scoped guidance
before nontrivial design or debugging that could depend on existing knowledge.
Add `--global` for shared guidance. Use `search` for filters such as kind,
authority, repository, or validity date.

Read promising matches with `sulion brain get MEMORY_UUID`. Use `history` for
changes and `related` for connected decisions or corrections. Check scope,
authority, and source evidence before applying a memory. To recover what was
actually said or done in a past turn, use `sulion-retrieve`.

When the task calls for recording a durable finding or correction, look for an
existing record before using `create` or `revise`. Give it the narrowest
applicable scope, accurate authority, and real evidence locators. Keep agent
proposals provisional. Reserve mandatory status for user-authorized guidance.
`revise` takes the current `--expected` revision and a full revision input.
Carry forward the applicable fields. If the revision changed, reread it before
making a new edit. For a concrete unresolved question, use `inquiry open` with
the evidence and what remains to verify. See [Authoring records](references/authoring.md)
for authority, scope, and evidence arguments.

Use `feedback MEMORY_UUID --verdict helpful|exception|misapplied|ignored|retrieval_miss`
when there is a concrete recall outcome. Include the recall event or revision
when known and explain the result briefly.
