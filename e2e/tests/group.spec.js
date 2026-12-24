// One group's life in the browser: queueing from search, every entry action,
// drag-and-drop, deferred content (ADR 0004), invite links, live updates
// between two members (ADR 0008), the group's league, and the same flows
// without JavaScript.
// Steps build on each other, so they run in order.
const { test, expect } = require("@playwright/test");
const { jsLoaded } = require("../js-loaded");
const { press, openEdit } = require("../tiles");
const { stubItemImages } = require("../item-images");

test.describe.configure({ mode: "serial" });

const stamp = Date.now();
const aliceEmail = `alice${stamp}@example.test`;
const PASSWORD = "password123";

/** @type {import('@playwright/test').Page} */ let a; // Alice, desktop
/** @type {import('@playwright/test').Page} */ let b; // Bob, phone
let groupUrl;
let problems = [];

function watch(page, who) {
  page.on("pageerror", (e) => problems.push(`${who}: ${e.message}`));
  page.on("console", (m) => m.type() === "error" && problems.push(`${who} console: ${m.text()}`));
}

async function register(page, name, email) {
  await page.goto("/register");
  await page.fill("#display_name", name);
  await page.fill("#email", email);
  await page.fill("#password", PASSWORD);
  await Promise.all([page.waitForURL(/\/dashboard$/), page.click("button[type=submit]")]);
}

/** fixi and app.js load after first paint; wait until they're running. */
async function jsReady(page) {
  await jsLoaded(page);
  await page.waitForFunction(() => document.readyState === "complete");
}

/** The group menu is a drawer: invite, members, activity, settings and leave live in it. */
async function openMenu(page) {
  if (await page.locator("html[data-menu=open]").count()) return;
  await page.getByRole("button", { name: "Group", exact: true }).click();
  await expect(page.locator("#group")).toBeVisible();
}
/** fixi animates swaps with a view transition, whose overlay takes pointer
 * input until it ends (~250ms). Wait before pointer gestures like dragging. */
const settle = (page) => page.waitForTimeout(500);

const queueNames = (page) => page.locator("#queue-list li.entry .entry-name").allTextContents();
const queueEntry = (page, i) => page.locator("#queue-list li.entry").nth(i);

/** Drag `handle` by mouse, or by touch (press and hold first, or swipe with
 * `hold: false`), and drop it on
 * the right half of `target` (so it lands after that entry). */
async function dragTo(page, handle, target, { touch = false, hold = true, straight = false } = {}) {
  const hb = await handle.boundingBox();
  const tb = await target.boundingBox();
  const from = { x: hb.x + hb.width / 2, y: hb.y + hb.height / 2 };
  let to = { x: straight ? from.x : tb.x + tb.width * 0.75, y: tb.y + tb.height * 0.8 };
  const at = (i) => ({ x: from.x + (to.x - from.x) * (i / 12), y: from.y + (to.y - from.y) * (i / 12) });
  // The drag's shadow moves the tiles as it goes: aim again at where the target is now.
  const aimAgain = async () => {
    if (straight) return;
    const nb = await target.boundingBox();
    to = { x: nb.x + nb.width * 0.75, y: nb.y + nb.height * 0.8 };
    return to;
  };
  if (!touch) {
    await page.mouse.move(from.x, from.y);
    await page.mouse.down();
    for (let i = 1; i <= 12; i++) await page.mouse.move(at(i).x, at(i).y);
    const again = await aimAgain();
    if (again) await page.mouse.move(again.x, again.y, { steps: 4 });
    await page.mouse.up();
    return;
  }
  // Playwright's touchscreen only taps: send the touch sequence over CDP.
  const cdp = await page.context().newCDPSession(page);
  const touchAt = (type, p) => cdp.send("Input.dispatchTouchEvent", { type, touchPoints: p ? [{ x: p.x, y: p.y }] : [] });
  await touchAt("touchStart", from);
  if (hold) await expect(page.locator(".drag-armed")).toHaveCount(1);
  // A frame between moves: a scroll or drag gesture is decided on frames, and moves sent
  // back to back on a loaded machine can all land inside one.
  const frame = () => page.evaluate(() => new Promise((r) => requestAnimationFrame(() => r())));
  for (let i = 1; i <= 12; i++) {
    await touchAt("touchMove", at(i));
    await frame();
  }
  await touchAt("touchEnd");
  await cdp.detach();
}

