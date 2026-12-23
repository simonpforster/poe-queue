# ADR 0013: Every Entry Has an Image, and Keeps It

## Status

Accepted. Extends the image rules of ADR 0011 and ADR 0012.

## Context

An entry's image was worked out on every render: the catalogue item's icon, else the one in the cached trade-link search, else the one in the cached 21/20 gem search, else an empty box. Images therefore came and went:

- A repeated search that found nothing (sold out, expired) overwrote the cached icon with nothing, and so did a catalogue refresh without an icon.
- Gem searches are cached per league, so changing a group's league dropped its gem images. Editing the name or link did too, until a new search finished.
- Entries with only a custom name, or a link that isn't a search, never had one.

## Decision

### An entry stores the last image found

`queue_items.icon_url` (migration 011) is written only when there is an image to write, and never cleared:

- when an entry is added or edited, from the catalogue and the cached searches;
- when a trade search finds an image, on every custom entry with that link or gem, and before the search's price is saved (the board draws the image from the saved price, so an entry bought right after must already have it). A bought entry gets it only if it has none: one with an image keeps it, at the write as well as the read. A failure storing the image is logged and the price is saved anyway;
- on startup and after each scheduled catalogue refresh, for all entries. This also fills in entries from before the migration.

Saving a queue doesn't write the column of existing entries. A save writes back every entry it loaded, so it could otherwise undo an image that a background search stored in between.

The caches keep their icons as well: the gem, trade-link and catalogue upserts replace an icon only with another icon.

### Names borrow catalogue images

A custom entry without any image takes one from the catalogue item its name most likely means (`closest_item`): the longest item name found in it as whole words, else the longest base type of two or more words, else the shortest item name it is the start of. This is sometimes wrong, which is accepted: it only picks a picture.

A match is a guess, so it is stored only when no lookup has an image and the entry has none yet or was just renamed.

### Otherwise a category icon, or a placeholder

Rendering uses the first of: the image lookups have now, the stored image, an icon for the item's category, a generic placeholder. The category (`ItemCategory`) comes from the first of these that tells:

1. the trade link's search. Its id is the query itself (ADR 0012), so the category filter or base type is read without a request;
2. the catalogue item's category, narrowed by base type for armour and accessories;
3. a `21/20` name, which is a gem;
4. words in the custom name, such as "ring" or "boots".

It is worked out at render time and not stored, so better rules apply to old entries too.

The icons are drawn for this project and ship as one SVG sprite, `static/item-icons.svg`, used with `<use href="/static/item-icons.svg?v=<hash>#ring">`. It is compiled into the binary and served as immutable; its URL changes with its content. Compared with inlining the symbols, this keeps them out of the 14 KB first response (ADR 0004), and rows pushed over the WebSocket (ADR 0008) need nothing extra. The icons follow the theme through `currentColor`. They are hidden from screen readers, like the images' empty `alt`, as the name is next to them.

### Images still come from the game's image server only

Images are linked, not proxied or copied. Catalogue icons now go through the same check as listing icons (`ItemIcon`: `https` on `web.poecdn.com`), when fetched and when read. In December 2026 every icon in the live catalogue passed.

## Consequences

- An entry's image can be out of date, e.g. after it is renamed to something no lookup or match knows. The user prefers that to losing the image.
- If the image server drops an image, entries that link to it show a broken image. Keeping copies would fix that; it isn't done for now.
- New PoE2 Scout or trade site categories show the placeholder, or a guess from the name, until they are mapped.
