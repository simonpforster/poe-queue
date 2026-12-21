# ADR 0002: Tech Stack Selection

## Status

Accepted

## Context

Choosing the core technologies for a real-time collaborative web application with server-rendered UI, targeting the 14KB first-paint rule.

## Decision

| Component | Choice | Rationale |
| ----------- | -------- | ----------- |
| Language | Rust | Performance, type safety, single binary deployment |
| Web framework | Axum 0.8 | Async, tower middleware ecosystem, first-class WebSocket support |
| Database | SQLite (via sqlx 0.9) | Simple deployment, zero external deps, sufficient for initial scale. Hexagonal arch allows swapping to PostgreSQL later |
| Templates | Askama 0.16 | Compile-time checked, type-safe, zero runtime overhead |
| Sessions | tower-sessions 0.15 + SQLite store | Integrates with tower/axum, persistent sessions |
| Password hashing | Argon2 | Current best practice for password storage |
| Frontend interactivity | fixi.js (~1.5KB gz) | Lightweight HTMX-like library for declarative AJAX, fits 14KB budget |
| Drag and drop | Dragula (~2KB gz) | Minimal, touch-friendly, battle-tested sortable library |
| Real-time | WebSocket (native via Axum) | Full-duplex, server pushes HTML fragments to clients |

## Consequences

- SQLite limits to single-server deployment initially. Migration path to PostgreSQL is clean via hexagonal architecture.
- Server-rendered HTML with progressive enhancement means the app works without JavaScript for core flows.
- The 14KB budget is achievable: inline critical CSS + server-rendered HTML fits in ~5-7KB compressed, with JS lazy-loaded after first paint.
