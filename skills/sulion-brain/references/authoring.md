# Authoring Brain records

Both `create` and `revise` take `--kind`, `--title`, and `--body`. Common kinds
include `decision`, `guidance`, `lesson`, `procedure`, and `hypothesis`.
Authority can be `observation` for direct evidence, `inference` for a derived
conclusion, `user` for a user instruction, or `project` for established project
guidance. Use `--repo` or `--collection` to scope the record. Check the
existing scope and fields with `sulion brain --json get MEMORY_UUID` before
revising, and supply the applicable authority and scope explicitly.

Use `--evidence-json` with an array of objects containing a `role` and a
`source`. For example, a turn establishing a correction has this shape.
Substitute the actual agent-session UUID and turn ID from retrieval.

```json
[{"role":"correction","source":{"kind":"turn","session_uuid":"00000000-0000-0000-0000-000000000000","turn_id":1}}]
```

For a plan audit event, use `kind: plan_event` with `plan_id` and `event_id` in
the source. Use `verification` for evidence of a check and `contradiction`
for evidence against a claim. For revisions, include `--reason` when the
change needs explanation. Read back the new revision and its evidence.
