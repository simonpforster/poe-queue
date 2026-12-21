# ADR 0008: Real-time Sync

## Status

Accepted

## Context

Group members watch the same queue at the same time (PRD F6). When one of them adds, moves or buys an item, the others should see it without reloading. ADR 0004 already chose server-rendered HTML pushed over a WebSocket, with no client-side data model.

The HTML differs per viewer: members get action buttons and the invite code, read-only visitors of a public group don't, and only the owner sees kick buttons. Access can also change while a page is open (a member is kicked, a group goes private or is deleted).

## Decision

### Events are signals

`DomainEvent` (`crates/domain/src/event.rs`) says *what kind* of thing changed and for which group: `QueueChanged`, `MembersChanged`, `GroupSettingsChanged`, `GroupDeleted`, and `PricesRefreshed` (no group: it affects all of them). Events carry no state. A subscriber that receives one re-reads what it shows.

That makes delivery forgiving: a missed or coalesced event is harmless, because the next one brings the subscriber fully up to date.

### Publishing is an outbound port

Use cases publish through `EventPublisher` (`crates/application/src/port/outbound/events.rs`) after the change is saved, and only when something changed (a no-op move or an unchanged visibility publishes nothing). `QueueUseCase` publishes from `commit`, so every queue mutation is covered by one call site. `publish` is synchronous and infallible: real-time delivery is best-effort and never fails a saved change.

### In-process broadcast per group

`GroupBroadcaster` (`crates/adapter/src/outbound/realtime.rs`) keeps one `tokio::sync::broadcast` channel per watched group. Channels are created on first subscribe and dropped when a publish finds no receivers left. `PricesRefreshed` fans out to every channel. Like the queue lock (ADR 0007), this assumes one server process.

### One socket per open group page, rendering per viewer

`GET /groups/{id}/ws` (`crates/adapter/src/inbound/http/live.rs`) sits behind optional auth, like the group page:

- The `Origin` must match `Host` when present. Browsers attach cookies to cross-site WebSocket handshakes, so this stops another site from reading a private group (cross-site WebSocket hijacking).
- The handler subscribes, then renders, then upgrades. A viewer without access gets a plain 404; subscribing first means no change can fall between the render and the subscription.
- On connect, and after each event, the connection renders `partials/live.html` for its own viewer through the same use cases as the page, so access rules stay in one place. The message holds the regions that change while the page is open: `#board`, `#invite`, `#members` and `#activity`. Bursts of events are coalesced into one render.
- The page outside those regions depends on whether the viewer can modify, is the owner, and whether the group is public. If any of these change, or the viewer loses access, the server closes with code `4001` and the client reloads, which shows the right page (or a 404).
- A ping every 30 seconds keeps idle sockets open through proxies.

### Client: `static/ws.js`

Loaded by `app.js` only on pages with `[data-live]`, after first paint (ADR 0004):

- Each top-level element in a message replaces the *contents* of the element with the same id. Keeping the element means a fixi request in flight still swaps into a live `#board`.
- Updates wait while the user is typing in, or has unsaved edits in, a pushed region, or is dragging; the latest update is applied afterwards.
- `<details data-keep>` elements keep their open or closed state across swaps.
- Reconnects with exponential backoff and jitter (about 1 s, doubling to 30 s), and at once on `online` or a page restored from the back/forward cache. An "offline" badge appears if reconnecting takes more than 2 seconds. The first message after connecting brings the page up to date.

## Consequences

- Every viewer sees the current state after each change, rendered by the same templates and access rules as a page load
- Each event costs one group view and one board query per connected viewer; fine for groups of a few people, revisit (render once per access level) if groups get large
- The viewer's identity is fixed when the socket opens; logging out elsewhere takes effect on the next page load, while membership changes take effect at the next event
- Running several server processes would need a shared bus (e.g. Redis pub/sub or SQLite polling) in place of the in-process broadcaster
- The acting user also receives a push for their own change; it renders the same state as their fixi response
