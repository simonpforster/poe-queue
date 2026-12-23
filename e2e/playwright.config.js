// Browser tests against a real server: `npm test` here builds and starts the
// app on a fresh SQLite database, with a stub price source and trade site
// (stub-pricing.js).
const { defineConfig, devices } = require("@playwright/test");
const os = require("os");
const path = require("path");

// Ports default to a pair derived from this checkout's path, so worktrees
// (and the pre-push hook) running side by side don't collide. Override with
// E2E_APP_PORT and E2E_STUB_PORT.
const slot = [...__dirname].reduce((h, c) => (h * 31 + c.charCodeAt(0)) >>> 0, 7) % 1000;
const APP_PORT = Number(process.env.E2E_APP_PORT || 20000 + slot * 2);
const STUB_PORT = Number(process.env.E2E_STUB_PORT || 20001 + slot * 2);
// Set once in the runner process; workers inherit it, so they agree on the path.
process.env.E2E_RUN ||= String(Date.now());
const db = path.join(os.tmpdir(), `poe-queue-e2e-${process.env.E2E_RUN}.db`);

module.exports = defineConfig({
  testDir: "./tests",
  globalTeardown: "./teardown.js",
  // Budgets, not expectations: the dev machine can run at several times its core
  // count with other builds, which stretches a request from milliseconds to seconds.
  timeout: 120_000,
  expect: { timeout: 30_000 },
  fullyParallel: false,
  workers: 1,
  retries: process.env.CI ? 1 : 0,
  forbidOnly: !!process.env.CI,
  reporter: process.env.CI ? [["github"], ["html", { open: "never" }]] : "list",
  use: {
    baseURL: `http://127.0.0.1:${APP_PORT}`,
    actionTimeout: 30_000,
    navigationTimeout: 60_000,
    trace: "retain-on-failure",
    screenshot: "only-on-failure",
  },
  projects: [{ name: "chromium", use: { ...devices["Desktop Chrome"] } }],
  webServer: [
    {
      command: "node stub-pricing.js",
      url: `http://127.0.0.1:${STUB_PORT}/poe2/Leagues`,
      env: { PORT: String(STUB_PORT) },
      reuseExistingServer: false,
    },
    {
      command: "cargo run --quiet --locked --bin poe-queue",
      cwd: "..",
      url: `http://127.0.0.1:${APP_PORT}/login`,
      timeout: 600_000,
      reuseExistingServer: false,
      env: {
        DATABASE_PATH: db,
        HOST: "127.0.0.1",
        PORT: String(APP_PORT),
        COOKIE_SECURE: "false",
        POE2SCOUT_URL: `http://127.0.0.1:${STUB_PORT}`,
        TRADE_URL: `http://127.0.0.1:${STUB_PORT}`,
        TRACKER_URL: `http://127.0.0.1:${STUB_PORT}`,
        TRACKER_SYNC_INTERVAL: "5s",
        TRACKER_TOKEN: "",
        TRACKER_CLIENT_KEY_SECRET: "",
        TRADE_CONTACT: "",
        // The stub has no limits, and the app queues every trade request, so
        // the default 1s gap would put a later test's search behind earlier ones.
        TRADE_MIN_INTERVAL: "0ms",
        TRUSTED_PROXY_HOPS: "0",
        // Every spec registers its users from this one address; the default 10 an hour would 429 a retry.
        REGISTER_LIMIT: "1000",
        // Set here so a developer's .env can't change them (the app loads it,
        // but variables already set win).
        PUBLIC_URL: "",
        PRICE_REFRESH_INTERVAL: "30m",
        // The old names too: left over in a .env, they'd clash with these.
        DATABASE_URL: "",
        PRICE_REFRESH_MINUTES: "",
        TRADE_MIN_INTERVAL_MS: "",
        TRADE_PAGE_WAIT_SECS: "",
        TRADE_CACHE_MINUTES: "",
        RUST_LOG: "warn",
      },
    },
  ],
});