const listNames = (page, list) => page.locator(`#${list} li.entry .entry-name`).allTextContents();

async function addCustom(page, name, button) {
  await page.focus('input[name="q"]'); // the add dropdown shows while focus is in it
  await page.evaluate(() => { document.querySelector("#add details.edit").open = true; });
  await page.fill("#custom_name", name);
  // The form clears once the add's response is swapped in, so wait for the response first.
  await Promise.all([
    page.waitForResponse((r) => r.request().method() === "POST" && r.url().endsWith("/entries")),
    page.locator("#add").getByRole("button", { name: button }).click(),
  ]);
  await expect(page.locator("#custom_name")).toHaveValue("");
}

test.beforeAll(async ({ browser, request }) => {
  // The app fetches the catalogue from the stub just after it starts.
  await expect
    .poll(async () => (await request.get("/items?q=divine")).text(), { timeout: 30_000 })
    .toContain("Divine Orb");

  const alice = await browser.newContext({ viewport: { width: 1400, height: 900 } });
  await stubItemImages(alice);
  await alice.grantPermissions(["clipboard-read", "clipboard-write"]);
  a = await alice.newPage();
  watch(a, "alice");
  const bob = await browser.newContext({ viewport: { width: 420, height: 860 }, isMobile: true, hasTouch: true });
  await stubItemImages(bob);
  b = await bob.newPage();
  watch(b, "bob");

  await register(a, "Alice", aliceEmail);
  await a.fill('input[name="name"]', "Raid Shopping");
  await Promise.all([a.waitForURL(/\/groups\//), a.click('form[action="/groups"] button[type=submit]')]);
  groupUrl = a.url().split("#")[0];
  await jsReady(a);
});

test.afterAll(() => {
  expect(problems, "browser errors").toEqual([]);
});

test.afterEach(async () => {
  // A drawer left open would cover the rails for the next test.
  if (await a.locator("html[data-menu=open]").count()) {
    await a.keyboard.press("Escape");
    await expect(a.locator("#group")).toBeHidden();
  }
});

test("activity log is deferred and loads after first paint", async ({ request }) => {
  // The served HTML has only a placeholder; the browser then fetches it.
  const html = await (await a.context().request.get(groupUrl)).text();
  expect(html).toContain('fx-trigger="fx:inited"');
  expect(html).not.toContain("created the group");
  await expect(a.locator("#activity li").first()).toContainText("created the group");
  await expect(a.locator("#activity[fx-action]")).toHaveCount(0);
});

test("search shows priced results with currency icons", async () => {
  await a.fill('input[name="q"]', "divine");
  const row = a.locator("#add-results li.item", { hasText: "Divine Orb" });
  await expect(row).toBeVisible();
  const cur = row.locator("img.cur");
  await expect(cur).toHaveAttribute("alt", /^(divine|exalted)$/);
  // Item icons must actually load.
  await expect
    .poll(() => row.locator("img.item-icon").evaluate((i) => i.complete && i.naturalWidth > 0))
    .toBe(true);
});

test("queueing from search updates the board in place", async () => {
  for (const name of ["Divine Orb", "Exalted Orb", "Chaos Orb", "Orb of Alchemy", "Regal Orb"]) {
    await a.fill('input[name="q"]', name);
    const row = a.locator("#add-results li.item", { hasText: name }).first();
    const before = (await queueNames(a)).length;
    await row.getByRole("button", { name: "Queue" }).click();
    await expect(a.locator("#queue-list li.entry")).toHaveCount(before + 1);
  }
  expect(a.url().split("#")[0]).toBe(groupUrl);
  // Prices and the total show currency icons, with the currency as alt text.
  await expect(a.locator("#queue-list .price img.cur")).toHaveCount(5);
  for (const alt of await a.locator("#queue-list .price img.cur").evaluateAll((is) => is.map((i) => i.alt))) {
    expect(["divine", "exalted"]).toContain(alt);
  }
  await expect(a.locator("#queue .price img.cur").first()).toBeVisible();
});

test("move down and move up reorder in place", async () => {
  const before = await queueNames(a);
  await press(queueEntry(a, 0), "Move down");
  await expect(a.locator("#queue-list .entry-name").first()).toHaveText(before[1]);
  await press(queueEntry(a, 1), "Move up");
  await expect(a.locator("#queue-list .entry-name")).toHaveText(before);
});

test("drag-and-drop by the image reorders and saves", async () => {
  await a.waitForFunction(() => !!window.dragula);
  await settle(a);
  await a.evaluate(() => window.scrollTo(0, document.querySelector("#queue").offsetTop - 20));
  const before = await queueNames(a);
  const image = a.locator("#queue-list img.item-icon").first();
  await expect(a.locator("#queue-list .drag-handle").first()).toHaveAttribute("title", "Drag to move");
  await expect(image).toHaveCSS("cursor", "grab");
  // The browser's own image drag would take over the pointer.
  await a.evaluate(() => {
    window.nativeDrags = 0;
    document.addEventListener("dragstart", () => window.nativeDrags++);
  });
  const hb = await image.boundingBox();
  const tb = await queueEntry(a, 2).boundingBox();
  await a.mouse.move(hb.x + hb.width / 2, hb.y + hb.height / 2);
  await a.mouse.down();
  for (let i = 1; i <= 12; i++) {
    await a.mouse.move(
      hb.x + hb.width / 2 + (tb.x + 60 - hb.x - hb.width / 2) * (i / 12),
      hb.y + (tb.y + tb.height * 0.8 - hb.y) * (i / 12),
    );
  }
  await expect(a.locator(".gu-mirror")).toHaveCSS("cursor", "grabbing");
  // The board reorders at once; the save follows. Wait for it before reading the server's copy.
  const saved = a.waitForResponse((r) => r.request().method() === "POST" && /\/entries\/[^/]+\/move$/.test(r.url()));
  await a.mouse.up();
  await saved;
  expect(await a.evaluate(() => window.nativeDrags)).toBe(0);
  await expect(a.locator("#queue-list .entry-name").first()).not.toHaveText(before[0]);
  const after = await queueNames(a);
  expect(after.indexOf(before[0])).toBeGreaterThan(0);
  // Saved on the server, not just moved in the DOM.
  const html = await (await a.context().request.get(groupUrl)).text();
  const list = html.slice(html.indexOf('id="queue-list"'), html.indexOf("</ol>", html.indexOf('id="queue-list"')));
  const served = [...list.matchAll(/class="entry-name" id="[^"]*">([^<]+)</g)].map((m) => m[1]);
  expect(served).toEqual(after);
});

test("edit form loads when opened and saves in place", async () => {
  const entry = queueEntry(a, 0);
  await openEdit(entry);
  const notes = entry.locator('textarea[name="notes"]');
  await expect(notes).toBeVisible();
  await expect(entry.locator('input[name="custom_name"]')).toBeFocused();
  await notes.fill("Buy before reset");
  await entry.getByRole("button", { name: "Save" }).click();
  await expect(queueEntry(a, 0)).toContainText("Buy before reset");
  expect(a.url().split("#")[0]).toBe(groupUrl);
});

test("purchase, to staging, add to queue and undo", async () => {
  const [first, second] = await queueNames(a);
  await press(queueEntry(a, 0), "Purchased");
  await expect(a.locator("#purchased")).toContainText(first);
  await press(queueEntry(a, 0), "To staging");
  await expect(a.locator("#staging")).toContainText(second);
  await press(a.locator("#staging li.entry").first(), "Add to queue");
  await expect(a.locator("#queue-list")).toContainText(second);
  await press(a.locator("#purchased li.entry").first(), "Undo");
  await expect(a.locator("#staging")).toContainText(first);
});

test("remove asks first: dismiss keeps the entry, accept removes it", async () => {
  const count = (await queueNames(a)).length;
  a.once("dialog", (d) => d.dismiss());
  await press(queueEntry(a, 0), "Remove");
  await settle(a);
  await expect(a.locator("#queue-list li.entry")).toHaveCount(count);
  a.once("dialog", (d) => d.accept());
  await press(queueEntry(a, 0), "Remove");
  await expect(a.locator("#queue-list li.entry")).toHaveCount(count - 1);
});

test("only the 5 newest purchases are shown; Show all opens the history", async () => {
  for (let i = 1; i <= 7; i++) {
    await addCustom(a, `Rare ring ${i}`, "Add to queue");
    const row = a.locator("#queue-list li.entry", { hasText: `Rare ring ${i}` });
    await press(row, "Purchased");
    await expect(a.locator("#purchased h2")).toContainText(`Purchased (${i})`);
  }
  await expect(a.locator("#purchased li.entry")).toHaveCount(5);
  await Promise.all([a.waitForURL(/\/purchased$/), a.getByText("Show all 7 purchased items").click()]);
  await expect(a.locator("li.entry")).toHaveCount(7);
  await Promise.all([a.waitForURL(/\/groups\/[^/]+(#purchased)?$/), a.getByText("Back to Raid Shopping").click()]);
  await jsReady(a);
});

let inviteUrl;
test("activity shows the 5 latest; older entries expand on demand", async () => {
  await openMenu(a);
  // By now the group has well over 5 actions.
  await expect(a.locator("#activity > ul.list > li")).toHaveCount(5);
  const more = a.locator('#activity details[data-keep="activity-more"]');
  await expect(more).not.toHaveAttribute("open", "");
  await expect(more.locator("li").first()).toBeHidden();
  await more.locator("summary").click();
  await expect(more.locator("li").first()).toBeVisible();
  await expect(more).toContainText("created the group");
});

test("invite card shows the full link and copies it", async ({ baseURL }) => {
  await openMenu(a);
  // Collapsed until asked for.
  const card = a.locator('#invite details[data-keep="invite"]');
  await expect(card.locator("[data-invite-link]")).toBeHidden();
  await card.locator("summary").click();
  const input = a.locator("[data-invite-link]");
  await expect(input).toHaveValue(new RegExp(`^${baseURL}/invite/[0-9a-f]+$`));
  inviteUrl = await input.inputValue();
  await a.locator("[data-copy-invite]").click();
  await expect(a.locator("[data-copy-invite]")).toHaveText("Copied");
  expect(await a.evaluate(() => navigator.clipboard.readText())).toBe(inviteUrl);
});

test("invite link: register, come back to the invite, join", async () => {
  await b.goto(inviteUrl);
  await expect(b.locator("h1")).toHaveText("Raid Shopping");
  await b.getByRole("link", { name: "Register" }).click();
  await b.fill("#display_name", "Bob");
  await b.fill("#email", `bob${stamp}@example.test`);
  await b.fill("#password", PASSWORD);
  await Promise.all([b.waitForURL(/\/invite\//), b.click("button[type=submit]")]);
  await Promise.all([b.waitForURL(/\/groups\//), b.getByRole("button", { name: "Join group" }).click()]);
  expect(b.url().split("#")[0]).toBe(groupUrl);
  await jsReady(b);
});

test("live: Alice sees Bob join, his item and the activity without reloading", async () => {
  await expect(a.locator("#members")).toContainText("Bob");
  await addCustom(b, "Bob's chest", "Add to queue");
  await expect(b.locator("#queue-list")).toContainText("Bob's chest");
  await expect(a.locator("#queue-list")).toContainText("Bob's chest");
  await expect(a.locator("#activity")).toContainText("Bob");
});

test("live: an open edit form survives an update", async () => {
  const entry = queueEntry(a, 0);
  await openEdit(entry);
  await expect(entry.locator('textarea[name="notes"]')).toBeVisible();
  // The update waits while the pointer is on a tile, so look away first.
  await a.evaluate(() => document.activeElement.blur());
  await a.mouse.move(0, 0);
  await addCustom(b, "Bob's boots", "Stage");
  await expect(a.locator("#staging")).toContainText("Bob's boots");
  await queueEntry(a, 0).hover();
  await expect(queueEntry(a, 0).locator('textarea[name="notes"]')).toBeVisible();
});

test("drag between lists: staging into the queue, then the queue to purchased", async () => {
  // Close the edit form left open above, so both lists fit on screen.
  await a.evaluate(() => {
    document.activeElement && document.activeElement.blur();
    document.querySelectorAll("#board details.edit[open]").forEach((d) => { d.open = false; });
  });
  await settle(a);
  // Seven purchases fold the rail by default, and a folded rail opens over the queue's far edge while dragging: open it first.
  await a.getByRole("button", { name: "Purchased list" }).click();

  // Staging → queue, dropped on the right half of the last entry, so it goes after it.
  await a.evaluate(() => window.scrollTo(0, document.querySelector("#queue").offsetTop - 20));
  const boots = a.locator("#staging-list li.entry", { hasText: "Bob's boots" });
  const queued = await a.locator("#queue-list li.entry").count();
  await dragTo(a, boots.locator("svg.item-icon"), a.locator("#queue-list li.entry", { hasText: "Bob's chest" }));
  await expect(queueEntry(a, queued)).toContainText("Bob's boots");
  await expect(a.locator("#staging-list")).not.toContainText("Bob's boots");
  await settle(a);

  // Queue → purchased.
  const chest = a.locator("#queue-list li.entry", { hasText: "Bob's chest" });
  // Both lists on screen: Dragula doesn't scroll while dragging.
  await chest.evaluate((el) => window.scrollTo(0, el.getBoundingClientRect().top + window.scrollY - 100));
  const bought = a.locator("#purchased-list li.entry").first();
  await expect(bought).toBeInViewport();
  await dragTo(a, chest.locator(".item-icon"), bought);
  await expect(a.locator("#purchased-list")).toContainText("Bob's chest");
  await expect(a.locator("#queue-list")).not.toContainText("Bob's chest");

  // Saved, audited like the buttons, and pushed to Bob.
  await expect(b.locator("#queue-list li.entry").last()).toContainText("Bob's boots");
  await expect(b.locator("#purchased")).toContainText("Bob's chest");
  await expect(a.locator("#activity")).toContainText("promoted an item to the queue");
  await settle(a);
});

test("touch: a swipe on an image scrolls, and a hold without moving changes nothing", async () => {
  await jsReady(b);
  await b.waitForFunction(() => !!window.dragula);
  await settle(b);
  const before = await queueNames(b);
  // The tile grids are short: make sure the page has room to scroll.
  await b.evaluate(() => { document.body.style.paddingBottom = "2000px"; });
  await b.evaluate(() => window.scrollTo(0, document.querySelector("#queue").offsetTop - 130));
  const top = await b.evaluate(() => window.scrollY);
  const image = queueEntry(b, 1).locator(".item-icon");
  await dragTo(b, image, b.locator("#queue h2"), { touch: true, hold: false, straight: true });
  await expect.poll(() => b.evaluate(() => window.scrollY)).toBeGreaterThan(top + 30);
  await b.waitForTimeout(600); // longer than the hold: it must not arm later
  await expect(b.locator(".drag-armed, .gu-mirror")).toHaveCount(0);

  await b.evaluate((y) => window.scrollTo(0, y), top);
  await settle(b);
  const box = await image.boundingBox();
  const cdp = await b.context().newCDPSession(b);
  const point = { x: box.x + box.width / 2, y: box.y + box.height / 2 };
  await cdp.send("Input.dispatchTouchEvent", { type: "touchStart", touchPoints: [point] });
  await expect(b.locator(".drag-armed")).toHaveCount(1);
  await cdp.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
  await cdp.detach();
  await expect(b.locator(".drag-armed, .gu-mirror")).toHaveCount(0);
  expect(await queueNames(b)).toEqual(before);
  // The click that follows a hold is not a tap.
  await expect(b.locator(".tile.open")).toHaveCount(0);

  // The long-press menu is blocked on the image only.
  const menuAllowed = (locator) =>
    locator.evaluate((el) =>
      el.dispatchEvent(new PointerEvent("contextmenu", { bubbles: true, cancelable: true, pointerType: "touch" })),
    );
  expect(await menuAllowed(queueEntry(b, 1).locator(".drag-handle"))).toBe(false);
  expect(await menuAllowed(queueEntry(b, 1).locator(".entry-name"))).toBe(true);
});

test("hold and drag by touch: purchased back to staging undoes the purchase", async () => {
  // Alice only watches: live updates wait while her pointer rests on a tile.
  await a.mouse.move(0, 0);
  // A tablet-width touch screen: the lists are stacked, where a phone shows one at a time.
  const tablet = await b.context().browser().newContext({ viewport: { width: 820, height: 900 }, isMobile: true, hasTouch: true });
  await stubItemImages(tablet);
  await tablet.addCookies(await b.context().cookies());
  const t = await tablet.newPage();
  await t.goto(groupUrl);
  await jsReady(t);
  await t.getByRole("button", { name: "Purchased list" }).tap(); // folded: it has more than 5
  await t.waitForFunction(() => !!window.dragula);
  await settle(t);
  const chest = t.locator("#purchased-list li.entry", { hasText: "Bob's chest" });
  // Both lists on screen: Dragula doesn't scroll while dragging.
  await t.evaluate(() => window.scrollTo(0, document.querySelector("#staging").offsetTop - 10));
  await expect(chest.locator(".item-icon")).toBeInViewport();
  const top = await t.evaluate(() => window.scrollY);
  await dragTo(t, chest.locator(".item-icon"), t.locator("#staging-list li.entry").first(), { touch: true });
  expect(await t.evaluate(() => window.scrollY)).toBe(top);
  await expect(t.locator("#staging-list")).toContainText("Bob's chest");
  await expect(t.locator("#purchased-list")).not.toContainText("Bob's chest");
  await expect(a.locator("#staging-list")).toContainText("Bob's chest");
  expect(await listNames(a, "staging-list")).toEqual(await listNames(t, "staging-list"));
  await tablet.close();
});

test("league: new groups start in the current softcore league; the owner switches it", async () => {
  const badge = (page) => page.locator('.badge[title="Prices are from this league"]');
  // An entry's price: the total is in divine orbs, which scale with the league too, so it can stay put.
  const total = (page) => page.locator("#queue-list .price").first().textContent();
  const queueTotal = (page) => page.locator(".board-bar .price").first().textContent();
  await expect(badge(a)).toHaveText("E2E League");
  await expect(badge(b)).toHaveText("E2E League");
  await openMenu(a);
  const before = await total(a);
  const beforeTotal = (await queueTotal(a)).trim();

  await a.selectOption("#league", "Standard");
  await a.locator('form[action$="/league"]').getByRole("button", { name: "Save" }).click();
  await expect(badge(a)).toHaveText("Standard");
  await jsReady(a);
  await a.mouse.move(0, 0); // the page reloaded under the pointer; live updates wait while it is on a tile
  // The stub prices Standard at a quarter of the challenge league.
  await expect.poll(() => total(a)).not.toBe(before);
  // The bar's total scales with the league's prices (a quarter in Standard).
  await expect.poll(async () => Number((await queueTotal(a)).trim())).toBeCloseTo(Number(beforeTotal) * 0.25, 1);
  // Bob's open page reloads for the new league.
  await expect(badge(b)).toHaveText("Standard");
  await jsReady(b);
  await expect(a.locator("#activity")).toContainText("changed the league");
});

test("stream overlay: only the owner sees it; creating a link shows it once, with a copy button", async ({ baseURL }) => {
  await a.goto(groupUrl);
  await jsReady(a);
  await openMenu(a);
  await expect(a.getByRole("heading", { name: "Stream overlay" })).toBeVisible();
  await expect(b.getByRole("heading", { name: "Stream overlay" })).toHaveCount(0);

  await a.getByRole("button", { name: "Create overlay link" }).click();
  await jsReady(a);
  await openMenu(a);
  const link = a.locator("[data-overlay-link]");
  await expect(link).toHaveValue(new RegExp(`^${baseURL}/overlay/[0-9a-f]{64}$`));
  await expect(a.locator("#overlay")).toContainText("shown only this once");
  const url = await link.inputValue();
  await a.locator("[data-copy-overlay]").click();
  await expect(a.locator("[data-copy-overlay]")).toHaveText("Copied");
  expect(await a.evaluate(() => navigator.clipboard.readText())).toBe(url);

  await a.goto(groupUrl);
  await jsReady(a);
  await openMenu(a);
  await expect(a.locator("[data-overlay-link]")).toHaveCount(0);
  await expect(a.getByRole("button", { name: "Regenerate link" })).toBeAttached();
});

test("live: an update waits while the pointer is on a tile", async () => {
  await queueEntry(a, 0).hover();
  await addCustom(b, "Bob's hat", "Stage");
  await a.waitForTimeout(1500);
  await expect(a.locator("#staging")).not.toContainText("Bob's hat");
  await a.mouse.move(0, 0);
  await expect(a.locator("#staging")).toContainText("Bob's hat");
});

test("phone layout has no horizontal overflow", async () => {
  const overflow = await b.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);
  expect(overflow).toBeLessThanOrEqual(1);
});

test("read-only visitors see the images but can't drag them", async ({ browser }) => {
  await a.context().request.post(`${groupUrl}/visibility`, { form: { visibility: "public" } });
  const visitor = await browser.newContext({ viewport: { width: 1100, height: 900 } });
  await stubItemImages(visitor);
  const v = await visitor.newPage();
  await v.goto(groupUrl);
  await jsReady(v);
  const image = v.locator("#queue-list .item-icon").first();
  await expect(image).toBeVisible();
  await expect(image).toHaveCSS("cursor", "auto");
  await expect(image).toHaveCSS("touch-action", "auto");
  await expect(v.locator(".drag-handle, [title='Drag to move']")).toHaveCount(0);
  const before = await queueNames(v);
  expect(before.length).toBeGreaterThan(1);
  await dragTo(v, image, queueEntry(v, 1));
  expect(await queueNames(v)).toEqual(before);
  await visitor.close();
});

test.describe("without JavaScript", () => {
  /** @type {import('@playwright/test').Page} */ let n;

  test.beforeAll(async ({ browser }) => {
    const plain = await browser.newContext({ javaScriptEnabled: false });
    await stubItemImages(plain);
    n = await plain.newPage();
    await n.goto("/login");
    await n.fill("#email", aliceEmail);
    await n.fill("#password", PASSWORD);
    await Promise.all([n.waitForURL(/\/dashboard$/), n.click("button[type=submit]")]);
  });

  test("entry buttons post and redirect back", async () => {
    await n.goto(groupUrl);
    await expect(n.locator("#queue-list .item-icon").first()).toHaveCSS("cursor", "auto");
    await expect(n.locator("[title='Drag to move']")).toHaveCount(0);
    const before = await queueNames(n);
    await Promise.all([n.waitForURL(/#queue$/), press(queueEntry(n, 0), "Move down")]);
    expect((await queueNames(n)).slice(0, 2)).toEqual([before[1], before[0]]);
  });

  test("activity and edit open as their own pages", async () => {
    await n.goto(groupUrl);
    await Promise.all([n.waitForURL(/\/activity$/), n.getByRole("link", { name: "Show activity" }).click()]);
    await expect(n.locator("#activity")).toContainText("Bob");
    await n.goto(groupUrl);
    const entry = queueEntry(n, 0);
    await openEdit(entry);
    await Promise.all([n.waitForURL(/\/edit$/), entry.getByRole("link", { name: "Open the edit form" }).click()]);
    await n.fill('textarea[name="notes"]', "Edited without JS");
    await Promise.all([n.waitForURL(/#queue$/), n.getByRole("button", { name: "Save" }).click()]);
    await expect(n.locator("#queue-list")).toContainText("Edited without JS");
  });
});
