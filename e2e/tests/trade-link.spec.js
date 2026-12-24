// Entries priced from their trade link by poe-trade-tracker (ADR 0018): the
// median of the 5 cheapest instant buyout listings of the linked search,
// counted in the queue total, and a clear note for links that give no price.
// The stub (stub-pricing.js) stands in for the tracker.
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
  // The tracker is asked in the background; the live board updates when it answers.
  await expect(ring.locator(".price").first()).toHaveText(/^\s*2\s*$/);
  await expect(ring.locator(".price img").first()).toHaveAttribute("alt", "divine");
  await expect(ring.locator(".price").first()).toHaveAttribute("title", /instant buyout listings/);
  await expect(ring.locator("svg.item-icon use")).toHaveAttribute("href", /#ring$/);
  await ring.hover();
  await expect(ring.getByRole("link", { name: /trade/ })).toBeVisible();
  await expect(page.locator(".board-bar")).toContainText("Total 2");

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

  // The cheapest listing's image and a unique's name come with the price (the kind's icon
  // may show first, or not at all if the tracker answers at once).
  const belt = await addEntry(page, "Chase belt", tradeLink({ type: "Heavy Belt" }));
  await expect(belt.locator(".price").first()).toBeVisible();
  await expect(belt).toContainText("Headhunter");
  await expect(belt.locator("img.item-icon")).toHaveAttribute("src", /\/listed\/Headhunter\.png$/, { timeout: 30_000 });
  await openEdit(ring);
  await ring.locator('input[name="trade_link"]').fill("");
  await ring.getByRole("button", { name: "Save" }).click();
  await expect(ring.getByRole("link", { name: /trade/ })).toHaveCount(0);
  expect(problems).toEqual([]);
});

test("a link entry's card chart and history page are drawn from the tracker's history", async ({ page }) => {
  const problems = [];
  page.on("pageerror", (e) => problems.push(e.message));
  const stamp = Date.now();
  await page.goto("/register");
  await page.fill("#display_name", "Charter");
  await page.fill("#email", `charter${stamp}@example.test`);
  await page.fill("#password", PASSWORD);
  await Promise.all([page.waitForURL(/\/dashboard$/), page.click("button[type=submit]")]);
  await page.fill('input[name="name"]', "Chart Group");
  await Promise.all([page.waitForURL(/\/groups\//), page.click('form[action="/groups"] button[type=submit]')]);
  await jsReady(page);

  const ring = await addEntry(page, "Chart Ring", tradeLink({ type: "Sapphire Ring" }));
  await expect(ring.locator(".price").first()).toHaveText(/^\s*2\s*$/);
  // The board carries only a link; the chart is fetched when the card opens.
  await ring.hover();
  const chart = ring.locator(".pchart");
  await expect(chart.locator("svg")).toBeVisible();
  await expect(chart).toContainText("now 2");
  await expect(chart).toContainText("div");
  await Promise.all([page.waitForURL(/\/history$/), chart.getByRole("link", { name: "history" }).click()]);
  await expect(page.getByRole("heading", { name: "Price history of Chart Ring" })).toBeVisible();
  await expect(page.locator(".pchart-wide svg")).toBeVisible();
  await expect(page.locator(".pc-table")).toContainText("Median (div)");
  expect(problems).toEqual([]);
});

test("a lineage support's card chart is drawn from the catalogue's history", async ({ page }) => {
  const problems = [];
  page.on("pageerror", (e) => problems.push(e.message));
  const stamp = Date.now();
  await page.goto("/register");
  await page.fill("#display_name", "Lineage");
  await page.fill("#email", `lineage${stamp}@example.test`);
  await page.fill("#password", PASSWORD);
  await Promise.all([page.waitForURL(/\/dashboard$/), page.click("button[type=submit]")]);
  await page.fill('input[name="name"]', "Lineage Group");
  await Promise.all([page.waitForURL(/\/groups\//), page.click('form[action="/groups"] button[type=submit]')]);
  await jsReady(page);

  await page.fill('input[name="q"]', "beastrite");
  const row = page.locator("#add-results li.item", { hasText: "Einhar's Beastrite" }).first();
  await row.getByRole("button", { name: "Queue" }).click();
  const gem = page.locator("#queue-list li.entry").filter({ hasText: "Einhar's Beastrite" });
  await expect(gem).toHaveCount(1);
  await gem.hover();
  const chart = gem.locator(".pchart");
  await expect(chart.locator("svg")).toBeVisible();
  await expect(chart).toContainText("now 150");
  await Promise.all([page.waitForURL(/\/history$/), chart.getByRole("link", { name: "history" }).click()]);
  await expect(page.getByRole("heading", { name: "Price history of Einhar's Beastrite" })).toBeVisible();
  await expect(page.locator(".pchart-wide svg")).toBeVisible();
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
  // The tracker answers in the background; a reload shows its price.
  await expect(async () => {
    await page.reload();
    await expect(ring.locator(".price").first()).toHaveText(/^\s*2\s*$/, { timeout: 1000 });
  }).toPass();
  await context.close();
});
