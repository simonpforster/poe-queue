// Entries priced from their trade link (ADR 0012): the median of the 5
// cheapest instant buyout listings of the linked search, counted in the
// queue total, and a clear note for links that give no price. Listings come
// from the stub (stub-pricing.js).
const zlib = require("zlib");
const { test, expect } = require("@playwright/test");
const { jsLoaded } = require("../js-loaded");
const { openEdit } = require("../tiles");
const { stubItemImages } = require("../item-images");

const PASSWORD = "password123";

test.beforeEach(({ context }) => stubItemImages(context));

/** A trade site search link whose id holds `query`, as the site's do. */
function tradeLink(query, league = "E2E League") {
  const id = zlib.gzipSync(JSON.stringify(query)).toString("base64url");
  return `https://www.pathofexile.com/trade2/search/poe2/${encodeURIComponent(league)}/${id}`;
}

test.beforeAll(async ({ request }) => {
  await expect
    .poll(async () => (await request.get("/items?q=vaal")).text(), { timeout: 30_000 })
    .toContain("Vaal Orb");
});

async function jsReady(page) {
  await jsLoaded(page);
  await page.waitForFunction(() => document.readyState === "complete");
}

async function addEntry(page, name, link) {
  await page.focus('input[name="q"]'); // the add dropdown shows while focus is in it
  await page.evaluate(() => { document.querySelector("#add details.edit").open = true; });
  await page.fill("#custom_name", name);
  await page.fill("#trade_link", link);
  // The form clears once the add's response is swapped in, so wait for the response first.
  await Promise.all([
    page.waitForResponse((r) => r.request().method() === "POST" && r.url().endsWith("/entries")),
    page.locator("#add").getByRole("button", { name: "Add to queue" }).click(),
  ]);
  await expect(page.locator("#custom_name")).toHaveValue("");
  return page.locator("#queue-list li").filter({ hasText: name });
}

