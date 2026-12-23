// The page loads its scripts after first paint. Its loader waits up to 10s for
// app.css and then gives up: it drops the `jsl` class and the page stays
// without JS. On a starved machine that happens, so a page that gave up is
// reloaded, loudly: each reload is logged and noted on the test (a note made
// in a beforeAll lands on that suite's tests), so a run that needed one shows
// it. A page whose scripts are still loading, or broke, fails at once instead.
const { test } = require("@playwright/test");

const RELOADS = 3;
// What the old expect timeout was: the loader's own 10s starts after first
// paint, which a slow page reaches late.
const WAIT = 30_000;
// Added to the test's timeout per reload, so a run that reloaded still fails
// with this helper's error and not a generic timeout.
const RELOAD_BUDGET = 45_000;

const outcome = () => {
  const classes = document.documentElement.classList;
  return classes.contains("js") || !classes.contains("jsl");
};

module.exports.jsLoaded = async (page) => {
  for (let reload = 0; ; reload++) {
    const started = Date.now();
    try {
      await page.waitForFunction(outcome, null, { timeout: WAIT });
    } catch (error) {
      if (error.name !== "TimeoutError") throw error;
      throw new Error(
        `neither html.js nor the loader's fallback appeared in ${WAIT / 1000}s: the page didn't finish loading, or its scripts failed`,
        { cause: error },
      );
    }
    if (await page.locator("html.js").count()) return;
    if (reload === RELOADS) {
      throw new Error(`the loader gave up on app.css on all ${RELOADS + 1} loads, so the page never got its scripts`);
    }
    const note = `app.css fell back after ${((Date.now() - started) / 1000).toFixed(1)}s, reloading (${reload + 1}/${RELOADS})`;
    console.warn(note);
    test.info().annotations.push({ type: "js-fallback", description: note });
    test.setTimeout(test.info().timeout + RELOAD_BUDGET);
    await page.reload();
  }
};
