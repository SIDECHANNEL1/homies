# 03 — Test design

[RECONSTRUCTED] The three layers, the interleaving catalogue idea and the harness notes below
are from the Q1 summary. Individual test names other than those quoted are `[LOST]`.

Nothing in this design was executed by Q1 or by this reconstruction: no `cargo test`, no birkin
run, no live gateway. Every behavioural statement elsewhere in this spec is a reading of the
code path, and this file is what would turn those readings into evidence.

## Layer 1 — property layer

Properties over a single machine in isolation, where the state can be constructed directly.
Targets are the decision functions, not the job.

Naming follows the module: `turn_complete::tests::prop_*` (turn machine), and the simulation
properties under `sim::tests::*`.

Invocation, exactly as recorded:

```
cargo test --locked -p homies-core --lib -- turn_complete::tests::prop_
cargo test --locked -p homies-core --lib -- sim::tests::
```

Two traps, both of which produce false green:

- **Multiple filters before `--` can be rejected before any test runs.** One filter per
  invocation.
- **A green exit from a run that selected zero tests proves nothing.** The test command must
  assert the count and the names in the output, not just the exit code.

## Layer 2 — simulation layer

The three machines driven together with a controllable clock and a controllable event stream.
This is where the disagreements between turn, intent and row are exercised — an invariant that
holds for each machine alone can still break at the join.

The simulation must be able to reproduce, at minimum:

- a completion replayed twice (G2 / SAF.R8a),
- an epoch rotation with a snapshot that carries no seq,
- a terminal receipt naming a different admission (SAF.A11 / NEG.A11),
- an idle row arriving immediately after turn start (the `STALE_ROW_GRACE_SECS` window).

## Layer 3 — interleaving catalogue

The job takes three locks around two awaits, so the catalogue is enumerated at the await
boundaries: for each pair (lock held across an await, signal delivered during the await),
whether the machine that observes it can seal, re-seal, or refuse.

The two designed guards are the reference points: T14 (submit timeout lookup-only, never
re-sends) and T11 (a slow reconcile refuses to overwrite a chat that moved on) are the
behaviours the catalogue is calibrated against.

Interleaving entries beyond these — `[LOST]`.

## Harness requirements

1. **`PROPTEST_CASES` pinned in CI** (e.g. 256) with a separate nightly run at 4096, so a green
   build is reproducible and the deep run is scheduled rather than accidental.
2. **`proptest-regressions/` committed.** A counterexample is evidence; losing it loses the
   evidence, and a shrinking run that is not persisted will not reproduce.
3. Exit-code-plus-count assertions in the harness itself (see the two traps above), so a filter
   that matches nothing cannot be mistaken for a pass.

## What the negative obligations need from this layer

Each `NEG.*` needs a witness that drives the real code into the state named by the theorem.
For NEG.A11 that means: seal a turn with a receipt naming a *different* admission, assert
`active_admission_id` is still set, then assert `seal_on_idle_row` returns false and the
projector still reports Running. The test passes when the code misbehaves — that is the
point of a negative obligation, and the test name must say so, or it will be read as a bug.
