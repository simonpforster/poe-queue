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
  const tiles = overlay.locator(".ov-item");
  await expect(tiles).toHaveCount(3);
  await expect(overlay.locator("body")).not.toContainText("Alpha");
  for (const box of await tiles.evaluateAll((els) => els.map((e) => [e.offsetWidth, e.offsetHeight])))
    expect(box).toEqual([96, 96]);
  expect(await overlay.evaluate(() => getComputedStyle(document.body).backgroundColor)).toBe("rgba(0, 0, 0, 0)");
  await expect(overlay.locator("nav, header")).toHaveCount(0);

  // A new entry appears without a reload.
  await add("Delta");
  await expect(tiles).toHaveCount(3); // depth is 3
  await page.request.post(`${group}/overlay/settings`, { form: { depth: "4", layout: "vertical", show_prices: "on" } });
  await expect(tiles).toHaveCount(4);
  await expect(overlay.locator(".ov-vertical")).toHaveCount(1);

  // Replacing the link empties the open overlay at once.
  await page.request.post(`${group}/overlay/regenerate`);
  await expect(tiles).toHaveCount(0);
  expect((await obs.request.get(link)).status()).toBe(404);
  expect(problems).toEqual([]);
  await obs.close();
});
