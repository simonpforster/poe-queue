// Touch: a tap opens an entry's card as a bottom sheet, and the sheet survives
// live updates. Tapping elsewhere, Close, or Escape closes it.
const { test, expect } = require("@playwright/test");
const { jsLoaded } = require("../js-loaded");
const { stubItemImages } = require("../item-images");

test.describe.configure({ mode: "serial" });

/** @type {import('@playwright/test').Page} */ let phone;
/** @type {import('@playwright/test').Page} */ let other;
let url;
let desk;

test.beforeAll(async ({ browser }) => {
  const context = await browser.newContext({ viewport: { width: 420, height: 860 }, isMobile: true, hasTouch: true });
  await stubItemImages(context);
  phone = await context.newPage();
  await phone.goto("/register");
  await phone.fill("#display_name", "Tapper");
  await phone.fill("#email", `tap${Date.now()}@example.test`);
  await phone.fill("#password", "password123");
  await Promise.all([phone.waitForURL(/\/dashboard$/), phone.click("button[type=submit]")]);
  await phone.fill('input[name="name"]', "Taps");
  await Promise.all([phone.waitForURL(/\/groups\//), phone.click('form[action="/groups"] button[type=submit]')]);
  url = phone.url().split("#")[0];
  for (const name of ["First", "Second"]) {
    await phone.request.post(`${url}/entries`, { form: { custom_name: name, destination: "queue" } });
  }
  await phone.goto(url);
  await jsLoaded(phone);
  await phone.waitForFunction(() => !!window.dragula);
  // The activity log's view transition takes pointer input until it ends.
  await expect(phone.locator("#activity > ul.list")).toBeAttached();
  await phone.waitForFunction(() => document.getAnimations().length === 0);

  // A second member's session adds items while the sheet is open.
  const cookies = await context.cookies();
  desk = await browser.newContext();
  await desk.addCookies(cookies);
  other = await desk.newPage();
});

test.afterAll(() => desk.close());

const tile = (name) => phone.locator("#queue-list li.entry").filter({ hasText: name });
const sheet = (name) => tile(name).getByRole("button", { name: "Purchased" });
// A closed card is clipped to a pixel (it stays readable for screen readers), so measure it.
const width = (name) => async () => (await tile(name).locator(".tip").boundingBox()).width;
const opened = (name) => expect.poll(width(name)).toBeGreaterThan(300);
const closed = (name) => expect.poll(width(name)).toBeLessThan(60);

test("a tap opens the sheet and a tap elsewhere closes it", async () => {
  await closed("First");
  await tile("First").locator(".tile-icon").tap();
  await expect(tile("First")).toHaveClass(/open/);
  await opened("First");
  // Another tile's tap moves the sheet.
  await tile("Second").locator(".tile-icon").tap();
  await expect(tile("First")).not.toHaveClass(/open/);
  await opened("Second");
  await phone.locator("h1").tap();
  await closed("Second");
});

test("Escape and Close close the sheet", async () => {
  await tile("First").locator(".tile-icon").tap();
  await opened("First");
  await phone.keyboard.press("Escape");
  await closed("First");

  await tile("First").locator(".tile-icon").tap();
  await tile("First").getByRole("link", { name: "Close" }).tap();
  await closed("First");
  expect(await phone.evaluate(() => location.hash)).toBe("");
});

test("a live update waits for an open sheet and keeps it open", async () => {
  await tile("First").locator(".tile-icon").tap();
  await opened("First");
  await other.goto(url);
  await other.focus('input[name="q"]');
  await other.locator("#add details.edit").evaluate((d) => { d.open = true; });
  await other.fill("#custom_name", "Third");
  await other.locator("#add").getByRole("button", { name: "Add to queue" }).click();
  await expect(other.locator("#queue-list")).toContainText("Third");
  // Touching the sheet restarts the ten-second hold, whatever the CI load.
  await tile("First").locator(".entry-name").tap();
  await phone.waitForTimeout(1500);
  await expect(tile("Third")).toHaveCount(0);
  await opened("First");
  // Closed, it catches up.
  await phone.locator("h1").tap();
  await expect(tile("Third")).toHaveCount(1);
});

test("a button in the sheet acts", async () => {
  await tile("First").locator(".tile-icon").tap();
  await sheet("First").tap();
  await expect(phone.locator("#purchased-list")).toContainText("First");
  await expect(phone.locator("#queue-list")).not.toContainText("First");
});

test("a keyboard user closes the sheet with Close and keeps their place", async () => {
  await tile("Second").locator(".tile-icon").tap();
  await opened("Second");
  await tile("Second").getByRole("link", { name: "Close" }).focus();
  await phone.keyboard.press("Enter");
  await closed("Second");
  expect(await phone.evaluate(() => document.activeElement.classList.contains("tile"))).toBe(true);
});

test("a dismissed card returns after the pointer or focus leaves", async () => {
  // Mouse Close (a click with detail 1): nothing keeps the tile dismissed, so the next hover shows the card.
  await tile("Second").locator(".tile-icon").tap();
  await tile("Second").getByRole("link", { name: "Close" }).evaluate((a) => {
    a.focus();
    a.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true, detail: 1 }));
  });
  await closed("Second");
  expect(await phone.evaluate(() => !!document.activeElement.closest(".tile"))).toBe(false);
  // The pointer is still over the tile; it lifts as soon as it leaves, with no click elsewhere.
  await phone.mouse.move(2, 2);
  await expect(tile("Second")).not.toHaveClass(/dismissed/);
  // Keyboard Close: it returns once focus moves on.
  await tile("Second").locator(".tile-icon").tap();
  await tile("Second").getByRole("link", { name: "Close" }).focus();
  await phone.keyboard.press("Enter");
  await expect(tile("Second")).toHaveClass(/dismissed/);
  await phone.mouse.move(2, 2); // the tap left the pointer over the tile, which keeps it dismissed too
  await tile("Third").focus(); // focus moves on
  await phone.mouse.move(300, 5); // and the pointer, if the emulation still had it on the tile
  await expect(tile("Second")).not.toHaveClass(/dismissed/);
});

