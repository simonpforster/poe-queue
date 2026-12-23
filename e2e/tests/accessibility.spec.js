// WCAG AA contrast in both themes, labelled fields, and the theme toggle.
const { test, expect } = require("@playwright/test");
const { press } = require("../tiles");
const { stubItemImages } = require("../item-images");

test.describe.configure({ mode: "serial" });

/** @type {import('@playwright/test').Page} */ let page;
let groupUrl;

/** Text under 4.5:1 (3:1 if large) and field borders under 3:1. */
function lowContrast() {
  const canvas = document.createElement("canvas").getContext("2d", { willReadFrequently: true });
  const rgba = (css) => {
    canvas.clearRect(0, 0, 1, 1);
    canvas.fillStyle = css;
    canvas.fillRect(0, 0, 1, 1);
    const [r, g, b, a] = canvas.getImageData(0, 0, 1, 1).data;
    return [r, g, b, a / 255];
  };
  const over = (top, under, alpha) => top.slice(0, 3).map((c, i) => c * alpha + under[i] * (1 - alpha));
  const luminance = (c) => {
    const [r, g, b] = c.map((v) => v / 255).map((v) => (v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4));
    return 0.2126 * r + 0.7152 * g + 0.0722 * b;
  };
  const ratio = (x, y) => {
    const [hi, lo] = [luminance(x), luminance(y)].sort((m, n) => n - m);
    return (hi + 0.05) / (lo + 0.05);
  };
  const background = (el) => {
    for (let e = el; e; e = e.parentElement) {
      const c = rgba(getComputedStyle(e).backgroundColor);
      if (c[3] === 1) return c.slice(0, 3);
    }
    return [255, 255, 255];
  };
  const opacity = (el) => {
    let o = 1;
    for (let e = el; e; e = e.parentElement) o *= Number(getComputedStyle(e).opacity);
    return o;
  };
  const bad = [];
  const check = (el, what, css, bg, min) => {
    const c = rgba(css);
    const got = ratio(over(c, bg, c[3] * opacity(el)), bg);
    if (got < min) bad.push(`${what} ${got.toFixed(2)} "${(el.textContent || el.name || "").trim().slice(0, 30)}"`);
  };
  for (const el of document.body.querySelectorAll("*")) {
    if (!el.checkVisibility() || el.closest("option,script")) continue;
    const style = getComputedStyle(el);
    if ([...el.childNodes].some((n) => n.nodeType === Node.TEXT_NODE && n.data.trim())) {
      const px = parseFloat(style.fontSize);
      const large = px >= 24 || (px >= 18.66 && Number(style.fontWeight) >= 700);
      check(el, `${el.tagName}.${el.className}`, style.color, background(el), large ? 3 : 4.5);
    }
    if (el.matches("input,select,textarea")) {
      check(el, `border of ${el.tagName}`, style.borderTopColor, background(el.parentElement), 3);
      if (el.placeholder) check(el, "placeholder", getComputedStyle(el, "::placeholder").color, background(el), 4.5);
    }
  }
  return bad;
}

const unlabelled = () =>
  [...document.querySelectorAll("input:not([type=hidden]),select,textarea")]
    .filter((el) => !el.labels.length && !el.getAttribute("aria-label"))
    .map((el) => el.outerHTML);

async function openEverything() {
  await page.evaluate(() => {
    document.querySelectorAll("details").forEach((d) => { d.open = true; });
  });

}

