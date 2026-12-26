# poe-queue

Path of Exile 2 collaborative item purchase queue manager.

## Architecture

DDD + Hexagonal Architecture (Ports & Adapters). Three crates in a Cargo workspace:

- `crates/domain/` — Pure business logic, zero infra deps. Entities: User, Group, QueueItem, PoeItem, AuditEntry.
- `crates/application/` — Use case traits (inbound ports) and repository/service traits (outbound ports). Depends only on domain.
- `crates/adapter/` — All infrastructure: Axum HTTP/WS handlers, SQLite repos, PoE API clients. Composition root in `main.rs`.

Dependencies always point inward: adapter → application → domain.

## Tech Stack

- Rust (stable toolchain), Axum 0.8, SQLite via sqlx 0.9, Askama 0.16 templates
- tower-sessions 0.15 + SQLite store for sessions, Argon2 for passwords
- Frontend: server-rendered HTML, inline critical CSS (everything visible at first paint, and what pages without JS need), fixi.js + Dragula + `static/app.css` lazy-loaded after first paint (ADR 0004)
- Real-time: WebSocket pushing server-rendered HTML fragments

## Key Files

- `crates/adapter/src/lib.rs` — Composition root (`build_app`), wires all ports to adapters; `main.rs` runs it
- `crates/adapter/tests/` — Integration tests: real server + SQLite per test, over HTTP and WebSocket
- `e2e/` — Playwright browser tests: starts the app on a fresh database with a stub price source, RePoE and tracker (`stub-pricing.js`); ports come from the checkout path, override with `E2E_APP_PORT`/`E2E_STUB_PORT`
- `crates/adapter/src/inbound/http/router.rs` — All HTTP routes
- `crates/domain/src/queue/aggregate.rs` — `GroupQueue` aggregate: queue ordering and entry state changes (ADR 0007)
- `crates/domain/src/crafting/` — craft-versus-buy models: shared `odds.rs`, `market.rs`, `verdict.rs` plus one module per process, `gem.rs` being the 21/20 gem (ADR 0011). Use case, ports and HTTP view follow the same split under `crafting/` in each crate; to add a process see ADR 0014. Gems are priced by the tracker (`usecase/tracked_gem.rs`, sharing the engine in `usecase/tracked.rs` with links); gem names come from RePoE alone (`outbound/repoe.rs`, `outbound/gem_names.rs`, `REPOE_URL`, ADR 0019), images from the tracker and kinds from poe2db's list of spirit gems, read once a day (`outbound/poe2db.rs`, `POE2DB_URL`, ADR 0019, which records every game data source); poe-queue sends the trade site no request and makes no view-counting read of the tracker
- Trade link parsing is in `crates/domain/src/trade.rs`, id decoding and the gem query in `crates/adapter/src/outbound/trade_query.rs` (ADR 0012; prices come from the tracker, ADR 0018)
- `crates/application/src/usecase/entry_icon.rs` — the image each entry keeps (ADR 0013); categories in `crates/domain/src/item/category.rs`, their icons in `static/item-icons.svg`
- `crates/application/src/port/outbound/tracker.rs` — the `PriceTracker` port for poe-trade-tracker (ADR 0018); its HTTP client is `crates/adapter/src/outbound/tracker.rs`, set by `TRACKER_URL`/`TRACKER_TOKEN`/`TRACKER_CLIENT_KEY_SECRET`. `usecase/tracked_link.rs` prices trade links and `usecase/tracked_gem.rs` 21/20 gems from it and only from it, when `TRACKER_URL` is set (`TRACKER_SYNC_INTERVAL`), keeping search ids in `tracked_searches` (migration 014; `kind` separates links from gems)
- `crates/application/src/usecase/price_history.rs` — the price history of the price an entry shows: a link entry's from the tracker's `/history` (ADR 0018; divine once a price is worth one, a minute's cache, a note when the tracker has none), else a catalogue entry's from PoE2 Scout's `/Items/{ItemId}/History`, else a 21/20 gem entry's buy price from the tracker's `/history` of its gem search (`SearchKind::Gem`, same reads, notes and views as links) (ADR 0020; `usecase/catalogue_history.rs` caches it 30 minutes, failures 2, one request in flight per key; `poe_items.catalogue_id` is filled by the catalogue refresh; no tracker views), charted by `inbound/http/price_chart.rs`. `usecase/view_reporter.rs` is the `ViewReporter`: it queues each signed-in user's chart views and the keep-alives of the board and the overlay for links and 21/20 gems (HMAC client keys from `TRACKER_CLIENT_KEY_SECRET`, once a day per user and search) and `jobs::spawn_view_flush` sends them every minute; without `TRACKER_TOKEN` and the secret it isn't built. poe-queue stores no prices of its own: `price_points` and `price_series` were dropped (migration 017)
- `crates/domain/src/group/overlay.rs` — stream overlay settings and its secret link token: only the SHA-256 is stored, the link is shown once (ADR 0021); `QueryGroups::overlay_for_token` looks one up with a narrow repo query
- `crates/adapter/src/inbound/http/overlay.rs` — the stream overlay: `/overlay/{token}` page and `/live` socket (templates `pages/overlay.html`, `partials/overlay_items.html`, `static/overlay.js`), `QueryQueue::overlay_entries`, the owner's settings-card preview, and `log_uri`, which redacts the token from traces (ADR 0021)
- `crates/adapter/src/inbound/http/live.rs` — WebSocket handler pushing per-viewer group page updates (ADR 0008)
- `templates/base.html` — Base template with inline CSS, dark/light mode, lazy-load bootstrap
- `migrations/` — SQLite migrations (run automatically on startup)

## Building & Running

```bash
cargo build
cargo run
# Server starts on http://127.0.0.1:8080
docker compose up --build   # same, in a container
```

The toolchain (an exact stable version, with rustfmt and clippy) is pinned in `rust-toolchain.toml`, so plain `cargo` picks it up. CI and the Dockerfile read the same file; Dependabot bumps it.

## Commits & Quality Gates

Commit messages and PR titles follow Conventional Commits:
`<type>(<optional scope>): <description>`, where type is one of
`feat`, `fix`, `docs`, `style`, `refactor`, `perf`, `test`, `build`, `ci`, `chore`, `revert`.
Checked by `scripts/check-commit-msg.sh`.

Gates run cheapest first. Enable the git hooks once per clone with
`git config core.hooksPath .githooks`.

| Tier | Where | Check |
|------|-------|-------|
| 0 | `commit-msg` hook, CI | Conventional Commit message (CI also checks the PR title) |
| 1 | `pre-commit` hook, CI | `cargo fmt --check`, then `cargo clippy -D warnings` with `clippy::pedantic` workspace-wide and no `allow` exceptions (hook skips when no Rust files are staged) |
| 1 | CI | `cargo deny check` against `deny.toml` (advisories, licences, bans, sources) |
| 2 | `pre-push` hook, CI | `cargo test --workspace` |
| 3 | `pre-push` hook (when `e2e/node_modules` exists), CI | Playwright browser tests in `e2e/` |

CI (`.github/workflows/ci.yml`) chains the jobs so that a failure stops the more expensive jobs behind it.

### Mutation testing

[cargo-mutants](https://mutants.rs) (config in `.cargo/mutants.toml`, ADR 0022) shows which code the tests would not notice changing. It is slow and local-only, so it is not a gate:

```bash
export TMPDIR=/path/with/space; mkdir -p $TMPDIR   # see below
CARGO_BUILD_JOBS=2 cargo mutants -p poe-queue-domain --jobs 1        # also -application; ~40 min and ~2 h
cargo mutants -p poe-queue-adapter -f crates/adapter/src/url.rs --jobs 1   # adapter: one file at a time
cargo mutants --in-diff <(git diff origin/main...HEAD) --jobs 1             # only what a branch changed
```

cargo-mutants copies the tree and builds the copy in `$TMPDIR`, which defaults to `/tmp`, a small tmpfs a cargo target fills: always set `TMPDIR` to a directory on a disk with room, outside the checkout (on the dev machine: under `~/projects/poe-queue-wt/`) or pass `--in-place` (builds in your checkout, so don't edit while it runs). Each mutant is tested against its own package only, so "missed" means not caught by that crate's own tests (an adapter integration test may still catch it). Results land in `mutants.out/` (git-ignored); read `missed.txt` and `timeout.txt`.

## Releases

[release-please](https://github.com/googleapis/release-please) (`.github/workflows/release.yml`, run after CI succeeds on `main`) keeps a release PR open, with the next version and `CHANGELOG.md` worked out from the Conventional Commits. Merging it tags `vX.Y.Z`, creates the GitHub release and pushes `ghcr.io/simonpforster/poe-queue:X.Y.Z` and `:latest`. One version covers the workspace: `[workspace.package] version` in `Cargo.toml`, which release-please bumps along with `Cargo.lock` (`release-please-config.json`). Never edit the version by hand. The release PR gets no CI run, because `GITHUB_TOKEN` PRs don't trigger workflows.

## Docs

- `docs/PRD.md` — Product requirements and implementation status
- `docs/adr/` — Architecture Decision Records

## Implementation Status

All six phases are complete: foundation, groups, items + pricing, queue + staging, real-time sync, polish + Docker.
See `docs/PRD.md` for the full roadmap.
