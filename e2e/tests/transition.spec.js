// Chrome aborts a view transition whose DOM update is slow and rejects its promises;
// the swap must still be followed by fx:swapped, with no page error (fixi alone skips it).
const { test, expect } = require("@playwright/test");
const { jsLoaded } = require("../js-loaded");
const { stubItemImages } = require("../item-images");

test("an aborted view transition still swaps, clears the form and raises no page error", async ({ browser }) => {
  const context = await browser.newContext({ viewport: { width: 1400, height: 900 } });
  await stubItemImages(context);
  // A stub, since Chrome only aborts when its frames are slow: the callback runs late and every promise but its own rejects.
  await context.addInitScript(() => {
    document.startViewTransition = (update) => {
      const abort = () => Promise.reject(new DOMException("Transition was aborted because of timeout in DOM update", "TimeoutError"));
      const updateCallbackDone = new Promise((done) => setTimeout(() => done(update()), 400));
      return { ready: abort(), finished: abort(), updateCallbackDone };
    };
  });
  const page = await context.newPage();
  const problems = [];
  page.on("pageerror", (e) => problems.push(e.message));
  await page.goto("/register");
  await page.fill("#display_name", "Aborter");
  await page.fill("#email", `abort${Date.now()}@example.test`);
  await page.fill("#password", "password123");
  await Promise.all([page.waitForURL(/\/dashboard$/), page.click("button[type=submit]")]);
  await page.fill('input[name="name"]', "Aborts");
  await Promise.all([page.waitForURL(/\/groups\//), page.click('form[action="/groups"] button[type=submit]')]);
  await jsLoaded(page);

  await page.focus('input[name="q"]');
  await page.evaluate(() => { document.querySelector("#add details.edit").open = true; });
  await page.fill("#custom_name", "Slow swap");
  await page.locator("#add").getByRole("button", { name: "Add to queue" }).click();
  await expect(page.locator("#queue-list")).toContainText("Slow swap");
  await expect(page.locator("#custom_name")).toHaveValue("");
  expect(problems).toEqual([]);
  await context.close();
});
