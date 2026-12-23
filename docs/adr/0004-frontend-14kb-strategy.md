# ADR 0004: Frontend Strategy — 14KB First Paint

## Status

Accepted

## Context

The 14KB rule stems from TCP slow start: the first ~14KB of compressed response data is delivered in a single network round trip. Everything beyond that adds latency. We want the app to feel instant on first load.

## Decision

### Phase 1 — First paint (under 14KB compressed)

- **Inline critical CSS** (~1.2KB gz): All styles needed for initial render are in a `<style>` tag in `<head>`. CSS custom properties for theming.
- **Server-rendered HTML** (~3-5KB gz): Complete, visible content rendered by Askama templates. No loading spinners.
- **Inline theme detection** (~0.1KB): Tiny script reads `localStorage` before paint to prevent flash of wrong theme.
- **Lazy-load bootstrap** (~0.2KB): Double-rAF script schedules loading of Phase 2 assets after first paint.
- **Confirm guard** (~0.1KB): Asks before submitting forms and buttons marked `data-confirm`. Inline so that destructive actions ask first even before the Phase 2 scripts have loaded.

These three share one inline script in `<head>`, the only one on any page, and no element has `on…` attributes. Its body never varies (script URLs are in attributes on the tag), so a Content-Security-Policy can allow it by hash without `'unsafe-inline'` for scripts.

**Total: ~5-7KB compressed** — well within 14KB budget.

### Phase 2 — After first paint (lazy-loaded)

- **fixi.js** (~1.5KB gz): HTMX-like declarative AJAX via `fx-action`, `fx-trigger`, `fx-target`, `fx-swap` attributes.
- **dragula.min.js** (~2KB gz): Sortable drag-and-drop for queue reordering and moving entries between the queue, staging and purchased.
- **ws.js** (~0.5KB gz): Custom WebSocket client with reconnection and DOM swapping.

### Dark/light mode

- CSS custom properties define all colors (`--bg`, `--fg`, `--accent`, etc.)
- `@media(prefers-color-scheme:dark)` on `:root:not([data-theme="light"])` — system default
- `[data-theme="dark"]` / `[data-theme="light"]` — explicit override stored in localStorage
- Toggle button in nav, persists choice across sessions

### Real-time updates

- Server renders HTML fragments and pushes them over WebSocket
- Clients swap the HTML into the DOM — no client-side data parsing needed
- This extends the hypermedia approach to WebSocket (server is the source of truth for rendering)

## Consequences

- First paint is fast on any connection, including mobile
- Progressive enhancement: core flows work without JavaScript (form submissions, page navigation)
- More logic lives on the server (rendering partials for WS broadcast), which is fine for Rust's performance
- Drag-and-drop gracefully degrades — users can still use promote/demote buttons without JS

## Measurements (Phase 6)

`CompressionLayer` negotiates Brotli or gzip for every response. Page sizes, compressed with gzip (Brotli is within a few percent):

| Page | Raw | gzip |
|------|-----|------|
| Login, register, dashboard, price check | ~7 KB | ~2.4 KB |
| Group page, 20 entries | 86 KB | 6.7 KB |
| Group page, 60 entries | 252 KB | 12.4 KB |
| Group page, 100 entries | 411 KB | 17.5 KB |

Each queue entry adds about 4 KB of HTML (its action and edit forms) but only about 140 bytes gzipped, so the group page stays under 14 KB up to roughly 65 entries. Past that, first paint is still one round trip: the inline CSS, nav and the top of the queue are in the first ~3 KB, and the browser renders streamed HTML as it arrives. An integration test holds the group page with 30 entries under the budget.

If long-lived groups pile up purchased entries, render only the most recent ones and link to the rest.

## Deferral review (after Phase 6)

Measured on a realistic group: 65 catalogue items with icons and prices (20 queued, 20 staged, 25 purchased), a third with notes and trade links, and a full activity log. The group page was **16.1 KB gzipped** (207 KB raw), over budget. Everything not needed for first paint now loads later:

| Change | Saved (gzip) | Without JS |
|--------|-------------|------------|
| Activity log loads after first paint (`fx-trigger="fx:inited"` on a placeholder; live updates fill it too) | ~1.6 KB | "Show activity" link to `/groups/{id}/activity` |
| Only the 5 most recent purchases are on the page | ~3 KB (grows with history) | "Show all" link to `/groups/{id}/purchased` |
| Edit forms load when Edit is opened | ~1.2 KB (~40 KB raw) | Link to `/groups/{id}/entries/{e}/edit` |
| One form per entry, buttons post via `formaction` (app.js applies it to fixi requests) instead of a form per button | ~1.4 KB (~65 KB raw) | Unchanged: `formaction` is plain HTML |

Result: **11.7 KB gzipped, 11.0 KB Brotli** (117 KB raw) for the same group. Login, register and the dashboard are ~2.4 KB; price check ~3.9 KB. The integration test now holds a 60-entry group with purchases under 14 KB.

Drag handles and move URLs on staged and purchased entries (drag between lists, #17) added about 130 bytes gzipped to the integration test's 60-entry group: 9.0 KB → 9.2 KB.

Deliberately kept in the first response:

- **Inline CSS** (~1.4 KB): needed to paint anything without a flash of unstyled content.
- **Queue and staging**: the content people open the page for.
- **Item icon URLs** (~2.4 KB): each is a long, unique PoE CDN URL that compresses poorly. Images already load lazily; only the `src` text costs bytes. Shortening it would need a redirect or proxy route per icon, adding a request per image, which costs more than it saves.
- **Exact price tooltips** (~0.5 KB): useful on hover and for assistive technology.

## Deferred stylesheet (`static/app.css`)

Rules that only matter once app.js has run load after first paint, in `static/app.css`: the group menu drawer, drag handles, the dismissed card, `.up`, Dragula's classes and the dragging overlay. This frees about 290 bytes gzipped of the first round trip.

- **Inline stays for** anything visible at first paint or reachable before app.js runs: layout, tiles and cards (pages without JS use them on hover and focus), the hidden search dropdown with its reveal rule, phone tabs, rail toggles and folding, the sticky bars. Moving those would shift the layout when the sheet arrived, or break the page without JS.
- **Which pages:** only a page that sets `data-css` on the loader tag (the group page). The loader's body stays constant, so its CSP hash does too. `style-src 'self'` already allows the sheet.
- **The gate:** the loader appends the stylesheet link after first paint and appends the scripts from its `load` event only, so app.js never runs ahead of its rules; app.js then sets `html.js`. On `error` or a timeout the page falls back (below).
- **Fallback:** if the sheet fails, or hasn't arrived after 10 seconds, the scripts are not loaded and the loader takes `jsl` and the saved rail state off `<html>`. The page is then the page without JavaScript: the group menu sits at the foot, staging and purchased are open, drag and the buttons work as links and forms. Live updates are lost until the next load.