test("an entry with a trade link is priced from its instant buyout listings", async ({ page }) => {
  const problems = [];
  page.on("pageerror", (e) => problems.push(e.message));
  const stamp = Date.now();
  await page.goto("/register");
  await page.fill("#display_name", "Trader");
  await page.fill("#email", `trader${stamp}@example.test`);
  await page.fill("#password", PASSWORD);
  await Promise.all([page.waitForURL(/\/dashboard$/), page.click("button[type=submit]")]);
  await page.fill('input[name="name"]', "Trade Group");
  await Promise.all([page.waitForURL(/\/groups\//), page.click('form[action="/groups"] button[type=submit]')]);
  await jsReady(page);

  // Saved with "any" status: the app still asks for instant buyout only.
  const ring = await addEntry(
    page,
    "Sapphire Ring (ES)",
    tradeLink({ status: { option: "any" }, type: "Sapphire Ring" }),
  );
  // The search runs in the background; the live board updates when it lands.
  await expect(ring.locator(".price").first()).toHaveText(/^\s*2\s*$/);
  await expect(ring.locator(".price img").first()).toHaveAttribute("alt", "divine");
  await expect(ring.locator(".price").first()).toHaveAttribute("title", /instant buyout listings/);
  await ring.hover();
  await expect(ring.getByRole("link", { name: /trade/ })).toBeVisible();
  await expect(page.locator(".board-bar")).toContainText("Total 2");

  // The card draws its price history (ADR 0016) once it has been hovered for
  // a moment; each search left a point behind. A live update that replaces
  // the board starts over, so retry from outside the tile.
  await expect(async () => {
    await page.mouse.move(0, 0);
    await ring.hover();
    await expect(ring.locator(".pchart svg")).toBeAttached({ timeout: 1500 });
  }).toPass();
  await expect(ring.locator(".pchart figcaption")).toContainText("now 2");

  // Only the image drags: buttons and links keep their own clicks.
  await page.waitForFunction(() => !!window.dragula);
  await ring.hover();
  const button = await ring.getByRole("button", { name: "Purchased" }).boundingBox();
  await page.mouse.move(button.x + 5, button.y + 5);
  await page.mouse.down();
  await page.mouse.move(button.x + 5, button.y + 80, { steps: 5 });
  await expect(page.locator(".gu-mirror")).toHaveCount(0);
  await page.mouse.up();
  await page.context().route("https://www.pathofexile.com/**", (route) => route.fulfill({ body: "trade site" }));
  await ring.hover();
  const [site] = await Promise.all([
    page.waitForEvent("popup"),
    ring.getByRole("link", { name: /trade/ }).click(),
  ]);
  await site.close();

  // Links that give no price say why, and count as unpriced.
  const notSearch = await addEntry(page, "Ninja link", "https://poe.ninja/poe2/economy");
  await expect(notSearch.locator(".trade-note")).toHaveText("not a trade site search, so not priced");
  const unreadable = await addEntry(
    page,
    "Old search",
    "https://www.pathofexile.com/trade2/search/poe2/E2E%20League/Ab3LSL5Fq",
  );
  await expect(unreadable.locator(".trade-note")).toHaveText("search expired or unreadable: no price");
  const rejected = await addEntry(page, "Removed search", tradeLink({ type: "Removed Item" }));
  await expect(rejected.locator(".trade-note")).toHaveText("search expired or unreadable: no price");
  const inPerson = await addEntry(page, "Ruby Ring", tradeLink({ type: "Ruby Ring" }));
  await expect(inPerson.locator(".trade-note")).toHaveText("no instant buyout listings");
  await expect(page.locator(".board-bar")).toContainText("Total 2");
  await expect(page.locator(".board-bar")).toContainText("+ 4 unpriced");

  // Without a listing the entry shows its kind, or a placeholder; the sprite
  // draws in rows pushed over the live socket too.
  const kind = (entry) => entry.locator("svg.item-icon use");
  await expect(kind(inPerson)).toHaveAttribute("href", /#ring$/);
  await expect(kind(notSearch)).toHaveAttribute("href", /#unknown$/);
  await expect
    .poll(() => kind(inPerson).evaluate((use) => use.getBoundingClientRect().width))
    .toBeGreaterThan(0);

  // Entries show the listed item's image, and the unique's name when theirs
  // doesn't say it.
  await expect(ring.locator("img.item-icon")).toHaveAttribute(
    "src",
    "https://web.poecdn.com/gen/image/Sapphire%20Ring.png",
  );
  await expect(ring).not.toContainText("Doom Loop"); // rare names are random
  const belt = await addEntry(page, "Chase belt", tradeLink({ type: "Heavy Belt" }));
  await expect(belt.locator("img.item-icon")).toHaveAttribute(
    "src",
    "https://web.poecdn.com/gen/image/Heavy%20Belt.png",
  );
  await expect(belt.locator(".entry-main")).toContainText("Headhunter");
  await expect
    .poll(() => belt.locator("img.item-icon").evaluate((img) => img.naturalWidth))
    .toBeGreaterThan(0);

  // Once found, an image outlives the link it came from.
  await openEdit(ring);
  await ring.locator('input[name="trade_link"]').fill("");
  await ring.getByRole("button", { name: "Save" }).click();
  await expect(ring.getByRole("link", { name: /trade/ })).toHaveCount(0);
  await expect(ring.locator("img.item-icon")).toHaveAttribute(
    "src",
    "https://web.poecdn.com/gen/image/Sapphire%20Ring.png",
  );
  expect(problems).toEqual([]);
});

test("trade link prices render without JavaScript", async ({ browser }) => {
  const context = await browser.newContext({ javaScriptEnabled: false });
  const page = await context.newPage();
  const stamp = Date.now();
  await page.goto("/register");
  await page.fill("#display_name", "Plain");
  await page.fill("#email", `plain${stamp}@example.test`);
  await page.fill("#password", PASSWORD);
  await Promise.all([page.waitForURL(/\/dashboard$/), page.click("button[type=submit]")]);
  await page.fill('input[name="name"]', "Plain Group");
  await Promise.all([page.waitForURL(/\/groups\//), page.click('form[action="/groups"] button[type=submit]')]);
  await page.focus('input[name="q"]');
  await page.locator("#add details.edit summary").click();
  await page.fill("#custom_name", "Plain Ring");
  await page.fill("#trade_link", tradeLink({ type: "Sapphire Ring" }));
  await page.locator("#add").getByRole("button", { name: "Add to queue" }).click();
  await expect(page.locator("#custom_name")).toHaveValue(""); // the form clears once the entry is in
  const ring = page.locator("#queue-list li").filter({ hasText: "Plain Ring" });
  await expect(ring).toBeVisible();
  // The search finishes in the background; a reload shows the cached price.
  await expect(async () => {
    await page.reload();
    await expect(ring.locator(".price").first()).toHaveText(/^\s*2\s*$/, { timeout: 1000 });
  }).toPass();
  await context.close();
});
