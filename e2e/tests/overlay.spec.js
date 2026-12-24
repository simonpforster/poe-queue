// The stream overlay (ADR 0021): opened by its link alone, as OBS would, and
// kept up to date over its own socket.
const { test, expect } = require("@playwright/test");

const PASSWORD = "password123";
const stamp = Date.now();

test("the overlay link shows the queue live and stops when the link is replaced", async ({ page, browser }) => {
  await page.goto("/register");
  await page.fill("#display_name", "Streamer");
  await page.fill("#email", `streamer${stamp}@example.test`);
  await page.fill("#password", PASSWORD);
  await Promise.all([page.waitForURL(/\/dashboard$/), page.click("button[type=submit]")]);

  // The owner's session cookie rides along with page.request.
  const made = await page.request.post("/groups", { form: { name: "Overlay run" }, maxRedirects: 0 });
  const group = made.headers()["location"];
  const fixi = { "fx-request": "true" };
  const add = (name) =>
    page.request.post(`${group}/entries`, { form: { custom_name: name, destination: "queue" }, headers: fixi });
  for (const name of ["Alpha", "Beta", "Gamma"]) await add(name);

  const enabled = await page.request.post(`${group}/overlay/enable`);
  const link = /id="overlay-link" readonly value="([^"]+)"/.exec(await enabled.text())[1];
  expect(link).toMatch(/^\/overlay\/[0-9a-f]{64}$/);

  // A browser with no login, like an OBS browser source.
  const obs = await browser.newContext({ viewport: { width: 1000, height: 220 } });
  const overlay = await obs.newPage();
  const problems = [];
  overlay.on("pageerror", (e) => problems.push(e.message));
  overlay.on("console", (m) => m.type() === "error" && problems.push(m.text()));
  await overlay.goto(link);
  const names = overlay.locator(".ov-name");
  await expect(names).toHaveText(["Alpha", "Beta", "Gamma"]);
  expect(await overlay.evaluate(() => getComputedStyle(document.body).backgroundColor)).toBe("rgba(0, 0, 0, 0)");
  await expect(overlay.locator("nav, header")).toHaveCount(0);

  // A new entry appears without a reload.
  await add("Delta");
  await expect(names).toHaveText(["Alpha", "Beta", "Gamma"]); // depth is 3
  await page.request.post(`${group}/overlay/settings`, { form: { depth: "4", layout: "vertical", show_prices: "on" } });
  await expect(names).toHaveText(["Alpha", "Beta", "Gamma", "Delta"]);
  await expect(overlay.locator(".ov-vertical")).toHaveCount(1);

  // A reorder too.
  const board = await (await page.request.get(group)).text();
  // The board repeats each entry for different screens; keep first appearances.
  const ids = [...new Set([...board.matchAll(new RegExp(`${group}/entries/([0-9a-f-]{36})/purchase`, "g"))].map((m) => m[1]))];
  expect(ids.length).toBe(4);
  await page.request.post(`${group}/entries/${ids[3]}/move`, { form: { to: "0" }, headers: fixi });
  await expect(names).toHaveText(["Delta", "Alpha", "Beta", "Gamma"]);

  // Replacing the link empties the open overlay at once.
  await page.request.post(`${group}/overlay/regenerate`);
  await expect(names).toHaveCount(0);
  expect((await obs.request.get(link)).status()).toBe(404);
  expect(problems).toEqual([]);
  await obs.close();
});
