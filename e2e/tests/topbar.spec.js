// The top bar on a group page: search to add items (results drop down while
// focus is in the field) and the group menu drawer.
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

test("clicking the search with the drawer open closes the drawer and opens the dropdown", async () => {
  const page = await open({ width: 1400, height: 900 });
  await page.getByRole("button", { name: "Group", exact: true }).click();
  await expect(page.locator("#group")).toBeVisible();
  const input = page.getByRole("searchbox", { name: "Search items to add" });
  await input.click();
  await expect(page.locator("#group")).toBeHidden();
  await expect(input).toBeFocused();
  await expect(page.locator("#add")).toBeVisible();
  await page.context().close();
});

test("Escape in the search closes the dropdown and keeps focus; typing opens it again", async () => {
  const page = await open({ width: 1400, height: 900 });
  const input = page.getByRole("searchbox", { name: "Search items to add" });
  await input.click();
  await expect(page.locator("#add")).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.locator("#add")).toBeHidden();
  await expect(input).toBeFocused();
  await page.keyboard.type("d");
  await expect(page.locator("#add")).toBeVisible();
  await expect(input).toHaveAttribute("aria-controls", "add");
  await page.context().close();
});

test("closing the drawer drops #group from the address, so a reload doesn't reopen it", async () => {
  const page = await open({ width: 1400, height: 900 });
  await page.goto(`${url}#group`);
  await page.waitForFunction(() => document.documentElement.dataset.menu === "open");
  await page.keyboard.press("Escape");
  await expect(page.locator("#group")).toBeHidden();
  expect(page.url()).not.toContain("#group");
  await page.context().close();
});

test("on a phone the open drawer is a modal dialog that shuts the page behind it", async () => {
  const page = await open({ width: 420, height: 860 }, { isMobile: true, hasTouch: true });
  const drawer = page.locator("#group");
  await page.getByRole("button", { name: "Group", exact: true }).tap();
  await expect(drawer).toHaveAttribute("role", "dialog");
  await expect(drawer).toHaveAttribute("aria-modal", "true");
  expect(await page.evaluate(() => document.querySelector("nav").inert)).toBe(true);
  expect(await page.evaluate(() => document.querySelector("main > .row").inert)).toBe(true);
  // The dialog itself is live and holds the focus.
  expect(await page.evaluate(() => document.querySelector("#group").inert)).toBe(false);
  expect(await page.evaluate(() => document.querySelector("#group").contains(document.activeElement))).toBe(true);
  expect(await page.evaluate(() => getComputedStyle(document.documentElement).overflow)).toBe("hidden");
  await page.keyboard.press("Escape");
  await expect(drawer).toBeHidden();
  expect(await page.evaluate(() => document.querySelector("nav").inert)).toBe(false);
  expect(await page.evaluate(() => getComputedStyle(document.documentElement).overflow)).not.toBe("hidden");
  await expect(drawer).not.toHaveAttribute("role", /.+/);
  await page.context().close();
});

test("an anchor jump lands below the bars that stay in view", async () => {
  const page = await open({ width: 1400, height: 800 });
  await page.evaluate(() => {
    const spacer = document.createElement("div");
    spacer.style.height = "1500px";
    document.querySelector(".lists").before(spacer);
    // Room below too, so the section can reach the top of the window.
    const after = document.createElement("div");
    after.style.height = "2000px";
    document.querySelector("main").append(after);
    location.hash = "#queue";
  });
  await expect.poll(() => page.evaluate(() => {
    const bars = Math.max(document.querySelector("nav").getBoundingClientRect().bottom, document.querySelector(".board-bar").getBoundingClientRect().bottom);
    return document.querySelector("#queue").getBoundingClientRect().top >= bars - 1;
  })).toBe(true);
  await page.context().close();
});

