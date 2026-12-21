// Item images live on the game's image server; answer them here with a 1x1
// PNG, so tests never reach it.
const PNG = Buffer.from(
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==",
  "base64",
);

module.exports.stubItemImages = (context) =>
  context.route("https://web.poecdn.com/**", (route) =>
    route.fulfill({ contentType: "image/png", body: PNG }),
  );
