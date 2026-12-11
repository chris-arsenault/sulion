# ADR 0035: Revisioned Brain knowledge with durable evidence locators

## Status

Accepted, 2026-12-10.

## Context

The control plane owns durable authored state. The ingester supplies a canonical
event model for all four harnesses and derives timeline turns and operations.
Reprojection can replace derived rows. Transcript retention removes exact
blocks after verified export while keeping turn digests, as described in
[ADR 0003](0003-tiered-transcript-retention.md).

## Decision

Store Brain identities and immutable knowledge revisions in the control
database. A revision records knowledge type, authority, confidence,
applicability, validity, and the accountable writer separately. Updating the
current revision requires the expected head, and the revision, evidence links,
and semantic relationships commit together. Semantic relationships reference
exact revisions with foreign keys. Applicability uses the stable ID on the
`repo_runtime_state` row or the existing collection ID. The registry retains the
repository ID on rename. Applicability is independent of API authentication.

Evidence links refer to retained turns, canonical transcript blocks, or plan
audit events. The sources can be deleted or rebuilt, so evidence retains their
locators separately. A canonical block link records its session UUID, byte
offset, block ordinal, and content fingerprint. A read resolves the locator
against Postgres and reports archived, missing, or changed evidence when the
exact block is unavailable. It can resolve the original block again after
replay. No transcript content is copied into the knowledge tables.

The authenticated control API owns manual writes and exact and lexical reads
under `/brain/v1/`, outside the public edge's `/api/*` forwarding rule.
The retrieval service uses its existing embedding client to derive vectors of
knowledge revisions. Brain vectors are separate from transcript vectors, whose
index state and backfill cursors are keyed to sessions. A vector belongs to one
revision and model. Search over current knowledge can only select the current
revision's vector. The archive dump includes authored knowledge and locators.
The retrieval service can regenerate the derived index for current revisions.

## Alternatives

- Cascading foreign keys to transcript blocks would erase evidence links when
  a session is purged. Retaining the source rows would defeat transcript
  retention. Keeping only the locator and fingerprint preserves provenance and
  allows the existing archive policy to apply.
- Storing knowledge as a transcript embedding source would require treating
  a synthesized claim as a child of one transcript session. Knowledge can
  derive from several sessions, a plan event, or direct authorship, so the
  index reuses the embedding client with separate revision keys.

## Consequences

Exact and lexical reads work without the embedding service. Semantic results
can lag until the next indexing pass. A purged source can support the existence
of a link, while examining its exact content requires the existing restore
path. Manual editing requires browser authentication. Retrieval's existing
machine token permits semantic reads and carries no Brain mutation authority.