test.beforeAll(async ({ browser, request }) => {
  await expect
    .poll(async () => (await request.get("/items?q=divine")).text(), { timeout: 30_000 })
    .toContain("Divine Orb");
  const context = await browser.newContext();
  await stubItemImages(context);
  page = await context.newPage();
  await page.goto("/register");
  await page.getByLabel("Display Name").fill("Carol");
  await page.getByLabel("Email").fill(`carol${Date.now()}@example.test`);
  await page.getByLabel("Password").fill("password123");
  await Promise.all([page.waitForURL(/\/dashboard$/), page.getByRole("button", { name: "Register" }).click()]);
  await page.getByLabel("Group name").fill("Accessible");
  await Promise.all([page.waitForURL(/\/groups\//), page.getByRole("button", { name: "Create" }).click()]);
  groupUrl = page.url().split("#")[0];
  for (const name of ["Rare helmet", "Rare ring", "Rare belt"]) {
    await page.request.post(`${groupUrl}/entries`, {
      form: { custom_name: name, notes: "Life", destination: name === "Rare belt" ? "staging" : "queue" },
    });
  }
  await page.goto(groupUrl);
  await expect(page.locator("html.js")).toHaveCount(1);
  await press(page.locator("#queue-list li.entry").first(), "Purchased");
  await expect(page.locator("#purchased li.entry")).toHaveCount(1);
});

for (const colorScheme of /** @type {const} */ (["light", "dark"])) {
  test(`contrast meets WCAG AA in ${colorScheme} mode`, async () => {
    await page.emulateMedia({ colorScheme });
    for (const path of ["/dashboard", "/items?q=divine", groupUrl, "/login", "/register", "/no/such/page"]) {
      await page.goto(path);
      await openEverything();
      // Show every card at once, so their text is checked too.
      await page.addStyleTag({
        content: ".tip{width:20rem!important;height:auto!important;overflow:visible!important;clip-path:none!important;white-space:normal!important}",
      });
      // Shown only at times: an error, and a price that may be out of date.
      await page.evaluate(() => {
        const main = document.querySelector("main");
        for (const [parent, cls] of [[main, "error"], [document.querySelector(".card"), "price stale"], [document.querySelector(".card"), "price"]]) {
          const p = document.createElement("p");
          p.className = cls;
          p.textContent = cls;
          parent.append(p);
        }
      });
      expect(await page.evaluate(lowContrast), path).toEqual([]);
    }
  });
}

test("every field has a label, also with two edit forms open", async () => {
  await page.goto(groupUrl);
  await expect(page.locator("html.js")).toHaveCount(1);
  await openEverything();
  await expect(page.locator('#board textarea[name="notes"]')).toHaveCount(2);
  expect(await page.evaluate(unlabelled)).toEqual([]);
  // Each label leads to its own entry's field.
  for (const list of ["#queue", "#staging"]) {
    await page.evaluate(() => document.activeElement.blur());
    await page.locator(`${list} li.entry`).first().hover();
    await page.locator(list).getByText("Notes", { exact: true }).click();
    await expect(page.locator(`${list} textarea[name="notes"]`)).toBeFocused();
  }
  for (const path of ["/dashboard", "/items", "/login", "/register"]) {
    await page.goto(path);
    expect(await page.evaluate(unlabelled), path).toEqual([]);
  }
});

test("the theme toggle switches the theme and remembers it", async () => {
  await page.emulateMedia({ colorScheme: "light" });
  await page.goto("/dashboard");
  await expect(page.locator("html.js")).toHaveCount(1);
  const background = () => page.evaluate(() => getComputedStyle(document.body).backgroundColor);
  const light = await background();
  await page.getByRole("button", { name: "Toggle theme" }).click();
  const dark = await background();
  expect(dark).not.toBe(light);
  await page.reload();
  expect(await background()).toBe(dark);
});

test("deleting a group asks first, even if app.js never loads", async () => {
  await page.route("**/static/app.js*", (r) => r.abort());
  await page.goto(groupUrl);
  const button = page.getByRole("button", { name: "Delete group" });
  let asked = "";
  page.once("dialog", (d) => { asked = d.message(); return d.dismiss(); });
  await button.click();
  expect(asked).toContain("cannot be undone");
  expect(page.url()).toBe(groupUrl);
  page.once("dialog", (d) => d.accept());
  await Promise.all([page.waitForURL(/\/dashboard/), button.click()]);
  await expect(page.locator("main")).not.toContainText("Accessible");
});
