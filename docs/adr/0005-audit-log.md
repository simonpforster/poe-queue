# ADR 0005: Group Audit Log

## Status

Accepted

## Context

Groups are collaborative — multiple users can modify the queue, add/remove items, and change group settings. Users need visibility into what happened, who did it, and when.

## Decision

Implement an append-only audit log per group.

### Domain model

- `AuditEntry` entity with: `id`, `group_id`, `actor_id`, `action` (enum), `details` (optional JSON/text), `created_at`
- `AuditAction` enum covers all group operations: item added/removed/promoted/demoted/purchased/updated, queue reordered, member joined/left/kicked, group created, visibility changed, invite code regenerated

### Storage

- `audit_log` SQLite table with index on `(group_id, created_at DESC)` for efficient recent-first queries
- Append-only — entries are never updated or deleted (except via group cascade delete)

### Integration

- Use cases write audit entries after successful mutations via an `AuditRepository` outbound port
- Audit entries are displayed on the group page (paginated, most recent first)
- Public groups show the audit log to unauthenticated readers too

## Consequences

- Full traceability of all group actions
- Storage grows linearly — may need periodic archival for very active groups (future concern)
- Audit writes are cheap (single INSERT, no contention)
- The `details` field allows free-form context (e.g., "moved from position 3 to position 1") without schema changes per action type
