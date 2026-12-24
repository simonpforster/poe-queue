# ADR 0021: Stream overlay

## Status

Accepted

## Context

Streamers want the next items of their group's queue on screen, as an OBS or Streamlabs browser source. A browser source has no login, so the page needs a credential in its URL, and it must not make a private group readable.

## Decision

- **Page:** `/overlay/<token>`, transparent background, the overlay only: no header or navigation. Read-only.
- **Content:** the group's queue (not staging or purchased), in queue order, up to a depth. Each entry shows its icon, name and, optionally, its price in divine whatever the group's unit. No animations, no total cost, no names of who added what. An empty queue shows nothing.
- **Live:** it reuses the WebSocket push of [ADR 0008](0008-real-time-sync.md), so changes appear within about a second with no polling or reload.
- **Settings**, kept on the group and changed by the owner only in group settings (the URL carries only the token): depth 1 to 10 (default 3), layout horizontal (default) or vertical, show prices (default on).

### The token

- A per-group secret of 244 random bits (two v4 UUIDs, 64 hex characters, URL-safe). It works for private groups too, and exposes only what the overlay shows.
- **Only its SHA-256 is stored** (`groups.overlay_token_hash`, unique), and the lookup is by hash. A leaked database then holds no live links. Plain SHA-256 is enough because the token is random, not chosen, so there is nothing to guess and nothing to stretch.
- Because only the hash is kept, **the full link is shown once**, in the response to the request that made it (enable or regenerate), with a copy button. That response is not a redirect and is sent `Cache-Control: no-store`, so the secret is not kept in history or caches. Reloading the page shows no link; a lost link is replaced by regenerating.
- **Enable** makes a token, **regenerate** replaces it (the old link stops working at once) and **disable** removes it. Enabling a link that is already on is refused, so a double click can't cut off a link in use. The settings outlive the token.
- Only the owner may do any of this (`Role::can_manage_overlay`). Each change is in the audit log and sends `GroupSettingsChanged`.

### The page and its live updates

- **`GET /overlay/{token}`** needs no session. A token that isn't 64 lowercase hex characters is refused before any lookup. Unknown, revoked and disabled links, and a deleted group, all give the same plain 404, so the answer says nothing about which tokens exist.
- It is a standalone page: transparent background, no header, navigation or theme, its own small inline CSS and one script (`static/overlay.js`, served from `'self'`, so the CSP is unchanged). Large icons on semi-transparent panels with a text shadow, so it reads over any game; horizontal or vertical. An empty queue renders nothing.
- **`GET /overlay/{token}/live`** is a WebSocket that pushes the server-rendered overlay, reusing the group's event channel of [ADR 0008](0008-real-time-sync.md) and its size limits, ping and shutdown handling. Every event re-reads the token's group and settings and re-renders; identical content is not sent again. The first message brings a page loaded earlier up to date. It needs no origin check: the token is the only credential, so a cross-site page has nothing to ride on.
- **A replaced or turned-off link closes open sockets at once**, with close code 4004 and nothing further sent; the page empties and stops reconnecting. Any other drop (network, server restart) reconnects with the board's jittered backoff, capped at 30 seconds, for as long as the browser source is open. While disconnected the page keeps the last content it had; if a reconnect is refused, it asks the page URL and empties itself on a 404, so a link replaced while offline stops showing data too.
- What the overlay reads is `QueryQueue::overlay_entries`: the first `depth` queued entries with a name, image, category and divine value. It carries no names of who added an entry, no notes and no links. Prices are in divine at the league's divine rate the board uses; an entry without one shows no price line.

### The token in logs and headers

The token is in the path, so it stays out of every place a path is written:

- `TraceLayer` builds its span with `overlay::log_uri`, which logs any `/overlay/...` path as `/overlay/<redacted>`, as does the cross-origin rejection warning. A test captures the logs and checks the token isn't in them.
- Overlay responses, 404s included, carry `Cache-Control: no-store` and `Referrer-Policy: no-referrer`. `security_headers` sets its own referrer policy only when a response has none.
- Anything that fronts the app (a proxy or load balancer) logs the path by itself; keep its access logs private or redact `/overlay/` there too.

### Preview

The owner's settings card shows the same fragment for the group's current queue, rendered from the owner's session and not the token, on a checkerboard backdrop so transparency shows. It is part of the lazily loaded card, so the group page's first load is unchanged. It is a snapshot taken when the card loads or is saved: reload to refresh it.

### Where it lives

The overlay is part of the `Group` aggregate (`Overlay`: settings and token hash). `QueryGroups::overlay_for_token` returns the group id, league and settings for a token, or nothing for an unknown or revoked one. It is one narrow query on `groups` (`GroupRepository::overlay_by_token`) that loads no members, because the socket repeats it on every event.

The domain hashes the token itself with `sha2`, a pure function with no I/O, so it stays free of infrastructure.

## Consequences

- A leaked overlay link shows the queue's entries to whoever holds it until the owner regenerates or disables it.
- The link can't be shown again; owners who lose it regenerate it.
- Looking a token up costs one indexed read of `groups`, and a socket repeats it on every event of its group.
- A leaked link also lets its holder hold a socket open; an owner who sees that regenerates the link.
- Each render prices the first entries like the board does, from cached reads only (it also reads the names of who added them, which it never shows); holders of a link can open many sockets, so regenerate a leaked link.
- The preview is a snapshot and doesn't follow the queue.