test("Escape closes a card but not while typing", async () => {
  // The previous test's Tab left keyboard focus, and so a card, on the next tile.
  await phone.evaluate(() => document.activeElement.blur());
  await tile("Second").locator(".tile-icon").tap();
  await tile("Second").locator("details.edit summary").tap();
  const name = tile("Second").locator('input[name="custom_name"]');
  await expect(name).toBeVisible();
  await name.focus();
  await phone.keyboard.press("Escape");
  await opened("Second");
  await phone.locator("h1").tap();
  await closed("Second");
});

test("a sheet reopens on the same entry when a late update replaces the board", async ({ browser }) => {
  const context = await browser.newContext({ viewport: { width: 420, height: 860 }, isMobile: true, hasTouch: true });
  await stubItemImages(context);
  await context.addCookies(await phone.context().cookies());
  const page = await context.newPage();
  await page.goto(url);
  await page.waitForFunction(() => !!window.dragula);
  await expect(page.locator("#activity > ul.list")).toBeAttached();
  await page.waitForFunction(() => document.getAnimations().length === 0);
  const t = (name) => page.locator("#queue-list li.entry").filter({ hasText: name });
  await t("Second").locator(".tile-icon").tap();
  await expect(t("Second")).toHaveClass(/open/);
  // Installed once the page has settled and the tap is done: from here on its timers and Date.now are the fake ones.
  await page.clock.install();
  await other.goto(url);
  await other.focus('input[name="q"]');
  await other.locator("#add details.edit").evaluate((d) => { d.open = true; });
  await other.fill("#custom_name", "Latecomer");
  await other.locator("#add").getByRole("button", { name: "Add to queue" }).click();
  await expect(other.locator("#queue-list")).toContainText("Latecomer");
  await page.waitForTimeout(500);
  await page.clock.fastForward(11000);
  await expect(t("Latecomer")).toHaveCount(1);
  await expect(t("Second")).toHaveClass(/open/);
  await context.close();
});

test("on a touch laptop a tap opens a sheet and a mouse click on another tile closes it", async ({ browser }) => {
  const context = await browser.newContext({ viewport: { width: 1100, height: 900 }, hasTouch: true });
  await stubItemImages(context);
  await context.addCookies(await phone.context().cookies());
  const page = await context.newPage();
  await page.goto(url);
  await page.waitForFunction(() => !!window.dragula);
  await expect(page.locator("#activity > ul.list")).toBeAttached();
  await page.waitForFunction(() => document.getAnimations().length === 0);
  const t = (name) => page.locator("#queue-list li.entry").filter({ hasText: name });
  await t("Second").locator(".tile-icon").tap();
  await expect(t("Second")).toHaveClass(/open/);
  await t("Third").locator(".tile-icon").click();
  await expect(t("Second")).not.toHaveClass(/open/);
  await context.close();
});
