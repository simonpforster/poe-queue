// A stand-in for the PoE2 Scout API, so browser tests don't depend on the live
// service or the PoE CDN: one league, a fixed catalogue and local item icons.
const http = require("http");

const PORT = Number(process.env.PORT || 18151);
const LEAGUE = "E2E League";
const icon = (name) => `http://127.0.0.1:${PORT}/icons/${encodeURIComponent(name)}.png`;

const currency = [
  ["divine", "Divine Orb", 300],
  ["exalted", "Exalted Orb", 1],
  ["chaos", "Chaos Orb", 12.2],
  ["alch", "Orb of Alchemy", 1.38],
  ["regal", "Regal Orb", 1],
  ["greater-regal-orb", "Greater Regal Orb", 2.65],
  ["annul", "Orb of Annulment", 118],
];
const items = [
  ...currency.map(([api, text, price]) => ({
    CategoryApiId: "currency", Text: text, Name: null, Type: null,
    ApiId: api, CurrentPrice: price, IconUrl: icon(api),
  })),
  { CategoryApiId: "accessory", Text: "Headhunter Heavy Belt", Name: "Headhunter", Type: "Heavy Belt",
    ApiId: null, CurrentPrice: "93000", IconUrl: icon("headhunter") },
  { CategoryApiId: "currency", Text: "Currency", ApiId: "sep", CurrentPrice: 0, IconUrl: null },
];

// A 1x1 PNG: enough for the browser to report the image as loaded.
const PNG = Buffer.from(
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==",
  "base64",
);

http
  .createServer((req, res) => {
    const url = decodeURIComponent(req.url.split("?")[0]);
    const json = (body) => {
      res.writeHead(200, { "content-type": "application/json" });
      res.end(JSON.stringify(body));
    };
    if (url === "/poe2/Leagues") return json([{ Value: LEAGUE, IsCurrent: true }]);
    if (url === `/poe2/Leagues/${LEAGUE}/Items`) return json(items);
    if (url.startsWith("/icons/")) {
      res.writeHead(200, { "content-type": "image/png", "cache-control": "max-age=3600" });
      return res.end(PNG);
    }
    res.writeHead(404);
    res.end();
  })
  .listen(PORT, "127.0.0.1", () => console.log(`stub pricing on :${PORT}`));
