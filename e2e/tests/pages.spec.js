// The pages outside the board share its look; on a phone none of them may scroll sideways,
// not even with the longest names, and the forms keep usable fields.
const { test, expect } = require("@playwright/test");
const { stubItemImages } = require("../item-images");

const LONG = "W".repeat(64);
const LINK = "https://www.pathofexile.com/trade2/search/poe2/Standard/abc";

test.beforeAll(async ({ request }) => {
  await expect
    .poll(async () => (await request.get("/items?q=divine")).text(), { timeout: 30_000 })
    .toContain("Divine Orb");
});

test("the other pages fit a phone, with the longest names, and keep their fields usable", async ({ browser }) => {
  const context = await browser.newContext({ viewport: { width: 320, height: 800 } });
  await stubItemImages(context);
  const page = await context.newPage();
  await page.goto("/register");
  await page.fill("#display_name", LONG);
  await page.fill("#email", `pages${Date.now()}@example.test`);
  await page.fill("#password", "password123");
  await Promise.all([page.waitForURL(/\/dashboard$/), page.click("button[type=submit]")]);
  await page.fill('input[name="name"]', LONG);
  await Promise.all([page.waitForURL(/\/groups\//), page.click('form[action="/groups"] button[type=submit]')]);
  const url = page.url().split("#")[0];
  const added = await page.request.post(`${url}/entries`, {
    form: { custom_name: LONG, destination: "queue", notes: LONG, trade_link: LINK },
  });
  expect(added.ok()).toBe(true);
  await page.goto(url);
  const editPath = await page.locator('a[href$="/edit"]').first().getAttribute("href");
  const historyPath = await page.locator('a[href$="/history"]').first().getAttribute("href");

  for (const path of ["/login", "/register", "/dashboard", "/items?q=divine", `${url}/activity`, `${url}/purchased`, editPath, historyPath]) {
    await page.goto(path);
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), path).toBe(true);
  }
  await page.goto("/dashboard");
  expect((await page.locator("#group_name").boundingBox()).width).toBeGreaterThan(150);
  await page.goto("/items?q=divine");
  await expect(page.locator(".item-grid li").first()).toBeVisible();
  expect((await page.locator('input[name="q"]').boundingBox()).width).toBeGreaterThan(150);
  await page.locator("#craft summary").click();
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
  await context.close();
});
