---
name: sulion-jobs
description: Run a workspace command that needs readiness, output-match, or exit events and monitor it with Sulion job subscriptions.
---

# Sulion workspace jobs

Use `sulion job --help`. Start `sulion job run NAME --ready REGEX --match REGEX
-- COMMAND ...` in the harness's background command tool. Use a fresh name
for each run and omit selectors you do not need. A readiness pattern should
match an observable signal from the process. Buffered output delays signals.

Use `sulion job wait NAME ready` or `sulion job wait NAME exit` for a single
event. Start the wait in the background when the harness can notify on
completion. Use `sulion job wait NAME match --after SEQUENCE` for the next
match after a processed event, or `sulion job events NAME --after SEQUENCE
--follow` to receive subsequent events through exit. Each subscriber has its
own cursor.

Use `sulion job tail NAME` for recent output and `sulion job events NAME` for
the event history. Check the exit event for the actual command outcome.
