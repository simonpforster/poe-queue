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
- Frontend: server-rendered HTML, inline critical CSS, fixi.js + Dragula lazy-loaded after first paint
- Real-time: WebSocket pushing server-rendered HTML fragments

## Key Files

- `crates/adapter/src/main.rs` — Composition root, wires all ports to adapters
- `crates/adapter/src/inbound/http/router.rs` — All HTTP routes
- `crates/domain/src/queue/entity.rs` — Central QueueItem aggregate
- `templates/base.html` — Base template with inline CSS, dark/light mode, lazy-load bootstrap
- `migrations/` — SQLite migrations (run automatically on startup)

## Building & Running

```bash
rustup run stable cargo build
rustup run stable cargo run
# Server starts on http://127.0.0.1:8080
```

The nightly toolchain on this machine is missing components — always use `rustup run stable`.

## Docs

- `docs/PRD.md` — Product requirements and implementation status
- `docs/adr/` — Architecture Decision Records

## Implementation Status

Phase 1 (Foundation) is complete: auth, sessions, templates, dark/light mode.
Next: Phase 2 (Groups), then Phase 3 (Items + Pricing).
See `docs/PRD.md` for the full roadmap.
