# ADR 0001: Hexagonal Architecture with DDD

## Status

Accepted

## Context

We need a clean architecture for a Rust web application that separates business logic from infrastructure concerns (database, HTTP, external APIs). The app will evolve over time — switching databases (SQLite to PostgreSQL), adding new external data sources, and potentially new delivery mechanisms (CLI, mobile API).

## Decision

Adopt Domain-Driven Design with Ports & Adapters (Hexagonal Architecture) using a Cargo workspace with three crates:

- **`domain`** — Pure business logic. Entities, value objects, aggregates, domain services, domain events. Zero infrastructure dependencies (only `serde`, `uuid`, `thiserror`, `chrono`).
- **`application`** — Use cases and port definitions. Inbound ports (trait interfaces for use cases) and outbound ports (trait interfaces for repositories and external services). Depends only on `domain`.
- **`adapter`** — All infrastructure. HTTP handlers, WebSocket handlers, SQLite repositories, PoE API clients, session middleware. Depends on `application` and `domain`.

Dependencies always point inward: `adapter` → `application` → `domain`.

## Consequences

- Swapping SQLite for PostgreSQL requires only a new adapter implementation — no domain or use case changes.
- Domain logic is testable without any infrastructure (mock the outbound ports).
- Slightly more boilerplate (trait definitions, separate crates) but pays off as the system grows.
- The composition root in `adapter/src/lib.rs` (`build_app`) wires everything together; `main.rs` runs it.
