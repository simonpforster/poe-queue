# ADR 0021: Stream overlay

## Status

Accepted (settings and token built; the overlay page follows in a second change)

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

### Where it lives

The overlay is part of the `Group` aggregate (`Overlay`: settings and token hash). `QueryGroups::overlay_for_token` returns the group id and settings for a token, or nothing for an unknown or revoked one; the overlay page builds on it.

The domain hashes the token itself with `sha2`, a pure function with no I/O, so it stays free of infrastructure.

When the overlay route is added, its path holds the secret: keep it out of request logs and traces, and send `Referrer-Policy: no-referrer` on it.

## Consequences

- A leaked overlay link shows the queue's entries to whoever holds it until the owner regenerates or disables it.
- The link can't be shown again; owners who lose it regenerate it.
- Looking a token up costs one indexed read of `groups`.