test("a card doesn't flip up under the bars when there is no room above", async () => {
  const page = await open({ width: 1400, height: 380 });
  await page.evaluate(() => {
    const spacer = document.createElement("div");
    spacer.style.height = "1500px";
    document.querySelector("main").append(spacer);
    const before = document.createElement("div");
    before.style.height = "600px";
    document.querySelector(".lists").before(before);
  });
  const tile = page.locator("#queue-list li.entry").first();
  await tile.evaluate((el) => window.scrollBy(0, el.getBoundingClientRect().bottom - (innerHeight - 40)));
  await tile.locator(".tile-icon").hover();
  await page.waitForTimeout(300);
  const room = await page.evaluate(() => {
    const t = document.querySelector("#queue-list li.entry").getBoundingClientRect().top;
    return t - document.querySelector(".board-bar").getBoundingClientRect().bottom;
  });
  const tip = await tile.locator(".tip").boundingBox();
  // Only meaningful when the bars leave less room than the card is tall.
  expect(room).toBeLessThan(tip.height);
  await expect(tile).not.toHaveClass(/up/);
  await page.context().close();
});

test("a refused custom add keeps the form and shows the error", async () => {
  const page = await open({ width: 1400, height: 900 });
  await page.focus('input[name="q"]');
  await page.locator("#add details.edit summary").click();
  await page.fill("#custom_name", "Bad link");
  // Too long for the server's limit; the field's own maxlength would stop it first.
  await page.locator("#trade_link").evaluate((el) => el.removeAttribute("maxlength"));
  await page.fill("#trade_link", `https://example.com/${"a".repeat(700)}`);
  await page.locator("#add").getByRole("button", { name: "Add to queue" }).click();
  await expect(page.locator("#board .error")).toBeVisible();
  await expect(page.locator("#add")).toBeHidden();
  await expect(page.locator("#custom_name")).toHaveValue("Bad link");
  await page.context().close();
});

test("a live update while the dropdown or the drawer is open lands without disturbing them", async () => {
  const page = await open({ width: 1400, height: 900 });
  const other = await open({ width: 1400, height: 900 });
  await page.getByRole("searchbox", { name: "Search items to add" }).fill("divine");
  await expect(page.locator("#add-results li.item").first()).toBeVisible();
  await other.request.post(`${url}/entries`, { form: { custom_name: "Pushed one", destination: "queue" } });
  await expect(page.locator("#queue-list")).toContainText("Pushed one", { timeout: 15_000 });
  await expect(page.locator("#add-results li.item").first()).toBeVisible();

  await page.getByRole("button", { name: "Group", exact: true }).click();
  await expect(page.locator("#group")).toBeVisible();
  await other.request.post(`${url}/entries`, { form: { custom_name: "Pushed two", destination: "queue" } });
  await expect(page.locator("#queue-list")).toContainText("Pushed two", { timeout: 15_000 });
  await expect(page.locator("#group")).toBeVisible();
  await page.context().close();
  await other.context().close();
});

test("a visitor who isn't a member gets no search and no Leave", async ({ browser }) => {
  // Logged out, so no extra registration (they are limited per hour); a public group shows read-only.
  const owner = await open({ width: 1400, height: 900 });
  await owner.request.post(`${url}/visibility`, { form: { visibility: "public" } });
  const context = await browser.newContext({ viewport: { width: 1400, height: 900 } });
  const page = await context.newPage();
  await page.goto(url);
  await expect(page.getByText("read-only")).toBeVisible();
  await expect(page.locator(".nav-search")).toHaveCount(0);
  await expect(page.getByRole("button", { name: "Leave group" })).toHaveCount(0);
  await expect(page.getByRole("button", { name: "Group", exact: true })).toHaveCount(1);
  await context.close();
  await owner.context().close();
});

test("without JavaScript on a wide screen the nav doesn't pin the results", async ({ browser }) => {
  const context = await browser.newContext({ viewport: { width: 1400, height: 700 }, javaScriptEnabled: false });
  await context.addCookies(cookies);
  const page = await context.newPage();
  await page.goto(`${url}?q=divine`);
  await expect(page.locator("#add-results li.item").first()).toBeVisible();
  const nav = await page.evaluate(() => getComputedStyle(document.querySelector("nav")).position);
  expect(nav).toBe("static");
  const bar = await page.evaluate(() => getComputedStyle(document.querySelector(".board-bar")).top);
  expect(bar).toBe("0px");
  await context.close();
});

