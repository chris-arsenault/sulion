---
name: sulion-ci
description: Find GitHub Actions runs for a specific checkout revision and read failed job logs through Sulion CI.
---

# Sulion CI

Run `sulion ci REVISION` from the target checkout, or omit the revision for
`HEAD`. Inspect the returned commit and run URLs. Failed runs include jobs
automatically. Use `sulion ci REVISION --jobs` to list jobs for other runs and
`sulion ci REVISION --log JOB_ID` to read a specific job's log.

Use the log and failing step to diagnose a failure. An empty run list means
the query returned no runs for that commit. When tracking a fix, inspect the
replacement commit's run and report its actual outcome.

The command reads Actions through `with-cred` in the managed environment.
If the broker or GitHub denies the read, report the exact error and which
revision or job remains unverified.
