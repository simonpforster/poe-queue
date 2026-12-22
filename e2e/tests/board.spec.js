// The board's layout: rails that fold away on wide screens (and stay folded
// across reloads), tabs on phones, a bar that stays in view, and a card that
// opens upward near the bottom of the window.
const { test, expect } = require("@playwright/test");
const { stubItemImages } = require("../item-images");

test.describe.configure({ mode: "serial" });

let browserRef;
let cookies;
let url;

async function open(viewport, extra = {}) {
  const context = await browserRef.newContext({ viewport, ...extra });
  await stubItemImages(context);
  await context.addCookies(cookies);
  const page = await context.newPage();
  await page.goto(url);
  await expect(page.locator("html.js")).toHaveCount(1);
  await page.waitForFunction(() => !!window.dragula);
  await expect(page.locator("#activity > ul.list")).toBeVisible();
  await page.waitForFunction(() => document.getAnimations().length === 0);
  return page;
}

test.beforeAll(async ({ browser }) => {
  browserRef = browser;
  const context = await browser.newContext({ viewport: { width: 1400, height: 900 } });
  const page = await context.newPage();
  await page.goto("/register");
  await page.fill("#display_name", "Railer");
  await page.fill("#email", `rail${Date.now()}@example.test`);
  await page.fill("#password", "password123");
  await Promise.all([page.waitForURL(/\/dashboard$/), page.click("button[type=submit]")]);
  await page.fill('input[name="name"]', "Rails");
  await Promise.all([page.waitForURL(/\/groups\//), page.click('form[action="/groups"] button[type=submit]')]);
  url = page.url().split("#")[0];
  for (const name of ["Q1", "Q2", "Q3"]) {
    await page.request.post(`${url}/entries`, { form: { custom_name: name, destination: "queue" } });
  }
  await page.request.post(`${url}/entries`, { form: { custom_name: "S1", destination: "staging" } });
  cookies = await context.cookies();
  await context.close();
});

test("rails sit either side of the queue and fold away, and stay folded", async () => {
  const page = await open({ width: 1400, height: 900 });
  const box = (id) => page.locator(id).boundingBox();
  const [staging, queue, purchased] = [await box("#staging"), await box("#queue"), await box("#purchased")];
  expect(staging.x + staging.width).toBeLessThan(queue.x);
  expect(queue.x + queue.width).toBeLessThan(purchased.x);

  await page.getByRole("button", { name: "Staging list" }).click();
  await expect(page.getByRole("button", { name: "Staging list" })).toHaveAttribute("aria-expanded", "false");
  await expect(page.locator("#staging-body")).toBeHidden();
  expect((await box("#staging")).width).toBeLessThan(100);
  expect((await box("#queue")).width).toBeGreaterThan(queue.width);

  // The loader puts the state on <html> before the page first paints, with no script loaded.
  await page.reload({ waitUntil: "domcontentloaded" });
  expect(await page.evaluate(() => document.documentElement.dataset.staging)).toBe("closed");
  await expect(page.locator("#staging-body")).toBeHidden();
  await expect(page.getByRole("button", { name: "Staging list" })).toHaveAttribute("aria-expanded", "false");
  await expect(page.locator("#purchased-body")).toBeVisible();

  // A live update that replaces the board leaves it folded.
  await page.request.post(`${url}/entries`, { form: { custom_name: "Q4", destination: "queue" } });
  await expect(page.locator("#queue-list")).toContainText("Q4");
  await expect(page.locator("#staging-body")).toBeHidden();

  await page.getByRole("button", { name: "Staging list" }).click();
  await expect(page.locator("#staging-body")).toBeVisible();
  await page.context().close();
});

test("a folded rail opens while dragging so there is somewhere to drop", async () => {
  const page = await open({ width: 1400, height: 900 });
  await page.getByRole("button", { name: "Staging list" }).click();
  await expect(page.locator("#staging-body")).toBeHidden();
  const icon = await page.locator("#queue-list li.entry").first().locator(".tile-icon").boundingBox();
  await page.mouse.move(icon.x + icon.width / 2, icon.y + icon.height / 2);
  await page.mouse.down();
  await page.mouse.move(icon.x + icon.width / 2 + 40, icon.y + icon.height / 2 + 5, { steps: 5 });
  await expect(page.locator("html.dragging")).toHaveCount(1);
  await expect(page.locator("#staging-body")).toBeVisible();
  await page.mouse.up();
  await expect(page.locator("html.dragging")).toHaveCount(0);
  await expect(page.locator("#staging-body")).toBeHidden();
  await page.context().close();
});

test("on a phone the tabs pick one list and the bar stays in view", async () => {
  const page = await open({ width: 420, height: 860 }, { isMobile: true, hasTouch: true });
  await expect(page.locator("#queue")).toBeVisible();
  await expect(page.locator("#staging")).toBeHidden();
  await expect(page.locator("#purchased")).toBeHidden();
  await page.getByRole("button", { name: /^Staging/ }).tap();
  await expect(page.locator("#staging")).toBeVisible();
  await expect(page.locator("#queue")).toBeHidden();
  await expect(page.getByRole("button", { name: /^Staging/ })).toHaveAttribute("aria-pressed", "true");
  await expect(page.getByRole("button", { name: /^Queue/ })).toHaveAttribute("aria-pressed", "false");

  // The choice survives a live update.
  await page.request.post(`${url}/entries`, { form: { custom_name: "S2", destination: "staging" } });
  await expect(page.locator("#staging-list")).toContainText("S2");
  await expect(page.locator("#staging")).toBeVisible();
  await expect(page.getByRole("button", { name: /^Staging/ })).toHaveAttribute("aria-pressed", "true");

  // A link to a list opens its tab.
  await page.evaluate(() => { location.hash = "#purchased"; });
  await expect(page.locator("#purchased")).toBeVisible();
  await expect(page.locator("#staging")).toBeHidden();

  await page.getByRole("button", { name: /^Queue/ }).tap();
  await page.evaluate(() => { document.body.style.paddingBottom = "2000px"; window.scrollTo(0, 400); });
  await expect.poll(() => page.locator(".board-bar").evaluate((el) => el.getBoundingClientRect().top)).toBe(0);
  await page.context().close();
});

test("without JavaScript every list shows and there are no tabs or fold buttons", async ({ browser }) => {
  const context = await browser.newContext({ viewport: { width: 420, height: 860 }, javaScriptEnabled: false });
  await context.addCookies(cookies);
  const page = await context.newPage();
  await page.goto(url);
  await expect(page.locator("#staging")).toBeVisible();
  await expect(page.locator("#queue")).toBeVisible();
  await expect(page.locator("#purchased")).toBeVisible();
  await expect(page.locator(".tab, .rail-toggle").first()).toBeHidden();
  await context.close();
});

test("a card near the bottom of the window opens upward", async () => {
  const page = await open({ width: 1000, height: 400 });
  const tile = page.locator("#queue-list li.entry").first();
  await page.evaluate(() => { document.body.style.paddingBottom = "2000px"; });
  // Put the tile a little above the bottom edge: the card won't fit below it.
  await tile.evaluate((el) => window.scrollBy(0, el.getBoundingClientRect().bottom - (innerHeight - 40)));
  await tile.locator(".tile-icon").hover();
  await expect(tile).toHaveClass(/up/);
  const tip = await tile.locator(".tip").boundingBox();
  const at = await tile.boundingBox();
  expect(tip.y + tip.height).toBeLessThanOrEqual(at.y + 2);
  expect(tip.y).toBeGreaterThanOrEqual(0);

  // With room below, it opens downward again.
  await page.mouse.move(2, 2);
  await page.setViewportSize({ width: 1000, height: 900 });
  await page.evaluate(() => window.scrollTo(0, 0));
  await tile.locator(".tile-icon").hover();
  await expect(tile).not.toHaveClass(/up/);
  await page.context().close();
});
