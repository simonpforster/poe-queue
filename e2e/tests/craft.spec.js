// Craft versus buy for 21/20 gems (ADR 0011): the price check panel, with
// and without JavaScript, and the note a queue entry gets once its trade
// price arrives. Trade listings come from the stub (stub-pricing.js).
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
  // The gem's image, from its trade listings.
  await expect(result.locator("h2 img.item-icon")).toHaveAttribute(
    "src",
    "https://web.poecdn.com/gen/image/Spark.png",
  );
  // 3000 - 2354 = 646 exalted ≈ 2.15 divine saved.
  await expect(result.locator(".verdict")).toContainText("Craft it");
  await expect(result.locator(".verdict")).toContainText("2.15");
  await expect(result).toContainText("3 listed");
  expect(page.url()).toMatch(/\/items$/); // swapped in place
  await expect(result.getByRole("link", { name: /Listings on trade/ })).toHaveAttribute(
    "href",
    /\/trade2\/search\/poe2\/E2E%20League\/Spark$/,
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
  await expect(page.locator("#gem-craft .verdict")).toContainText("Buy it");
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
  await expect(note).toContainText("craft ~7.85");
  await expect(note.locator("strong")).toHaveText("buy");
  // The tile says so too, on its image.
  await expect(page.locator("#queue-list li").filter({ hasText: "Arc 21/20" }).locator(".mp")).toHaveText("buy");

  // The entry is valued at the market price, and counts in the total.
  const arc = page.locator("#queue-list li").filter({ hasText: "Arc 21/20" });
  await expect(arc.locator(".price").first()).toHaveText(/^\s*5\s*$/);
  await expect(arc.locator(".price img").first()).toHaveAttribute("alt", "divine");
  await expect(page.locator(".board-bar")).toContainText("Total 5");

  // Nobody sells Herald of Ice, so it falls back to the expected craft cost.
  await page.focus('input[name="q"]'); // the add dropdown shows while focus is in it
  await page.evaluate(() => { document.querySelector("#add details.edit").open = true; });
  await page.fill("#custom_name", "Herald of Ice 21/20");
  await page.locator("#add").getByRole("button", { name: "Add to queue" }).click();
  await expect(page.locator("#custom_name")).toHaveValue(""); // the form clears once the entry is in
  const herald = page.locator("#queue-list li").filter({ hasText: "Herald of Ice 21/20" });
  await expect(herald.locator(".gem-craft")).toContainText("Nobody is selling one");
  await expect(herald.locator(".price").first()).toHaveText(/^\s*~\d/);
  await expect(herald.locator(".price").first()).toHaveAttribute("title", /expected craft cost/);
  // Nobody sells it, so no listing gives it an image: it shows a gem icon.
  await expect(herald.locator("img.item-icon")).toHaveCount(0);
  await expect(herald.locator("svg.item-icon use")).toHaveAttribute("href", /item-icons\.svg\?v=\w+#gem$/);

  // Gem entries show the gem's image from their trade listings.
  await page.focus('input[name="q"]'); // the add dropdown shows while focus is in it
  await page.evaluate(() => { document.querySelector("#add details.edit").open = true; });
  await page.fill("#custom_name", "Spark 21/20");
  await page.locator("#add").getByRole("button", { name: "Add to queue" }).click();
  await expect(page.locator("#custom_name")).toHaveValue(""); // the form clears once the entry is in
  const spark = page.locator("#queue-list li").filter({ hasText: "Spark 21/20" });
  await expect(spark.locator("img.item-icon")).toHaveAttribute(
    "src",
    "https://web.poecdn.com/gen/image/Spark.png",
  );
  await expect(arc.locator("img.item-icon")).toHaveAttribute(
    "src",
    "https://web.poecdn.com/gen/image/Arc.png",
  );

  // Once bought, the entry keeps its image and price, without the advice.
  const sparkPrice = (await spark.locator(".price").first().textContent()).trim();
  expect(sparkPrice).toMatch(/\d/);
  await press(spark, "Purchased");
  const bought = page.locator("#purchased-list li").filter({ hasText: "Spark 21/20" });
  await expect(bought.locator("img.item-icon")).toHaveAttribute(
    "src",
    "https://web.poecdn.com/gen/image/Spark.png",
  );
  await expect(bought.locator(".price").first()).toHaveText(sparkPrice);
  await expect(bought.locator(".gem-craft")).toHaveCount(0);

  await arc.hover();
  await note.first().getByRole("link", { name: "details" }).click();
  await expect(page).toHaveURL(/\/items\?gem=Arc&league=E2E%20League#craft$/);
  await expect(page.locator("#gem-craft .verdict")).toContainText("Buy it");
});
