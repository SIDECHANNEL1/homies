# Provenance

[RECONSTRUCTED] This file records what actually exists at the time of reconstruction, so no
later reader mistakes this set for the original.

## Original task

- Task: `tsk_c28433f90c914f12977f898d` — "Homies turn reconciliation state machine + birkin proof
  obligations", class `research`, state `succeeded`.
- Session id on the record: `local-79ccb963db764b91e3cd7a25f0281701125a967bca02c1636a61147ab07e8ec9`.
- Recorded result: `changed_files: []`, `git_ref: null`,
  `verification: {"exit_code": 0, "files_changed": 0}`.

## Why the originals are unavailable

The task declared six deliverables, all inside its own worktree. None of them reached git, and
none of their contents were returned in the result summary — only filenames and the findings.
The worktree was gone before this follow-up started.

Evidence, all measured on 2026-12-14:

1. The lane worktree root held only two directories at the time of the check, neither of them
   Q1's.
2. `git worktree list` in the homies repo listed nine worktrees, none for Q1's task id.
3. No local branch exists for that task.
4. No session transcript file matching the session id exists under the agent or lane session
   stores.
5. `git log --all -- "spec/01-state-machine.md"` returns nothing: no revision of the homies repo
   ever contained the spec path.
6. A bounded scan of the homies object store (dangling blobs and the single dangling commit)
   found no blob containing a spec or obligation identifier. This was not an exhaustive scan of
   every container on the machine, but it covers the only repo the Q1 worker could have written
   to.

Conclusion: the original text is unrecoverable. What follows is a reconstruction, marked as such
in every file.

## What the reconstruction rests on

| Source | Use |
| --- | --- |
| Q1 result summary (4027 chars, from the lane gateway task record) | all findings, filenames, stack tips, gap ids, ceiling ids, harness notes |
| Lane audit log (`audit.ndjson`) | Q1 submit/claim/finish events, including `files: 0` at finish |
| Gateway task record | `changed_files`, `git_ref`, `verification` |

## Code anchors re-read for this reconstruction

Read at revision `dce1e82` (the analyzed tip), not at the worktree's own branch. These were read
read-only to make the reconstruction quote real symbols instead of paraphrasing the summary.

- `crates/homies-core/src/turn_complete.rs:204` — `seal_on_idle_row` early return on
  `active_admission_id`.
- `crates/homies-core/src/turn_complete.rs:210` — `finish_turn`, conditional clear of
  `active_admission_id`.
- `crates/homies-core/src/turn_complete.rs:239` — id/seq selection; `content_hash` /
  `turn_key` fallback when no durable row id.
- `crates/homies-core/src/turn_reconcile.rs:122` — dedup guard `last_event_seq > 0`.
- `crates/homies-core/src/engine_turn_reconcile.rs:291` — `last_event_seq = snap_seq.unwrap_or(0)`
  on epoch change.

## Stack context

- Tip analyzed: `#28` = `dce1e82`.
- Enclosing stack: `#21`, `#25`, `#26`, `#27`.
- Adjacent stack: `#22` = `563ba17`.
- Two non-mergeable stacks colliding in six files — the MERGE.M1 ceiling.

## What was not done

- No edits to homies source.
- No fix for G1 or G2.
- No birkin receipts.
- No test execution of any kind, by Q1 or by this reconstruction.

## Fidelity statement

Every claim in `01`–`04` that is not in the table above is either (a) restated from the Q1
summary, (b) read from the anchored lines at `dce1e82`, or (c) marked `[LOST]`. Nothing was
filled in to make a section look complete.
