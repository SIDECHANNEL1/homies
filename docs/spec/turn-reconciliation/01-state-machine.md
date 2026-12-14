# 01 — The three machines

[RECONSTRUCTED] Structure and the named transitions come from the Q1 summary; unnamed
transitions are `[LOST]`.

The reconciler is not one state machine. It is three that share no single writer:

- **turn** — per `DirectChatRecord`: whether a reply is in flight and what has been sealed.
- **intent** — the submitted prompt as the engine tracks it (wire id / submission id /
  admission), independent of what the row store believes.
- **row** — the durable message rows: the user row that started the turn and the assistant row
  the turn produces.

They are joined by an async reconcile job. That job **takes three locks around two awaits**.
The awaits are the window in which the three machines disagree: a turn can be sealed by one
path while the row machine is mid-apply and the intent machine still holds a pending intent.
Most defect classes in this area are disagreements *between* the machines, not bugs inside any
one of them.

## M1 — turn machine

States: no open turn → open (running / streaming buffers / tool events) → sealed.

Terminal inputs it accepts:

| Input | Path |
| --- | --- |
| `message.complete` with a receipt | `apply_turn_complete` → `finish_turn(.., unconfirmed=false)` |
| terminal signal with no completion | `seal_open_turn` → `finish_turn(.., unconfirmed=true)` |
| an idle `session.list` row | `seal_on_idle_row` → `seal_open_turn` |

`seal_open_turn` does nothing and returns false when the chat has no open turn, so the same
terminal signal delivered twice changes nothing.

`seal_on_idle_row` refuses outright while an admission is non-terminal:

```rust
if chat.active_admission_id.is_some() { return false; }        // turn_complete.rs:204
let just_began = chat.running && (0..STALE_ROW_GRACE_SECS).contains(&(now - chat.updated_at));
!just_began && seal_open_turn(chat, None, now)
```

An idle row fetched right after turn start is left to the next sync; an idle row alone is never
enough while an admission is non-terminal.

### Named transitions

- **T11** — a slow reconcile refuses to overwrite a chat that moved on. Explicitly designed,
  not a gap.
- **T14** — submit timeout is lookup-only; it is the only path that does not re-send.
  Explicitly designed.
- T1–T10, T12–T13 and any later numbers — `[LOST]`.

### Why the turn machine alone is insufficient

`finish_turn` clears the admission conditionally:

```rust
if receipt.admission_id.is_none()
    || chat.active_admission_id.as_deref() == receipt.admission_id.as_deref()
{
    chat.active_admission_id = None;
}
```

A terminal receipt naming a *different* admission neither clears the field nor is rejected.
`chat.running` is already false by then, so the chat looks idle to a reader that ignores the
admission, and looks non-terminal to `seal_on_idle_row` forever. This is the SAF.A11 hole
(see `04-gaps.md`).

## M2 — intent machine

An intent exists from submission until the engine resolves it. The reconcile path resolves the
chat identity from the receipt's `submission_id`, falling back to the intent's `wire_id`:

```rust
.and_then(|r| r.submission_id.clone())
.or_else(|| active_intent.as_ref().map(|i| i.payload.wire_id.clone()));
```

The relevant failure mode is an intent that outlives its turn, or a turn whose receipt names an
admission the intent never saw. Transition names beyond T11/T14 — `[LOST]`.

## M3 — row machine

Two writes matter:

- **user row confirmation** — `confirm_user_row(chat, receipt)`, gated on the receipt naming the
  same admission.
- **assistant row collapse** — the turn's output is upserted under "the most durable id the
  event offers":

```rust
let (id, seq) = match (&receipt.message_id, receipt.assistant_row_id) {
    _ if unconfirmed => (live_id(content_hash(chat, &final_text)), next_seq(&chat.messages)),
    (Some(id), row)  => (id.clone(), row.unwrap_or_else(|| next_seq(&chat.messages))),
    (None, Some(row))=> (row_message_id(row), row),
    (None, None)     => (live_id(turn_key(chat, receipt, &final_text)), next_seq(&chat.messages)),
};
```

`assistant_row_id` is the durable identity. Legacy gateways do not send it, so the collapse
falls back to `content_hash(chat, &final_text)` / `turn_key(..)` — **functions of chat state at
apply time**. Two applies of the same completion at different chat states produce different ids,
and the same id at the same seq is only deduplicated by the `last_event_seq` guard (M-epoch
below). This is the second half of G2.

## Clock — epoch and cursor

Epoch, not wall time, is the real clock; `STALE_ROW_GRACE_SECS` is a grace window, not a clock.

```rust
if epoch_changed { chat.last_event_seq = snap_seq.unwrap_or(0); }   // engine_turn_reconcile.rs:291
```

and the replay loop deduplicates on a strictly positive cursor:

```rust
if chat.last_event_seq > 0 && s <= chat.last_event_seq { continue; }  // turn_reconcile.rs:122
chat.last_event_seq = chat.last_event_seq.max(s);
```

So the cursor reset is safe only when the snapshot carries a seq. A rotation with no snapshot
seq sets the cursor to zero, and zero disables deduplication entirely — replay re-applies
completions that were already sealed.

## Invariant namespaces

The names survived; the semantics of all but a few did not.

| Namespace | Meaning | Surviving members |
| --- | --- | --- |
| A1–A11 | admission / seal safety | **A11** (the unguaranteeable one) |
| B1–B7 | buffers, streaming text, tool events | `[LOST]` |
| C1–C3 | cursor, epoch, staleness | `[LOST]` — C-series is where the cursor reset belongs |
| R1–R8 | reconcile idempotence and replay | **R8a** (replay idempotence; unprovable while G2 stands) |

`SAF.*` names in `02-birkin-obligations.md` are the Lean-side obligation ids for these
invariants; `R8a` is the same statement as `SAF.R8a`.
