// The pages outside the board share its look; on a phone none of them may scroll sideways
// and the forms keep usable fields.
const { test, expect } = require("@playwright/test");
const { stubItemImages } = require("../item-images");

test("the other pages fit a phone and keep their fields usable", async ({ browser }) => {
  const context = await browser.newContext({ viewport: { width: 320, height: 800 } });
  await stubItemImages(context);
  const page = await context.newPage();
  await page.goto("/register");
  await page.fill("#display_name", "Phoney");
  await page.fill("#email", `pages${Date.now()}@example.test`);
  await page.fill("#password", "password123");
  await Promise.all([page.waitForURL(/\/dashboard$/), page.click("button[type=submit]")]);
  await page.fill('input[name="name"]', "Phones");
  await Promise.all([page.waitForURL(/\/groups\//), page.click('form[action="/groups"] button[type=submit]')]);
  const url = page.url().split("#")[0];
  const added = await page.request.post(`${url}/entries`, { form: { custom_name: "Doom Visor", destination: "queue", notes: "x" } });
  expect(added.ok()).toBe(true);
  await page.goto(url);
  const editPath = await page.locator('a[href$="/edit"]').first().getAttribute("href");

  for (const path of ["/login", "/register", "/dashboard", "/items?q=divine", `${url}/activity`, `${url}/purchased`, editPath]) {
    await page.goto(path);
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), path).toBe(true);
  }
  await page.goto("/dashboard");
  expect((await page.locator("#group_name").boundingBox()).width).toBeGreaterThan(150);
  await page.goto("/items?q=divine");
  expect((await page.locator('input[name="q"]').boundingBox()).width).toBeGreaterThan(150);
  await context.close();
});
