// Craft versus buy for 21/20 gems (ADR 0011): the price check panel, with
// and without JavaScript, and the note a queue entry gets once its price
// arrives. Prices, images and a gem's kind come from the stand-in tracker
// (stub-pricing.js). A gem whose kind (skill or spirit) isn't known yet has a
// buy price and no craft cost (ADR 0018); the kind is read once a price shows
// a listing, a sync later.
const { test, expect } = require("@playwright/test");
const { jsLoaded } = require("../js-loaded");
const { press } = require("../tiles");
const { stubItemImages } = require("../item-images");

const PASSWORD = "password123";

test.beforeEach(({ context }) => stubItemImages(context));

test.beforeAll(async ({ request }) => {
  await expect
    .poll(async () => (await request.get("/items?q=vaal")).text(), { timeout: 30_000 })
    .toContain("Vaal Orb");
});

/** fixi and app.js load after first paint; wait until they're running. */
async function jsReady(page) {
  await jsLoaded(page);
  await page.waitForFunction(() => document.readyState === "complete");
}

test("price check compares crafting a 21/20 gem with buying one", async ({ page }) => {
  const problems = [];
  page.on("pageerror", (e) => problems.push(e.message));
  await page.goto("/items");
  await jsReady(page);
  const panel = page.locator("#craft");
  await panel.locator("summary").click();
  await panel.getByLabel("Gem name").fill("spark");
  await panel.getByRole("button", { name: "Compare" }).click();

  const result = page.locator("#gem-craft");
  await expect(result.locator("h2")).toContainText("Spark 21/20");
  // Nothing is known of it yet: no image, and no craft cost without its kind.
  await expect(result.locator("h2 img.item-icon")).toHaveCount(0);
  await expect(result).toContainText("Craft cost unknown");
  // The tracker registers the gem on the first look; its price arrives with the next sync.
  await expect(async () => {
    await panel.getByRole("button", { name: "Compare" }).click();
    await expect(result).toContainText("3 listed", { timeout: 2000 });
  }).toPass({ timeout: 30_000 });
  // Its kind is read a sync later: then the craft cost and the verdict show, with the listing's image.
  await expect(async () => {
    await panel.getByRole("button", { name: "Compare" }).click();
    await expect(result.locator(".verdict")).toHaveCount(1, { timeout: 2000 });
    await expect(result).not.toContainText("Craft cost unknown", { timeout: 2000 });
    await expect(result.locator("h2 img.item-icon")).toHaveCount(1, { timeout: 2000 });
  }).toPass({ timeout: 30_000 });
  expect(page.url()).toMatch(/\/items$/); // swapped in place
  await expect(result.getByRole("link", { name: /Listings on trade/ })).toHaveAttribute(
    "href",
    /\/trade2\/search\/poe2\/E2E%20League\?q=/,
  );

  // The panel follows the league picked for the search.
  await page.locator("#league").selectOption("HC E2E League");
  await panel.getByRole("button", { name: "Compare" }).click();
  await expect(result.getByRole("link", { name: /Listings on trade/ })).toHaveAttribute(
    "href",
    /HC%20E2E%20League/,
  );

  await panel.getByLabel("Gem name").fill("Not A Gem");
  await panel.getByRole("button", { name: "Compare" }).click();
  await expect(result).toContainText("The trade site has no gem called");
  expect(problems).toEqual([]);
});

test("the panel works without JavaScript", async ({ browser }) => {
  const context = await browser.newContext({ javaScriptEnabled: false });
  const page = await context.newPage();
  await page.goto("/items");
  await page.locator("#craft summary").click();
  await page.getByLabel("Gem name").fill("Arc");
  await page.getByRole("button", { name: "Compare" }).click();
  await expect(page).toHaveURL(/\/items\?gem=Arc&league=/);
  await expect(page.locator("#craft")).toHaveAttribute("open", "");
  await expect(async () => {
    await page.reload();
    await expect(page.locator("#gem-craft")).toContainText("1 listed", { timeout: 2000 });
  }).toPass({ timeout: 30_000 });
  await context.close();
});

