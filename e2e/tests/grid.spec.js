// Dragging in a wrapping tile grid: dropping in the empty space after the
// last tile appends, whatever row it is on.
const { test, expect } = require("@playwright/test");
const { stubItemImages } = require("../item-images");

test("dropping in the space after the last tile moves the entry to the end", async ({ browser }) => {
  const context = await browser.newContext({ viewport: { width: 1000, height: 900 } });
  await stubItemImages(context);
  const page = await context.newPage();
  await page.goto("/register");
  await page.fill("#display_name", "Gridder");
  await page.fill("#email", `grid${Date.now()}@example.test`);
  await page.fill("#password", "password123");
  await Promise.all([page.waitForURL(/\/dashboard$/), page.click("button[type=submit]")]);
  await page.fill('input[name="name"]', "Grid");
  await Promise.all([page.waitForURL(/\/groups\//), page.click('form[action="/groups"] button[type=submit]')]);
  const url = page.url().split("#")[0];
  const names = ["T1", "T2", "T3", "T4", "T5", "T6", "T7", "T8"];
  for (const name of names) {
    await page.request.post(`${url}/entries`, { form: { custom_name: name, destination: "queue" } });
  }
  await page.goto(url);
  await page.waitForFunction(() => !!window.dragula);
  await expect(page.locator("#queue-list .drag-handle").first()).toHaveAttribute("title", "Drag to move");
  // The activity log loads after first paint with a view transition, whose overlay takes pointer input until it ends.
  await expect(page.locator("#activity > ul.list")).toBeAttached();
  await page.waitForFunction(() => document.getAnimations().length === 0);

  const list = page.locator("#queue-list");
  const order = () => list.locator("li.entry .entry-name").allTextContents();
  expect(await order()).toEqual(names);

  // The second row holds T7 and T8 only; drop well to the right of T8.
  const icon = await list.locator("li.entry").first().locator(".tile-icon").boundingBox();
  const last = await list.locator("li.entry").nth(7).boundingBox();
  const to = { x: last.x + last.width * 3.5, y: last.y + last.height / 2 };
  await page.mouse.move(icon.x + icon.width / 2, icon.y + icon.height / 2);
  await page.mouse.down();
  for (let i = 1; i <= 12; i++) {
    await page.mouse.move(
      icon.x + icon.width / 2 + (to.x - icon.x - icon.width / 2) * (i / 12),
      icon.y + icon.height / 2 + (to.y - icon.y - icon.height / 2) * (i / 12),
    );
  }
  const saved = page.waitForResponse((r) => r.request().method() === "POST" && /\/entries\/[^/]+\/move$/.test(r.url()));
  await page.mouse.up();
  await saved; // the board reorders at once; the save follows
  const moved = [...names.slice(1), "T1"];
  await expect.poll(order).toEqual(moved);

  // Saved on the server.
  await page.reload();
  expect(await order()).toEqual(moved);
  await context.close();
});
