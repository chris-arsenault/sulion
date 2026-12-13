---
name: sulion-dataset
description: Read or edit typed requirements, catalogs, and design inventories stored as .dataset.json files using the Sulion CLI or Plan MCP.
---

# Sulion datasets

Run `sulion dataset list` from the checkout, or pass `-C CHECKOUT` before the
subcommand. Paths are relative to the checkout. Use `schema PATH` for keys,
types, and choices. Use `read PATH` with `--where FIELD=VALUE`, `--missing FIELD`,
and `--column FIELD` to inspect a focused selection. Use `sulion dataset help
COMMAND` for syntax and options.

On `set`, supply the full row key and the fields being changed. A bare field
name clears it. `field=` stores an empty string for string fields. Quote
values containing spaces. Repeat `--row` for atomic edits across multiple
rows. For edits based on a prior read, save `read --json` output and pass it
to `set --if-unchanged`. On a revision mismatch, reread the rows.

For CSV or JSONL transfers use `import` to merge by key and `export` for the
selected rows. Check the selection and diff after writes. The `.dataset.json`
file is a working-copy artifact handled through ordinary Git review.

With Plan MCP, choose the repo or workspace and checkout-relative path.
`list_data_sets` discovers files, `read_data_set` returns schema and row
revisions, and `fill_data_set_items` applies keyed updates. Omitted fields
keep their values. Explicit null clears a field. Use `expected` with the row
keys and revisions to guard an edit based on a read.