test("resizing across the phone width with the drawer open keeps its state right", async () => {
  const page = await open({ width: 1400, height: 800 });
  await page.getByRole("button", { name: "Group", exact: true }).click();
  const state = () => page.evaluate(() => ({
    inert: document.querySelector("nav").inert,
    modal: document.querySelector("#group").getAttribute("aria-modal"),
    overflow: getComputedStyle(document.documentElement).overflow,
  }));
  expect(await state()).toMatchObject({ inert: false, modal: null });
  await page.setViewportSize({ width: 420, height: 800 });
  await expect.poll(state).toMatchObject({ inert: true, modal: "true", overflow: "hidden" });
  await page.setViewportSize({ width: 1400, height: 800 });
  await expect.poll(state).toMatchObject({ inert: false, modal: null });
  expect((await state()).overflow).not.toBe("hidden");
  await page.context().close();
});

test("Escape from a field in the dropdown keeps focus in the search", async () => {
  const page = await open({ width: 1400, height: 900 });
  await page.focus('input[name="q"]');
  await page.locator("#add details.edit summary").click();
  await page.locator("#custom_name").focus();
  await page.keyboard.press("Escape");
  await expect(page.locator("#add")).toBeHidden();
  await expect(page.getByRole("searchbox", { name: "Search items to add" })).toBeFocused();
  await page.context().close();
});

test("the JS-only stylesheet arrives with app.js, and html.js waits for it", async ({ browser }) => {
  const page = await open({ width: 1400, height: 900 });
  await expect(page.locator("html.js")).toHaveCount(1);
  expect(await page.locator('link[rel=stylesheet][href^="/static/app.css"]').count()).toBe(1);
  expect(await page.evaluate(() => getComputedStyle(document.querySelector("#group")).position)).toBe("fixed");
  await page.context().close();

  const context = await browser.newContext({ javaScriptEnabled: false });
  await context.addCookies(cookies);
  const plain = await context.newPage();
  await plain.goto(url);
  expect(await plain.locator('link[rel=stylesheet]').count()).toBe(0);
  expect(await plain.evaluate(() => getComputedStyle(document.querySelector("#group")).position)).toBe("static");
  await context.close();
});

test("tiles carry marks for notes, a trade link, and nothing when there is neither", async () => {
  const page = await open({ width: 1400, height: 900 });
  const post = (form) => page.request.post(`${url}/entries`, { form: { destination: "queue", ...form } });
  await post({ custom_name: "Plain one" });
  await post({ custom_name: "Noted one", notes: "Needs life" });
  await post({ custom_name: "Linked one", trade_link: "https://www.pathofexile.com/trade2/search/poe2/Standard/abc" });
  await post({ custom_name: "Both one", notes: "Both", trade_link: "https://www.pathofexile.com/trade2/search/poe2/Standard/abd" });
  await page.reload();
  const marks = async (name) => {
    const tile = page.locator("#queue-list li.entry").filter({ hasText: name });
    const mk = tile.locator(".tile-icon .mk");
    return (await mk.count()) ? (await mk.textContent()).trim() : "";
  };
  expect(await marks("Plain one")).toBe("");
  expect(await marks("Noted one")).toBe("\u2022");
  expect(await marks("Linked one")).toBe("\u2197");
  expect(await marks("Both one")).toBe("\u2022\u2197");
  // Decorative: the card holds the same facts for assistive tech.
  await expect(page.locator("#queue-list li.entry").filter({ hasText: "Both one" }).locator(".tile-icon")).toHaveAttribute("aria-hidden", "true");
  await page.context().close();
});

