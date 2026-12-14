# Homies Vault — Q3 Adversarial Review (RECONSTRUCTED)

> **RECONSTRUCTED DOCUMENT.** This file is a reconstruction, written 2026-12-14 inside
> task `tsk_9a0e803a1f402dd83b72b5e4`, from the completion report of the review task
> `tsk_a72a76f5035ca747eb88386b`. The original review worktree, the harness files and the
> run logs no longer exist on disk, and the recorded commits are absent from every local
> clone. Nothing below is new analysis: no code was re-read, no probe was re-run, and no
> finding was re-verified for this reconstruction. Findings are preserved as reported.
>
> The companion artifacts named in the original task — `harness/tests/attack_probes.rs`
> (15 probes), `harness/verify.sh`, `artifacts/fuzz/fuzz_targets/aad_framing.rs`,
> `artifacts/fuzz/fuzz_targets/index_row_boundary.rs`, and the run logs — are **lost and
> were deliberately NOT regenerated**, because re-authoring them would fabricate evidence
> that was never observed.

## Subject

- Repository: `SIDECHANNEL1/homies`
- Audited pin: `d000952` (`d0009525a78f377520f1cec19bf60e727e2f7b90`), tagged `v0.2.2`,
  and equal to `refs/heads/main` at the time of this reconstruction (verified by `ls-remote`).
- Original review worktree HEAD: `d88cf8d`, composed of review `887d3d0`, harness `1e62893`,
  gate `cc26e5e`, checkpoint `3b8f39d`.
- Durability status of that work: `changed_files` was empty and `git_ref` was null in the
  originating task, so the commits were never published. They are not present in any local
  clone or worktree checked during this reconstruction.

## Scope and non-goals

- Scope: the vault subsystem — encrypted storage, index rows, blob naming, key derivation,
  passcode policy, purge and integrity-check paths.
- Non-goals: no fixes, no mitigations, no re-review. This document is a record, not a patch.

## Findings (as reported; not re-verified here)

| ID | Location | Finding |
|----|----------|---------|
| F1 | `vault.rs:201` | AAD framing for media records does not length-prefix its fields, so field boundaries are ambiguous across variable-length components. |
| F2 | `store_intents.rs:281`, `store.rs:404`, `store.rs:408`, `store.rs:414` | AAD framing for index rows likewise omits length prefixes, giving the same ambiguity class as F1 on the index path. |
| F3 | encrypted index | Primary keys and timestamps are stored in plaintext inside the otherwise-encrypted index. |
| F4 | database files | DB files are created with mode `0644` rather than being restricted to the owning user. |
| F5 | key derivation | Argon2 parameters are read from the database and are not authenticated; they are bounded only at 1 GiB of memory by 64 iterations. |
| F6 | passcode policy | 8-character passcode floor, no attempt throttling, and a single master key with no rotation path. |
| F7 | blob naming | Blob names are unkeyed SHA-256 digests, which leak content equality and are open to confirmation attacks. |
| F8 | `purge_all` | Purge is non-recursive yet returns `Ok`, i.e. success is reported while nested content may remain. |
| F9 | AEAD envelope | `plaintext_len` is carried outside the authenticated region, so it is not integrity-protected. |
| F10 | startup integrity check | A failing `quick_check` deletes the database without quarantining it, destroying recoverable evidence. |
| F11 | overwrite behaviour | The zero-overwrite guarantee is nominal only: it is asserted rather than enforced at the storage layer. |

Assessment notes and severity ordering from the original review are **not** preserved here,
because they were not carried in the report available to this reconstruction. Do not infer
severity from the ordering above; it is the ordering of the originating report.

## Gate semantics

The original harness gate (`harness/verify.sh`) was a *reproduction* gate, not a
*remediation* gate. A passing run means the findings above reproduce against the audited
pin; it carries no implication that Homies has been fixed, hardened or accepted as-is.
Anyone reusing this record must not read a green gate as a security verdict.

## Reproduction

Not reproducible from this document alone. The probe harness, the fuzz targets and the
captured run logs were lost with the review worktree; only the finding set and its
source locations survived, and those locations are quoted as reported without re-reading
the code at `d000952`.

## Provenance summary

- Reported by task `tsk_a72a76f5035ca747eb88386b` (status: succeeded).
- Transcribed by task `tsk_9a0e803a1f402dd83b72b5e4` on 2026-12-14, with no re-verification.
- Anything in this document that is not an F-line above is either bibliographic metadata
  or an explicit statement of what could not be recovered.
