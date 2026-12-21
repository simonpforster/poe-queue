# ADR 0007: Group Queue Aggregate

## Status

Accepted

## Context

A group's purchase queue is ordered: positions must stay contiguous (`0..n`) as members add, reorder, purchase, stage and remove entries. Each operation can shift the positions of other entries, so a single `QueueItem` can't enforce ordering on its own. Several members may also change the queue at the same moment.

The PRD also asks for custom entries for rares, which the PoE2 Scout catalogue doesn't list (it has uniques and stackable items only).

## Decision

### `GroupQueue` is the aggregate root

`crates/domain/src/queue/aggregate.rs` holds every entry of one group and owns all state changes:

- `add` (to staging or the end of the queue), `promote` (staged → queue end), `demote` (queued or purchased → staging), `mark_purchased`, `remove`, `move_to(index)`, `update_details`
- Invalid transitions return `QueueError::InvalidTransition` (e.g. purchasing a staged entry)
- Purchased entries leave the ordering; "Undo" moves them back to staging
- `load` repairs drift (gaps or tied positions) by sorting on position then age, so a bad row can't break the queue

`QueueItem` state changes are `pub(super)`, so only the aggregate can make them.

### Persistence: whole-aggregate save

`QueueRepository::save` upserts every entry and deletes the removed ones in one transaction. Queues are small (tens of entries), so this is cheaper to reason about than diffing, and positions are always written together.

### Concurrency: per-group lock

`QueueUseCase` serialises load → change → save per group with an in-process `tokio::sync::Mutex`. That's enough for a single server process with SQLite. Running several processes would need optimistic locking (a version column on the group) instead.

### Custom entries

Migration 006 makes `queue_items.poe_item_id` nullable, with `CHECK (poe_item_id IS NOT NULL OR custom_name IS NOT NULL)`. The domain enforces the same rule on add and edit.

### Entry details

`EntryDetails` trims input and turns empty strings into `None`. Names are limited to 64 characters and notes to 500. Trade links must be `http(s)://` URLs of at most 500 characters with no whitespace; this blocks `javascript:` links in `href`.

## Consequences

- Every queue rule lives in one place and is unit-tested without a database
- Each change rewrites the group's entries; fine at this scale, revisit if queues grow to thousands
- The per-group lock assumes one server process (true for the planned single Cloud Run instance with SQLite)
