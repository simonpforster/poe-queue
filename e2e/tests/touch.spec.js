// Touch: a tap opens an entry's card as a bottom sheet, and the sheet survives
// live updates. Tapping elsewhere, Close, or Escape closes it.
const { test, expect } = require("@playwright/test");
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
  await expect(phone.locator("html.js")).toHaveCount(1);
  await phone.waitForFunction(() => !!window.dragula);
  // The activity log's view transition takes pointer input until it ends.
  await expect(phone.locator("#activity > ul.list")).toBeVisible();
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
  await other.locator("#add details.edit").evaluate((d) => { d.open = true; });
  await other.fill("#custom_name", "Third");
  await other.locator("#add").getByRole("button", { name: "Add to queue" }).click();
  await expect(other.locator("#queue-list")).toContainText("Third");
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
