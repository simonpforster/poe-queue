// The page loads its scripts after first paint, and its loader gives up after
// 10s waiting for app.css (the page then stays without JS). On a starved
// machine that happens, so reload a page that fell back, loudly: each reload
// is logged and noted on the test, so a run that needed one shows it.
const { errors, test } = require("@playwright/test");

const RELOADS = 3;
// The loader's own 10s starts after the page's first paint, so allow for
// a slow page too.
const LOADER_WAIT = 25_000;

module.exports.jsLoaded = async (page) => {
  for (let reload = 0; ; reload++) {
    const started = Date.now();
    try {
      await page.locator("html.js").waitFor({ state: "attached", timeout: LOADER_WAIT });
      return;
    } catch (error) {
      // Only a page that stayed without JS is reloaded; any other failure is the real one.
      if (!(error instanceof errors.TimeoutError) || reload === RELOADS) throw error;
      const note = `app.css fell back after ${((Date.now() - started) / 1000).toFixed(1)}s, reloading (${reload + 1}/${RELOADS})`;
      console.warn(note);
      test.info().annotations.push({ type: "js-fallback", description: note });
      await page.reload();
    }
  }
};
