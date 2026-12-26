# ADR 0022: Mutation testing

## Status

Accepted

## Context

Line coverage says which code the tests run, not which code they would notice changing. [cargo-mutants](https://mutants.rs) edits the code (flips a `<`, empties a function body) and reruns the tests; a mutant that survives marks a behaviour nothing checks.

The first baseline (27.1.0, `--jobs 1`, 2026-12-26), before any test work:

| Crate | Mutants | Caught | Missed | Unviable | Timeout | Wall time |
|-------|--------:|-------:|-------:|---------:|--------:|----------:|
| domain | 521 | 354 | 88 | 72 | 7 | 37 min |
| application | 648 | 362 | 115 | 169 | 2 | 2 h |
| adapter | 1099 | not run | | | | ~30 h estimated |

After tests for the gaps (#121-#125), the same run on 8b58180, before the exclusions below:

| Crate | Mutants | Caught | Missed | Unviable | Timeout | Wall time |
|-------|--------:|-------:|-------:|---------:|--------:|----------:|
| domain | 521 | 411 | 31 | 72 | 7 | 20 min |
| application | 644 | 444 | 32 | 167 | 1 | 60 min |

With the exclusions, 23 domain and 11 application mutants are no longer generated, leaving 8 and 21 missed: real gaps, to be pinned in follow-up changes.

The timeouts are mutants that loop forever, which the tests do catch, only slowly (3 x the test time, at least 60 s): `+=` to `*=` in `percent_decode` and the `ceil_to_u32` binary search in domain, and removing `!` in `ViewReporter::send`'s `while !rest.is_empty()` in application. They stay in the run.

The counts are "not caught by the crate's own tests": domain and application mutants that only an adapter test would catch show as missed.

The adapter's tests start real servers (about 90 s a run), so a full run is out of reach on a laptop.

## Decision

- **Local tool, not a gate.** Run it with `cargo mutants -p <crate> --jobs 1`, per package, or on a branch's diff with `--in-diff`. No CI job for now: a full run is hours, and `--in-diff` on a PR still builds and tests once per changed mutant.
- **`.cargo/mutants.toml`** sets `test_workspace = false` (each mutant runs only its own package's tests; a workspace run would add the adapter's server tests to every domain mutant) and a timeout multiplier. Process wiring in `main.rs` is excluded.
- **No `mutants` crate dependency.** Mutants not worth pinning are excluded in the config with `exclude_re`, so `cargo deny` and the dependency graph stay as they are.
- **Build location:** cargo-mutants builds a copy of the tree under `$TMPDIR` (default `/tmp`, a 3.6 GB tmpfs). Set `TMPDIR` to a directory with room outside the checkout (`~/projects/poe-queue-wt/` here), or use `--in-place`. The config file has no setting for this.
- **Memory:** the machine has little RAM, so use `CARGO_BUILD_JOBS=2` and `--jobs 1`.
- **Adapter:** run by file (`-f`), for the files whose logic matters (rate limiting, origin checks, URL handling).

## Consequences

- Missed mutants become test work in separate changes.
- **Exclusion policy.** `exclude_re` in `.cargo/mutants.toml` drops only mutants that no test should pin, with narrow patterns (function plus operator, never a whole file): `<`/`<=` ties against a clock a test can't inject (`now()`, `Instant::elapsed()`), mutants that only change a log line, and plain field getters and `Display` impls whose output nothing depends on. Never one that guards a secret (`User::password_hash` stays in). A regex sees the mutant's name without its line number, so it can't tell two mutants of one operator in one function apart; after changing a pattern, check with `cargo mutants --list` that it drops what was meant and nothing caught.
- Results are only as fresh as the last run; nothing stops a regression between runs.
