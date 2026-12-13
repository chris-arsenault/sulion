---
name: sulion-artifact
description: Inspect local JSON, JSONL, SQLite, or archive artifacts with Sulion, or place a supplied file in the intended checkout for further work.
---

# Sulion workspace artifacts

Use `sulion artifact --help` for selectors. Start with the smallest selection
that can answer the question. Follow `next_offset` with `--offset` for more
results.

```sh
sulion artifact results.json --pointer /tests --limit 10
sulion artifact build.zip
sulion artifact build.zip --member results.json --pointer /tests --limit 10
sulion artifact project.sqlite --table runs --schema
sulion artifact project.sqlite --table runs --where status=failed --limit 10
```

A JSON Pointer selects a value or applies per record for JSONL. An archive
read lists members or streams the selected member without extracting it.
SQLite reads open the file read-only. Omit `--table` to discover table names.

To install a supplied local file, use `sulion upload [-C CHECKOUT] SOURCE
DESTINATION`. The destination is checkout-relative and the tool atomically
replaces an existing file there. Check the destination before running it.
