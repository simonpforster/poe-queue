// The top bar on a group page: search to add items (results drop down while
// focus is in the field) and the group menu drawer.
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
  await expect(page.locator("#activity > ul.list")).toBeAttached();
  await page.waitForFunction(() => document.getAnimations().length === 0);
  return page;
}

test.beforeAll(async ({ browser, request }) => {
  browserRef = browser;
  await expect
    .poll(async () => (await request.get("/items?q=divine")).text(), { timeout: 30_000 })
    .toContain("Divine Orb");
  const context = await browser.newContext({ viewport: { width: 1400, height: 900 } });
  const page = await context.newPage();
  await page.goto("/register");
  await page.fill("#display_name", "Searcher");
  await page.fill("#email", `bar${Date.now()}@example.test`);
  await page.fill("#password", "password123");
  await Promise.all([page.waitForURL(/\/dashboard$/), page.click("button[type=submit]")]);
  await page.fill('input[name="name"]', "Bar");
  await Promise.all([page.waitForURL(/\/groups\//), page.click('form[action="/groups"] button[type=submit]')]);
  url = page.url().split("#")[0];
  cookies = await context.cookies();
  await context.close();
});

test("search in the top bar drops results down and adds several in a row", async () => {
  const page = await open({ width: 1400, height: 900 });
  const results = page.locator("#add-results");
  await expect(results).toBeHidden();
  await page.getByRole("searchbox", { name: "Search items to add" }).fill("divine");
  const row = results.locator("li.item", { hasText: "Divine Orb" });
  await expect(row).toBeVisible();
  await row.getByRole("button", { name: "Queue" }).click();
  await expect(page.locator("#queue-list")).toContainText("Divine Orb");
  // Still open, so the next one is a click away.
  await expect(row).toBeVisible();
  await row.getByRole("button", { name: "Stage" }).click();
  await expect(page.locator("#staging-list")).toContainText("Divine Orb");

  await page.keyboard.press("Escape");
  await expect(results).toBeHidden();
  await page.context().close();
});

test("a custom item added from the dropdown clears the form and closes it", async () => {
  const page = await open({ width: 1400, height: 900 });
  await page.focus('input[name="q"]');
  await page.locator("#add details.edit summary").click();
  await page.fill("#custom_name", "Doom Visor");
  await page.locator("#add").getByRole("button", { name: "Add to queue" }).click();
  await expect(page.locator("#queue-list")).toContainText("Doom Visor");
  await expect(page.locator("#add")).toBeHidden();
  await expect(page.locator("#custom_name")).toHaveValue("");
  await page.context().close();
});

test("the Group menu opens a drawer, and Escape closes it and returns focus", async () => {
  const page = await open({ width: 1400, height: 900 });
  const button = page.getByRole("button", { name: "Group", exact: true });
  await expect(page.locator("#group")).toBeHidden();
  await expect(button).toHaveAttribute("aria-expanded", "false");
  await button.click();
  await expect(button).toHaveAttribute("aria-expanded", "true");
  const drawer = page.locator("#group");
  await expect(drawer).toBeVisible();
  for (const name of ["Invite people", "Members", "Activity", "Settings"]) {
    await expect(drawer.getByRole("heading", { name: new RegExp(name) })).toBeVisible();
  }
  await expect(drawer.getByRole("button", { name: "Leave group" })).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(drawer).toBeHidden();
  await expect(button).toBeFocused();

  await button.click();
  await drawer.getByRole("button", { name: "Close" }).click();
  await expect(drawer).toBeHidden();
  await page.context().close();
});

test("on a phone the search has its own row and the drawer fills the screen", async () => {
  const page = await open({ width: 420, height: 860 }, { isMobile: true, hasTouch: true });
  const search = await page.locator(".nav-search").boundingBox();
  const brand = await page.locator(".brand").boundingBox();
  expect(search.y).toBeGreaterThan(brand.y + brand.height);
  expect(search.width).toBeGreaterThan(350);
  await page.getByRole("button", { name: "Group", exact: true }).tap();
  const box = await page.locator("#group").boundingBox();
  expect(box.width).toBeGreaterThanOrEqual(419);
  await page.context().close();
});

test("without JavaScript the search form works and the menu link jumps to the sections", async ({ browser }) => {
  const context = await browser.newContext({ viewport: { width: 1000, height: 800 }, javaScriptEnabled: false });
  await context.addCookies(cookies);
  const page = await context.newPage();
  await page.goto(url);
  await page.getByRole("searchbox", { name: "Search items to add" }).fill("divine");
  await page.keyboard.press("Enter");
  await expect(page.locator("#add-results li.item", { hasText: "Divine Orb" })).toBeVisible();
  await expect(page.locator("#group")).toBeVisible();
  await page.getByRole("link", { name: "Group" }).click();
  expect(page.url()).toContain("#group");
  await context.close();
});

test("a link to #group opens the drawer, and a click outside closes it", async () => {
  const page = await open({ width: 1400, height: 900 });
  await page.goto(`${url}#group`);
  // A reload: until app.js runs the drawer is just a section at the foot of the page.
  await page.waitForFunction(() => document.documentElement.dataset.menu === "open");
  await expect(page.locator("#group")).toBeVisible();
  await page.mouse.click(300, 700); // empty page, away from the drawer
  await expect(page.locator("#group")).toBeHidden();
  await page.context().close();
});
