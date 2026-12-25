# poe-queue

A shared purchase queue for Path of Exile 2 groups. Members agree on what to buy next, put it in priority order, and see who changed what.

Built as a single Rust binary backed by SQLite, with server-rendered HTML that fits in the first 14KB of the response.

## Status

| Phase | Scope | State |
|-------|-------|-------|
| 1. Foundation | Accounts, sessions, templates, dark/light mode | Done |
| 2. Groups | Create/join/leave, invite codes, public/private visibility, kick, delete, activity log | Done |
| 3. Items + pricing | Item search and live prices from [PoE2 Scout](https://poe2scout.com) | Done |
| 4. Queue + staging | Ordered purchase queue, staging area, drag-and-drop | Done |
| 5. Real-time sync | WebSocket updates between group members | Done |
| 6. Polish | Docker, CSRF, rate limiting, error pages, integration tests | Done |

The full requirements and roadmap are in [`docs/PRD.md`](docs/PRD.md).

## Quick start

You need [`rustup`](https://rustup.rs). [`rust-toolchain.toml`](rust-toolchain.toml) pins an exact stable Rust version, which `rustup` installs on first build. CI and the Docker build use the same file.

```bash
git clone git@github.com:simonpforster/poe-queue.git
cd poe-queue
git config core.hooksPath .githooks   # enable the quality-gate hooks
cargo run
```

Open http://127.0.0.1:8080 and register an account. The SQLite database is created at `data/poe-queue.db` and migrations run on startup. Prices are fetched from PoE2 Scout in the background shortly after startup, and a catalogue entry's price chart reads its history from there when it opens (ADR 0020); **Price check** in the nav searches them.

### Stream overlay

Group owners can show the next queued items on stream. In the group's settings, open **Stream overlay**, choose how many items, the layout and whether to show prices (in divine), then **Create overlay link** and copy it. It is shown once, so regenerate it if you lose it. In OBS or Streamlabs add a **Browser** source, paste the link as the URL (put your server's address in front if it starts with `/`), and set the size to fit your items: each is a 96 px square tile with a price badge on its corner, and takes 114 px with the gap, so ten items need about 1160 × 120 horizontally or 120 × 1140 vertically (three need about 340 × 120 or 120 × 350). Leave "custom CSS" empty: the page is already transparent. Anyone with the link can see your queue's next items, even in a private group; regenerate the link to cut it off. See [ADR 0021](docs/adr/0021-stream-overlay.md).

### Configuration

Set these as environment variables or in a `.env` file.

A blank value counts as unset and takes the default. A value that is set but invalid stops startup, and every invalid setting is listed together. The old names of renamed settings (`DATABASE_URL`, `PRICE_REFRESH_MINUTES`) still work for now, with a warning. The trade site settings that went with the request queue (`TRADE_MIN_INTERVAL`, `TRADE_RATE_MARGIN`, `TRADE_QUEUE_SIZE`, `TRADE_PAGE_WAIT`, `TRADE_CACHE_TTL` and the old `TRADE_MIN_INTERVAL_MS`, `TRADE_PAGE_WAIT_SECS`, `TRADE_CACHE_MINUTES`) are gone and ignored, and so is `TRADE_CONTACT`: poe-queue sends the trade site no request any more.

| Variable | Default | Purpose |
|----------|---------|---------|
| `DATABASE_PATH` | `data/poe-queue.db` | SQLite database file, created (with its directory) when missing |
| `HOST` | `127.0.0.1` (`0.0.0.0` on Cloud Run) | Address to bind |
| `PORT` | `8080` | Port to listen on. Startup fails if it isn't a valid port |
| `COOKIE_SECURE` | `true` | Mark the session cookie `Secure`. Set to `false` when reaching a dev server over plain HTTP from another machine (e.g. `HOST=0.0.0.0` and `http://<host>:8080`); otherwise login won't stick. Takes `true`/`false`, `yes`/`no`, `on`/`off` or `1`/`0`; startup fails on anything else |
| `RUST_LOG` | (none) | Log filter, e.g. `poe_queue=debug,tower_http=debug` |
| `POE_LEAGUE` | current softcore league | Default league for new groups and price check, e.g. `Standard`. Each group's owner can change its league. Startup fails if the name isn't 1 to 64 characters |
| `PRICE_REFRESH_INTERVAL` | `30m` | How often to refresh prices from PoE2 Scout. Takes a duration with a unit (`ms`, `s`, `m` or `h`); startup fails on anything else |
| `POE2SCOUT_URL` | `https://api.poe2scout.com` | PoE2 Scout API base URL: an `http(s)` address without credentials, query or fragment; startup fails on anything else |
| `POE2DB_URL` | `https://poe2db.tw` | poe2db, whose Spirit Gems page is read about once a day to tell spirit gems from skill gems (ADR 0019). One request a day, kept across restarts, no personal details; used only with `TRACKER_URL` set. Same rules as `POE2SCOUT_URL` |
| `REPOE_URL` | `https://repoe-fork.github.io/poe2` | RePoE, whose `version.txt` is read about hourly and whose gem list (132 KB gzipped) is downloaded only when the game version changes, to spell gem names the way the trade site does (ADR 0019). Kept across restarts, generic User-Agent, no personal details; the only source of gem names, so until its first list is loaded, or with `off`, gem names are unavailable. Same rules as `POE2SCOUT_URL`, or `off` |
| `TRADE_URL` | `https://www.pathofexile.com` | Official trade site, for the links to a gem's search on it. Nothing is sent to it: gem names come from RePoE, prices from the tracker (ADR 0018, 0019). Same rules as `POE2SCOUT_URL` |
| `TRADE_REFRESH_LIMIT` | `100` | Most searches registered with the price tracker in one sync pass, for links and for gems each (so up to twice this in all); the rest wait for the next. A new search is priced by the tracker at its own pace, a few an hour at first |
| `TRACKER_URL` | `http://armitage:8079` | poe-trade-tracker, the service that prices trade searches over time (ADR 0018). Same rules as `POE2SCOUT_URL`, or `off`: trade links and 21/20 gems then show no price. Their prices come only from it |
| `TRACKER_SYNC_INTERVAL` | `5m` | How often open entries' trade link and 21/20 gem prices are read from the tracker and the ones not yet registered with it are registered. A price shows only while the tracker has answered within 3 intervals. A duration with a unit; startup fails on anything else |
| `TRACKER_TOKEN` | (none) | The tracker's service token, sent as a bearer token on view reports and registrations only (price reads go without it): lets poe-queue report its users' views (a history opened, a board loaded) and register searches without the per-address limits. Needs a tracker of API 1.2.0 or later. Without it and the secret below, no views are reported and prices go dormant on the tracker when nobody opens a history. Letters, digits and `- . _ ~ + / =`; startup fails otherwise, without echoing it |
| `TRACKER_CLIENT_KEY_SECRET` | (none) | Secret the per-user keys sent with views are derived from, so the tracker can count distinct users without knowing who they are. At least 16 characters; startup fails otherwise, without echoing it. Keep it fixed: changing it makes every user look new |
| `PUBLIC_URL` | (browser's address) | Address people use to reach the site, e.g. `https://queue.example.com`. Invite links are built from it; unset, they use whatever address the inviter's browser is on. Startup fails if it isn't an `http(s)` address without credentials, query or fragment |
| `REGISTER_LIMIT` | `10` | Registration attempts allowed per client address in any hour (ADR 0009); a whole number from 1 to 100000, startup fails on anything else. Raise it only where many accounts are made from one address, such as the browser tests; a very high value removes the brake on the CPU cost of hashing passwords for registrations |
| `TRUSTED_PROXY_HOPS` | `0` (`1` on Cloud Run) | Reverse proxies in front of the server that append to `X-Forwarded-For`. Used to find the client address for login rate limits; `0` uses the connection's address. Startup fails if it isn't a whole number |

### Docker

```bash
docker compose up --build
```

Open http://localhost:8080. The image holds just the binary and `static/` on a distroless base, running as a non-root user. The database lives in the `data` volume at `/app/data`. Set the variables above under `environment:` in [`docker-compose.yml`](docker-compose.yml). Behind a TLS-terminating proxy, keep `COOKIE_SECURE=true` and set `TRUSTED_PROXY_HOPS`.

### Google Cloud Run

The app recognises Cloud Run (it sets `K_SERVICE`). It then listens on `0.0.0.0` and on the `PORT` Cloud Run provides, and takes the client address from Cloud Run's proxy (`TRUSTED_PROXY_HOPS=1`). On SIGTERM it stops taking requests, closes live connections (browsers reconnect by themselves), and closes the database. `/healthz` answers `ok` once the app is up, for startup and uptime checks. Logs are plain text without colour codes.

Build the image and push it to Artifact Registry, then deploy it:

```bash
IMAGE=REGION-docker.pkg.dev/PROJECT/REPOSITORY/poe-queue
docker build -t "$IMAGE" . && docker push "$IMAGE"
gcloud run deploy poe-queue --image "$IMAGE" --region REGION \
  --max-instances 1 --timeout 3600 --no-cpu-throttling \
  --set-env-vars PUBLIC_URL=https://YOUR-SERVICE-URL
```

Each release also publishes the image to `ghcr.io/simonpforster/poe-queue` (tags `X.Y.Z` and `latest`; see [Releases](CLAUDE.md#releases)), so you can deploy that instead of building your own, as long as Cloud Run can pull from it (it can't pull from ghcr directly: use an Artifact Registry remote repository or copy the image).

- `--max-instances 1`: the app must run as a single instance. The queue lock and live updates are in-process, and SQLite is a local file.
- `--timeout 3600`: Cloud Run ends WebSocket connections at the request timeout. Browsers reconnect, but a longer timeout means fewer reconnects.
- `--no-cpu-throttling`: keeps CPU on between requests, so the price refresh runs on schedule. Without it, prices refresh only while someone is using the site (a refresh also runs on startup when prices are stale).
- `PUBLIC_URL`: the service URL or your custom domain, for invite links.
- **Data**: the container's disk doesn't survive a restart or a redeploy, so the SQLite database (accounts, groups, sessions) needs persistent storage. That isn't set up yet.

## Architecture

The code follows Domain-Driven Design with a hexagonal (ports and adapters) layout. It's split into three crates, and dependencies only point inward:

```
crates/adapter  →  crates/application  →  crates/domain
```

- **`domain`**: entities and business rules (users, groups, items, queue, audit log). No I/O.
- **`application`**: use cases, the inbound ports they implement, and the outbound ports (repositories, services) they need.
- **`adapter`**: everything that touches the outside world: Axum HTTP handlers, SQLite repositories, external API clients. `main.rs` wires it all together.

On the frontend, pages are rendered on the server with Askama, critical CSS is inline, and interactive JavaScript loads after first paint. Every core flow works without JavaScript.

Architecture Decision Records are in [`docs/adr/`](docs/adr/).

## Development

```bash
cargo test --workspace                          # unit and integration tests
cargo clippy --workspace --all-targets          # lints
cargo fmt --all                                 # format
```

### Commit messages

Commits and PR titles follow [Conventional Commits](https://www.conventionalcommits.org/):

```
<type>(<optional scope>): <description>

feat(groups): allow owners to kick members
fix: keep invite codes case-insensitive
```

Types: `feat`, `fix`, `docs`, `style`, `refactor`, `perf`, `test`, `build`, `ci`, `chore`, `revert`.

### Quality gates

Checks run cheapest first, both in the git hooks and in CI ([`.github/workflows/ci.yml`](.github/workflows/ci.yml)):

| Tier | Git hook | Check |
|------|----------|-------|
| 0 | `commit-msg` | Conventional Commit format |
| 1 | `pre-commit` | `cargo fmt --check`, then `cargo clippy` with warnings as errors |
| 2 | `pre-push` | `cargo test` |
| 3 | `pre-push` | Browser tests, once `e2e/` dependencies are installed |

In CI each job waits for the one before it, so a cheap failure stops the slower jobs. CI also checks the PR title and the dependency policy, and finally runs the browser tests and builds the Docker image.

### Dependencies

[`deny.toml`](deny.toml) holds the dependency policy: security advisories, licences and allowed sources. CI checks it with [cargo-deny](https://embarkstudios.github.io/cargo-deny/); run it locally with `cargo deny check` (`cargo install --locked cargo-deny`). A new licence in the tree has to be added to the allow-list there.

[Dependabot](.github/dependabot.yml) opens weekly update pull requests for crates, npm packages, GitHub Actions, Docker images and the Rust toolchain. Raise `rust-version` in `Cargo.toml` by hand when merging a toolchain update.

Integration tests in [`crates/adapter/tests/`](crates/adapter/tests/) start the real app on a random port with a fresh SQLite file per test and drive it over HTTP and WebSocket.

### Browser tests

[`e2e/`](e2e/) holds [Playwright](https://playwright.dev) tests that drive Chromium through a group's life: queueing from search, every entry action, drag-and-drop within and between lists (by mouse and by touch), edit forms, invite links, live updates between two members, a phone layout, and the same flows with JavaScript off. They start the app on a fresh database with a stub price source ([`e2e/stub-pricing.js`](e2e/stub-pricing.js)), so they need no network.

```bash
cd e2e
npm ci                              # once
npx playwright install chromium     # once
npm test                            # builds and starts the app, then runs the tests
```

Once `e2e/node_modules` exists, the `pre-push` hook runs them too.

## Project layout

```
crates/
  domain/        entities, value objects, domain errors
  application/   use cases and port traits
  adapter/       HTTP, persistence, composition root
migrations/      SQLite schema, applied on startup
templates/       Askama page templates and partials
static/          JS loaded after first paint (fixi.js, app.js, ws.js, dragula)
docs/            PRD and ADRs
.githooks/       local quality-gate hooks
scripts/         shared scripts (commit message check)
e2e/             Playwright browser tests
```
