// The board's layout: rails that fold away on wide screens (and stay folded
// across reloads), tabs on phones, a bar that stays in view, and a card that
// opens upward near the bottom of the window.
const { test, expect } = require("@playwright/test");
const { jsLoaded } = require("../js-loaded");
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
  await jsLoaded(page);
  await page.waitForFunction(() => !!window.dragula);
  await expect(page.locator("#activity > ul.list")).toBeAttached();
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
  // The rail opens over the queue; the queue doesn't move.
  const queueBefore = await page.locator("#queue").boundingBox();
  await page.mouse.move(icon.x + icon.width / 2 + 60, icon.y + icon.height / 2 + 5, { steps: 3 });
  expect((await page.locator("#queue").boundingBox()).x).toBe(queueBefore.x);
  await page.mouse.up();
  await expect(page.locator("html.dragging")).toHaveCount(0);
  await expect(page.locator("#staging-body")).toBeHidden();
  await expect(page.getByRole("button", { name: "Staging list" })).toHaveAttribute("aria-expanded", "false");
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
  const page = await open({ width: 1000, height: 460 });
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

test("a drop on a tile in the middle of the queue lands after it, every time", async () => {
  const page = await open({ width: 1400, height: 900 });
  const names = () => page.locator("#queue-list li.entry .entry-name").allTextContents();
  for (let round = 0; round < 3; round++) {
    const before = await names();
    const from = page.locator("#staging-list li.entry").first();
    const moved = (await from.locator(".entry-name").textContent()).trim();
    const target = page.locator("#queue-list li.entry", { hasText: before[1] });
    const a = await from.locator(".tile-icon").boundingBox();
    const b = await target.boundingBox();
    await page.mouse.move(a.x + a.width / 2, a.y + a.height / 2);
    await page.mouse.down();
    const to = { x: b.x + b.width * 0.75, y: b.y + b.height * 0.5 };
    for (let i = 1; i <= 14; i++) {
      await page.mouse.move(a.x + a.width / 2 + ((to.x - a.x - a.width / 2) * i) / 14, a.y + a.height / 2 + ((to.y - a.y - a.height / 2) * i) / 14);
    }
    // The shadow has shifted the tiles; aim at the target where it is now.
    const now = await target.boundingBox();
    await page.mouse.move(now.x + now.width * 0.75, now.y + now.height * 0.5, { steps: 4 });
    const saved = page.waitForResponse((r) => r.request().method() === "POST" && /\/entries\/[^/]+\/move$/.test(r.url()));
    await page.mouse.up();
    await saved; // the board changes at once; later steps must not race the save
    await expect(page.locator("#queue-list")).toContainText(moved);
    expect(await names()).toEqual([before[0], before[1], moved, ...before.slice(2)]);
    // Something new to drop in the next round.
    await page.mouse.move(0, 0); // live updates wait while the pointer is on a tile
    await expect(page.locator(".tile:hover")).toHaveCount(0); // :hover follows the pointer a frame later
    await page.request.post(`${url}/entries`, { form: { custom_name: `T${round}`, destination: "staging" } });
    await expect(page.locator("#staging-list")).toContainText(`T${round}`, { timeout: 15_000 });
  }
  await page.context().close();
});

test("a tab whose list has gone falls back to the queue", async () => {
  const page = await open({ width: 420, height: 860 }, { isMobile: true, hasTouch: true });
  await page.locator(".tab[data-tab=purchased]").tap();
  await expect(page.locator("#purchased")).toBeVisible();
  await page.evaluate(() => {
    document.getElementById("purchased").remove();
    document.dispatchEvent(new Event("live:swapped"));
  });
  await expect(page.locator("#queue")).toBeVisible();
  await page.context().close();
});

test("a long purchased list starts folded until the user chooses", async ({ browser }) => {
  const context = await browser.newContext({ viewport: { width: 1400, height: 900 } });
  await stubItemImages(context);
  await context.addCookies(cookies);
  const page = await context.newPage();
  await page.goto(url);
  const names = [1, 2, 3, 4, 5, 6].map((i) => `P${i}`);
  for (const name of names) await page.request.post(`${url}/entries`, { form: { custom_name: name, destination: "queue" } });
  const html = await (await page.request.get(url)).text();
  for (const name of names) {
    const at = html.indexOf(`>${name}<`);
    const moveUrl = html.slice(0, at).match(/data-move-url="([^"]+)\/move"/g).pop().match(/"([^"]+)\/move"/)[1];
    await page.request.post(`${moveUrl}/purchase`);
  }
  await page.goto(url);
  await page.waitForFunction(() => !!window.dragula);
  await expect(page.locator("#purchased-body")).toBeHidden();
  await page.getByRole("button", { name: "Purchased list" }).click();
  await expect(page.locator("#purchased-body")).toBeVisible();
  await page.reload();
  await expect(page.locator("#purchased-body")).toBeVisible();
  await context.close();
});

test("the bar stays in view while the page scrolls on a wide screen", async () => {
  const page = await open({ width: 1400, height: 700 });
  // Real content below, not padding: a sticky bar only moves within its container's content box.
  await page.evaluate(() => {
    const spacer = document.createElement("div");
    spacer.style.height = "2000px";
    document.querySelector("main").append(spacer);
    window.scrollTo(0, 500);
  });
  // Stuck just under the top bar.
  await expect.poll(() => page.evaluate(() => {
    const top = document.querySelector(".board-bar").getBoundingClientRect().top;
    return top > 0 && top <= document.querySelector("nav").getBoundingClientRect().bottom;
  })).toBe(true);
  await page.context().close();
});

test("a toggle saves only its own rail", async () => {
  const page = await open({ width: 1400, height: 900 });
  await page.evaluate(() => localStorage.removeItem("rails"));
  await page.getByRole("button", { name: "Staging list" }).click();
  expect(await page.evaluate(() => localStorage.getItem("rails"))).toBe("staging=closed");
  await page.getByRole("button", { name: "Staging list" }).click();
  // By now the group has more than 5 purchases, so purchased starts folded and this opens it.
  await page.getByRole("button", { name: "Purchased list" }).click();
  expect(await page.evaluate(() => localStorage.getItem("rails"))).toBe("staging=open purchased=open");
  await page.context().close();
});
