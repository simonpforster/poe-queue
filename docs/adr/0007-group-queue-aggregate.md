# ADR 0007: Group Queue Aggregate

## Status

Accepted

## Context

A group's purchase queue is ordered: positions must stay contiguous (`0..n`) as members add, reorder, purchase, stage and remove entries. Each operation can shift the positions of other entries, so a single `QueueItem` can't enforce ordering on its own. Several members may also change the queue at the same moment.

The PRD also asks for custom entries for rares, which the PoE2 Scout catalogue doesn't list (it has uniques and stackable items only).

## Decision

### `GroupQueue` is the aggregate root

`crates/domain/src/queue/aggregate.rs` holds every entry of one group and owns all state changes:

- `add` (to staging or the end of the queue), `promote` (staged → queue end), `demote` (queued or purchased → staging), `mark_purchased`, `remove`, `move_to(index)`, `move_entry(target list, index)`, `update_details` (queued or staged only: editing a purchased entry is refused)
- Invalid transitions return `QueueError::InvalidTransition` (e.g. purchasing a staged entry)
- Purchased entries leave the ordering; "Undo" moves them back to staging
- `load` repairs drift (gaps or tied positions) by sorting on position then age, so a bad row can't break the queue

`QueueItem` state changes are `pub(super)`, so only the aggregate can make them.

### Moving between lists (drag-and-drop)

`move_entry(id, target, index)` moves an entry within the queue or to another list in one change, so a drag is saved atomically. It allows only the moves the buttons make: staged → queue, queued → staging or purchased, and purchased → staging (undoing a purchase). Staged → purchased and purchased → queue are refused with `InvalidTransition`, as they are without drag-and-drop. It returns a `MoveOutcome` that the use case audits as the matching button would: `queue_reordered` (with "#from → #to"), `item_promoted_to_queue`, `item_demoted_to_staging` or `item_marked_purchased`. A move that changes nothing writes no audit entry and publishes no update.

Only the queue is ordered. `index` places the entry in the queue, clamped to its end. Staging and purchased have no position column to fill: staging lists oldest first and purchased lists most recently purchased first. Dropping into those lists changes the status only, and the entry then shows at its place in that order. Adding positions to them would need a schema change and more contiguity rules for little gain: the order of things you might buy, or have bought, carries no meaning in this app.

Over HTTP, `POST /groups/{id}/entries/{entry}/move` takes `to` (the index, default the end of the queue) and `status` (`queued` by default, `staged` or `purchased`). The up/down buttons send only `to`, so they work unchanged and without JavaScript. Every list on the board is a Dragula container marked `data-sortable` with its `data-list` status. The client allows only the moves above, and entries are dragged only by their handle, so the page still scrolls on touch screens. Members always see the Purchased section, even when it is empty, so there is somewhere to drop.

### Persistence: whole-aggregate save

`QueueRepository::save` upserts every entry and deletes the removed ones in one transaction. Queues are small (tens of entries), so this is cheaper to reason about than diffing, and positions are always written together.

### Concurrency: per-group lock

`QueueUseCase` serialises load → change → save per group with an in-process `tokio::sync::Mutex`. That's enough for a single server process with SQLite. Running several processes would need optimistic locking (a version column on the group) instead.

`GroupUseCase` does the same, with its own locks, for changes to the group itself (members, settings, invite code, deletion). It loads the group inside the lock, so no change is based on an outdated copy. `GroupRepository::save` only updates existing groups, so it can't bring back a deleted one. The same single-process limit applies: with several instances, a kick could be undone by a change made on another one unless the database guards against it. The two use cases keep separate locks, so even within one process a kick can land between a kicked member's membership check and their queue write; this is small and accepted. Each lock exists only while someone holds or waits for it, so the maps don't grow with the groups seen.

### Custom entries

Migration 006 makes `queue_items.poe_item_id` nullable, with `CHECK (poe_item_id IS NOT NULL OR custom_name IS NOT NULL)`. The domain enforces the same rule on add and edit.

### Entry details

`EntryDetails` trims input and turns empty strings into `None`. Names are limited to 64 characters and notes to 500. Trade links must be `http(s)://` URLs of at most 500 characters with no whitespace; this blocks `javascript:` links in `href`.

## Consequences

- Every queue rule lives in one place and is unit-tested without a database
- Each change rewrites the group's entries; fine at this scale, revisit if queues grow to thousands
- The per-group lock assumes one server process (true for the planned single Cloud Run instance with SQLite)
