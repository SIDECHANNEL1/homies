# 04 — Gaps

[RECONSTRUCTED] G1–G12 survived as identifiers only, except G2 and the SAF.A11 gap, which the
Q1 summary described in enough detail to restate. The ranking is preserved in outline (G1, G2
lead); the specific ranks of G3–G12 are `[LOST]` and are shown unranked rather than guessed.

Every entry states which lines decide it. Where the deciding lines were re-read for this
reconstruction, the anchor is given at revision `dce1e82`.

## G2 — cursor reset disables replay dedup (rank: critical)

**What breaks.** Idempotent replay, and with it SAF.R8a.

**Mechanism.**

1. `last_event_seq` deduplicates only while it is positive:
   `if chat.last_event_seq > 0 && s <= chat.last_event_seq { continue; }`
   (`crates/homies-core/src/turn_reconcile.rs:122`).
2. An epoch change **assigns** the cursor rather than clamping it:
   `if epoch_changed { chat.last_event_seq = snap_seq.unwrap_or(0); }`
   (`crates/homies-core/src/engine_turn_reconcile.rs:291`).
3. When the rotation's snapshot carries no seq, the cursor becomes 0, and (1) stops
   deduplicating. Replay re-applies completions that were already sealed.
4. Re-apply is only safe if the row identity is durable. It is, when the gateway sends
   `assistant_row_id`. Legacy gateways do not:
   - `(None, Some(row)) => (row_message_id(row), row)` — durable;
   - `(None, None)` / unconfirmed → the id is derived from
     `content_hash(chat, &final_text)` / `turn_key(chat, receipt, &final_text)`
     (`crates/homies-core/src/turn_complete.rs:239`), i.e. **a function of chat state at apply
     time**.
5. Two applies of the same completion at different chat states therefore yield different ids,
   and the seq collision that would have absorbed the duplicate is no longer deduplicated.

**Why it is not merely annoying.** SAF.R8a is the obligation every other safety statement about
a replayed stream leans on. While G2 stands, SAF.R8a is unprovable — stated, not discharged.

**Not fixed here,** deliberately: see MERGE.M1.

## SAF.A11 — admission survives a mismatched terminal receipt (rank: critical, unguaranteeable)

This is recorded as **NEG.A11** (theorem + witness state) and **NEG.L4** (the projection
consequence), not as a caveat.

**Mechanism.**

1. `finish_turn` clears the admission only conditionally (`turn_complete.rs:210`):
   `if receipt.admission_id.is_none() || chat.active_admission_id.as_deref() == receipt.admission_id.as_deref() { chat.active_admission_id = None; }`
2. A terminal receipt naming a *different* admission takes neither branch: the field stays set,
   but `chat.running` is already false.
3. `seal_on_idle_row` refuses unconditionally while the field is set (`turn_complete.rs:204`),
   and `just_began` is irrelevant because the early return comes first.
4. There is no TTL and no clearing path. Every projector reports Running, forever.

**Witness.** Seal with receipt admission `adm-B` while `active_admission_id == adm-A`; assert
the field is still `adm-A`; assert `seal_on_idle_row` returns false on every subsequent idle row.

## G1 — `[LOST]`

Named as a gap that must not be fixed before the stack reconciliation, and paired with G2 in
Q1's "not done, deliberately" note: the stack's own PR bodies say the branches need
reconciliation first, and fixing either gap before that just moves the fix.

## G3–G12 — `[LOST]`

The identifiers survived; their statements, deciding lines and ranks did not. They are not
restated here. Recovering them requires re-deriving the analysis against `dce1e82`, which this
task deliberately did not do (it was scoped to persistence, not to re-analysis).

Note the count check: the original file claimed G1–G12, i.e. twelve entries, of which G2 and the
SAF.A11 gap are recoverable and ten references are not.

## How these gaps are supposed to be represented

As negative obligations: a Lean counterexample theorem plus a Rust witness under the same id
(`NEG.*`), admitted by birkin only when theorem, witness and receipt agree. See
`02-birkin-obligations.md`.

## Ordering constraint

Both critical gaps sit behind MERGE.M1. A fix landed on either tip produces a receipt for a tree
that will never merge, so reconciliation of the two stacks precedes any fix.
