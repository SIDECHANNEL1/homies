# Homies turn reconciliation — specification set (RECONSTRUCTED)

Status: **reconstructed, not original.**

This directory reconstructs the specification set produced by the Q1 research task
`tsk_c28433f90c914f12977f898d` ("Homies turn reconciliation state machine + birkin proof
obligations"). That task's deliverables lived only inside its (now deleted) worktree, never
reached git, and were never returned as file contents. What is here was rebuilt from the Q1
result summary, the lane audit log, and a small number of code anchors re-read at the analyzed
revision.

- Analyzed revision: `dce1e82` (stack tip #28; enclosing #21/#25/#26/#27, #22 = `563ba17`).
- Original files, per the Q1 summary: `README.md`, `spec/01-state-machine.md`,
  `spec/02-birkin-obligations.md`, `spec/03-test-design.md`, `spec/04-gaps.md`,
  `spec/evidence/provenance.md`.
- Nothing here is a copy of the original text. Section structure follows the original file
  list; the content is whatever survived in the summary plus what could be re-derived from
  code without re-running the analysis.
- Anything that did not survive is marked `[LOST]` rather than filled in. In particular the
  identifiers G1 and G3–G12 survived as names only; their definitions did not.

| File | Contents |
| --- | --- |
| `spec/01-state-machine.md` | Turn / intent / row machines, transition catalogue, invariant namespaces |
| `spec/02-birkin-obligations.md` | Obligation namespaces, receipt binding, discharge order, ceilings |
| `spec/03-test-design.md` | Property layer, simulation layer, interleaving catalogue |
| `spec/04-gaps.md` | G1–G12, with G2 and the SAF.A11 gap detailed |
| `spec/evidence/provenance.md` | What survived, what died, and the exact anchors |

## The three findings, as recorded by Q1

1. The reconciler is **three machines — turn, intent, row — joined by an async job that takes
   three locks around two awaits.** Most defect classes are disagreements between the three
   machines, not bugs inside any one. Two invariants that were expected to be missing turned
   out to be explicitly designed: **T14** (submit timeout is lookup-only — it is the only path
   that does not re-send) and **T11** (a slow reconcile refuses to overwrite a chat that moved
   on).

2. **The epoch is the real clock, and the cursor reset breaks idempotence.** `last_event_seq`
   deduplicates only when it is greater than zero, and an epoch change sets it to the
   snapshot's seq or to zero. After a rotation with no snapshot seq, replay re-applies
   already-sealed completions. Row collapse then depends on a durable row id that legacy
   gateways do not send, and the content-hash fallback re-reads chat state at apply time. That
   is **G2**, and it makes **SAF.R8a** — the obligation everything else leans on — currently
   unprovable.

3. **One invariant genuinely cannot be guaranteed, and it was not softened.** `SAF.A11`:
   `finish_turn` clears `active_admission_id` only when the receipt names the same admission or
   none, so a terminal receipt naming a different admission leaves the field set. From then on
   `seal_on_idle_row` refuses forever and every projector reports Running. There is no TTL and
   no clearing path. Recorded as **NEG.A11 / NEG.L4** — a theorem with a witness state — not as
   a caveat.

## Scope

No homies source was modified by this reconstruction, G1 and G2 were not fixed, and no birkin
receipts were produced.
