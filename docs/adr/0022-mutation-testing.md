# ADR 0022: Mutation testing

## Status

Accepted

## Context

Line coverage says which code the tests run, not which code they would notice changing. [cargo-mutants](https://mutants.rs) edits the code (flips a `<`, empties a function body) and reruns the tests; a mutant that survives marks a behaviour nothing checks.

The first baseline (27.1.0, `--jobs 1`, 2026-12-26):

| Crate | Mutants | Caught | Missed | Unviable | Timeout | Wall time |
|-------|--------:|-------:|-------:|---------:|--------:|----------:|
| domain | 521 | 354 | 88 | 72 | 7 | 37 min |
| application | 648 | 362 | 115 | 169 | 2 | 2 h |
| adapter | 1099 | not run | | | | ~30 h estimated |

The counts are "not caught by the crate's own tests": domain and application mutants that only an adapter test would catch show as missed.

The adapter's tests start real servers (about 90 s a run), so a full run is out of reach on a laptop.

## Decision

- **Local tool, not a gate.** Run it with `cargo mutants -p <crate> --jobs 1`, per package, or on a branch's diff with `--in-diff`. No CI job for now: a full run is hours, and `--in-diff` on a PR still builds and tests once per changed mutant.
- **`.cargo/mutants.toml`** sets `test_workspace = false` (each mutant runs only its own package's tests; a workspace run would add the adapter's server tests to every domain mutant) and a timeout multiplier. Process wiring in `main.rs` is excluded.
- **No `mutants` crate dependency.** Equivalent mutants will be excluded in the config with `exclude_re` once confirmed (none yet), so `cargo deny` and the dependency graph stay as they are.
- **Build location:** cargo-mutants builds a copy of the tree under `$TMPDIR` (default `/tmp`, a 3.6 GB tmpfs). Set `TMPDIR` to a directory with room outside the checkout (`~/projects/poe-queue-wt/` here), or use `--in-place`. The config file has no setting for this.
- **Memory:** the machine has little RAM, so use `CARGO_BUILD_JOBS=2` and `--jobs 1`.
- **Adapter:** run by file (`-f`), for the files whose logic matters (rate limiting, origin checks, URL handling).

## Consequences

- Missed mutants become test work in separate changes; mutants that don't matter (getters, `Display`) become excludes once confirmed.
- Results are only as fresh as the last run; nothing stops a regression between runs.
