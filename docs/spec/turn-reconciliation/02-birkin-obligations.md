# 02 — Birkin obligation set

[RECONSTRUCTED] Namespaces, the negative-obligation design, receipt binding and both ceilings
are from the Q1 summary. Individual obligation statements other than the named ones are
`[LOST]`.

## Shape

Obligations are grouped by namespace, and each namespace has a different strength:

| Namespace | Statement kind | Status |
| --- | --- | --- |
| `SAF.*` | safety — nothing bad happens | partly unprovable (SAF.R8a), one invariant unguaranteeable (SAF.A11) |
| `REF.*` | refinement — the model implies the guard predicate | bounded ceiling, see REF.X3 |
| `MERGE.*` | stack integrity — a receipt certifies a tree that will exist | bounded ceiling, see MERGE.M1 |
| `NEG.*` | negative obligations — the code *cannot* guarantee X | the honest half of the set |

## Negative obligations

This is the design choice worth defending: a gap is not written as a caveat, it is written as a
theorem that the property does not hold.

A gap becomes three artifacts with one shared id:

1. a Lean 4 counterexample theorem (`NEG.<id>`),
2. a Rust witness that drives the real code into the same state (`NEG.<id>` in the test layer),
3. the receipt that binds the two.

Birkin admits the judgment only when **the theorem, the witness and the receipt agree**. A
theorem without a witness is prose; a witness without a theorem is an anecdote; without the
receipt neither is evidence.

## Known members

### SAF.R8a — replay idempotence (currently unprovable)

Replay of the same event stream does not change the sealed state. Blocked by **G2**: the epoch
rotation path sets `last_event_seq` to `snap_seq.unwrap_or(0)`, and the dedup guard is
`last_event_seq > 0`. With no snapshot seq the cursor returns to zero, dedup is disabled, and
already-sealed completions are re-applied. Row collapse then depends on `assistant_row_id`,
which legacy gateways do not send, so the id itself is a function of chat state at apply time.

SAF.R8a is the obligation "everything else leans on": without idempotent replay, no downstream
safety statement about a replayed stream can be discharged.

### SAF.A11 / NEG.A11 / NEG.L4 — the unguaranteeable invariant

SAF.A11 states that a chat with no open turn has no lingering admission. The code cannot
guarantee it:

- `finish_turn` clears `active_admission_id` only when the receipt names the same admission or
  none (`turn_complete.rs:210`);
- a terminal receipt naming a *different* admission leaves the field set;
- `seal_on_idle_row` returns false unconditionally while the field is set
  (`turn_complete.rs:204`);
- there is no TTL and no clearing path anywhere else.

Consequence: `seal_on_idle_row` refuses forever and every projector reports Running. Recorded as
NEG.A11 (the theorem plus its witness state) and NEG.L4 (the row/projector consequence), not as
a softened caveat.

### Other names seen

`NEG.L4` is the only NEG id that survived. Remaining SAF/REF/NEG members — `[LOST]`.

## Ceilings

The set states its own limits, so a green run cannot be read as more than it is.

### REF.X3

Discharges the **pure guard predicate** — the decision function, given a state — and **never the
atomicity of the job**. The three machines are joined by an async job that takes three locks
around two awaits; refinement over the predicate says nothing about any interleaving across
those awaits. Any claim stronger than "the guard decides correctly on the state it is handed" is
outside REF.X3.

### MERGE.M1

#21–#28 are **two non-mergeable stacks that collide in six files**. A receipt minted on either
tip certifies a tree that **will never be merged**. So the obligation set is valid for a tip
(`dce1e82` here), not for the project's future head, and the two stacks must be reconciled
before any receipt is read as a statement about shipping code.

This is also why fixing G1 or G2 on one tip was declined: the fix would move with the
reconciliation, and a receipt for it would certify a tree that never exists.

## Discharge order

1. Predicate-level (`REF.*`) — cheapest, no concurrency.
2. Row/turn identity (`SAF.A*`) — needs the witness layer.
3. Replay (`SAF.R8a`) — needs G2 fixed first; until then it is stated, not discharged.
4. Negative obligations (`NEG.*`) — discharged by exhibiting the counterexample, not by proof
   of the positive.

Step 3 is why the set is honest about being incomplete rather than wrong.