for (const [what, handle] of [
  ["is blocked", (route) => route.abort()],
  ["is missing", (route) => route.fulfill({ status: 404, body: "" })],
  ["takes longer than the loader waits", async (route) => { await new Promise((r) => setTimeout(r, 10800)); await route.continue(); }],
]) {
  test(`the page stays the plain page when app.css ${what}`, async ({ browser }) => {
    const context = await browser.newContext({ viewport: { width: 1400, height: 900 } });
    await context.addCookies(cookies);
    await context.route("**/static/app.css*", handle);
    const page = await context.newPage();
    await page.goto(url);
    // The loader gives up: no scripts, and the layout is the one without JS.
    await expect(page.locator("html:not(.jsl)")).toHaveCount(1, { timeout: 20_000 });
    await page.waitForTimeout(800);
    await expect(page.locator("html.js")).toHaveCount(0);
    expect(await page.evaluate(() => !!window.dragula || !!document.querySelector("script[src*='app.js']"))).toBe(false);
    expect(await page.evaluate(() => getComputedStyle(document.querySelector("#group")).position)).toBe("static");
    await expect(page.locator("#group")).toBeVisible();
    expect(await page.evaluate(() => [...document.querySelectorAll(".rail-toggle")].every((b) => !b.checkVisibility()))).toBe(true);
    // Still works as plain HTML: the search is a form.
    await page.getByRole("searchbox", { name: "Search items to add" }).fill("divine");
    await Promise.all([page.waitForURL(/q=divine/), page.keyboard.press("Enter")]);
    await expect(page.locator("#add-results li.item").first()).toBeVisible();
    await context.close();
  });
}

test("a page whose stylesheet was too slow is reloaded, and the test says so", async ({ browser }) => {
  const context = await browser.newContext();
  try {
    await context.addCookies(cookies);
    const page = await context.newPage();
    // The first app.css request is held until the loader has given up on it.
    let release;
    const held = new Promise((done) => (release = done));
    let first = true;
    await page.route("**/static/app.css*", async (route) => {
      if (first) {
        first = false;
        await held;
      }
      try {
        await route.continue();
      } catch (error) {
        // The reload that follows can cancel the held request first.
        if (!/closed|aborted|already handled/i.test(error.message)) throw error;
      }
    });
    await page.goto(url, { waitUntil: "domcontentloaded" });
    await page.waitForFunction(() => !document.documentElement.classList.contains("jsl"), null, { timeout: 30_000 });
    await expect(page.locator("html.js")).toHaveCount(0);
    release();

    const noted = () => test.info().annotations.filter((a) => a.type === "js-fallback").map((a) => a.description);
    const before = noted().length;
    await jsLoaded(page);
    expect(noted().slice(before)).toEqual([
      expect.stringMatching(/^app\.css fell back after \d+\.\ds, reloading \(1\/3\)$/),
    ]);
    await page.unroute("**/static/app.css*");
  } finally {
    await context.close();
  }
});

test("a page without a deferred stylesheet loads its scripts straight away", async ({ browser }) => {
  const context = await browser.newContext();
  await context.addCookies(cookies);
  const page = await context.newPage();
  await page.goto("/dashboard");
  await expect(page.locator("html.js")).toHaveCount(1);
  expect(await page.locator("link[rel=stylesheet]").count()).toBe(0);
  await context.close();
});

test("a long purchased list is open without JavaScript, and when the stylesheet fails", async ({ browser }) => {
  const owner = await open({ width: 1400, height: 900 });
  for (let i = 1; i <= 6; i++) {
    await owner.request.post(`${url}/entries`, { form: { custom_name: `Bought ${i}`, destination: "queue" } });
    const html = await (await owner.request.get(url)).text();
    const purchase = html.match(/"([^"]*\/purchase)"/)[1];
    await owner.request.post(new URL(purchase, url).toString());
  }
  await owner.context().close();

  for (const [what, options, blocked] of [["no JavaScript", { javaScriptEnabled: false }, false], ["a blocked stylesheet", {}, true]]) {
    const context = await browser.newContext({ viewport: { width: 1400, height: 900 }, ...options });
    await context.addCookies(cookies);
    if (blocked) await context.route("**/static/app.css*", (route) => route.abort());
    const page = await context.newPage();
    await page.goto(url);
    if (blocked) await expect(page.locator("html:not(.jsl)")).toHaveCount(1, { timeout: 20_000 });
    await expect(page.locator("#purchased .rail-body"), what).toBeVisible();
    await expect(page.locator("#purchased li.entry").first(), what).toBeVisible();
    await context.close();
  }
});