test("a 21/20 gem in the queue shows craft versus buy once priced", async ({ page }) => {
  const stamp = Date.now();
  await page.goto("/register");
  await page.fill("#display_name", "Crafter");
  await page.fill("#email", `crafter${stamp}@example.test`);
  await page.fill("#password", PASSWORD);
  await Promise.all([page.waitForURL(/\/dashboard$/), page.click("button[type=submit]")]);
  await page.fill('input[name="name"]', "Gem Group");
  await Promise.all([page.waitForURL(/\/groups\//), page.click('form[action="/groups"] button[type=submit]')]);
  await jsReady(page);

  await page.focus('input[name="q"]'); // the add dropdown shows while focus is in it
  await page.evaluate(() => { document.querySelector("#add details.edit").open = true; });
  await page.fill("#custom_name", "Arc 21/20");
  await page.locator("#add").getByRole("button", { name: "Add to queue" }).click();
  await expect(page.locator("#custom_name")).toHaveValue(""); // the form clears once the entry is in

  // The trade search runs in the background; the live board updates when it lands.
  const note = page.locator("#queue-list .gem-craft");
  await expect(note).toContainText("buy 5");
  // Its kind is read a sync after its price: then there is a craft cost, and the listing's image.
  await expect(note).toContainText("craft ~7.85", { timeout: 30_000 });

  // The entry is valued at the market price, and counts in the total.
  const arc = page.locator("#queue-list li").filter({ hasText: "Arc 21/20" });
  await expect(arc.locator(".price").first()).toHaveText(/^\s*5\s*$/);
  await expect(arc.locator(".price img").first()).toHaveAttribute("alt", "divine");
  await expect(arc.locator("img.item-icon")).toHaveAttribute("src", /\/gems\/Arc\.png$/, { timeout: 30_000 });
  await expect(page.locator(".board-bar")).toContainText("Total 5");

  // Nobody sells Herald of Ice, so it has no price and says why.
  await page.focus('input[name="q"]'); // the add dropdown shows while focus is in it
  await page.evaluate(() => { document.querySelector("#add details.edit").open = true; });
  await page.fill("#custom_name", "Herald of Ice 21/20");
  await page.locator("#add").getByRole("button", { name: "Add to queue" }).click();
  await expect(page.locator("#custom_name")).toHaveValue(""); // the form clears once the entry is in
  const herald = page.locator("#queue-list li").filter({ hasText: "Herald of Ice 21/20" });
  await expect(herald.locator(".gem-craft")).toContainText("Nobody is selling one");
  // No listing gives a gem an image: it shows a gem icon.
  await expect(herald.locator("img.item-icon")).toHaveCount(0);
  await expect(herald.locator("svg.item-icon use")).toHaveAttribute("href", /item-icons\.svg\?v=\w+#gem$/);

  await page.focus('input[name="q"]'); // the add dropdown shows while focus is in it
  await page.evaluate(() => { document.querySelector("#add details.edit").open = true; });
  await page.fill("#custom_name", "Spark 21/20");
  await page.locator("#add").getByRole("button", { name: "Add to queue" }).click();
  await expect(page.locator("#custom_name")).toHaveValue(""); // the form clears once the entry is in
  const spark = page.locator("#queue-list li").filter({ hasText: "Spark 21/20" });
  await expect(spark.locator(".price img").first()).toBeVisible();

  // Once bought, the entry keeps its image and price, without the advice.
  const sparkPrice = (await spark.locator(".price").first().textContent()).trim();
  expect(sparkPrice).toMatch(/\d/);
  await press(spark, "Purchased");
  const bought = page.locator("#purchased-list li").filter({ hasText: "Spark 21/20" });
  await expect(bought.locator(".price").first()).toHaveText(sparkPrice);
  await expect(bought.locator(".gem-craft")).toHaveCount(0);

  await arc.hover();
  await note.first().getByRole("link", { name: "details" }).click();
  await expect(page).toHaveURL(/\/items\?gem=Arc&league=E2E%20League#craft$/);
  await expect(page.locator("#gem-craft")).toContainText("1 listed");
});
