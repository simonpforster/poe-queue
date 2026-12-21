// A stand-in for the PoE2 Scout API, so browser tests don't depend on the live
// service or the PoE CDN: a few leagues, a fixed catalogue and local item icons.
// It also stands in for the trade site's search API (ADR 0011), with fixed
// listings of a few 21/20 gems, and runs searches saved behind trade links
// (ADR 0012): the app decodes the query from the link's search id and sends
// it here, and like the real site this stub has no saved-search lookup.
// Fetched listings carry an icon on the game's image server, as real ones
// do; the browser tests answer those image requests themselves.
const http = require("http");

const PORT = Number(process.env.PORT || 18151);
// The running challenge league pair, then the permanent leagues.
const LEAGUES = [
  { Value: "E2E League", IsCurrent: true },
  { Value: "HC E2E League", IsCurrent: true },
  { Value: "Standard", IsCurrent: false },
  { Value: "Hardcore", IsCurrent: false },
];
// Prices differ per league, so tests can tell which one is shown.
const PRICE_SCALE = { "E2E League": 1, "HC E2E League": 2, Standard: 0.25, Hardcore: 0.5 };
const icon = (name) => `http://127.0.0.1:${PORT}/icons/${encodeURIComponent(name)}.png`;

const currency = [
  ["divine", "Divine Orb", 300],
  ["exalted", "Exalted Orb", 1],
  ["chaos", "Chaos Orb", 12.2],
  ["alch", "Orb of Alchemy", 1.38],
  ["regal", "Regal Orb", 1],
  ["greater-regal-orb", "Greater Regal Orb", 2.65],
  ["annul", "Orb of Annulment", 118],
  // 21/20 craft inputs: an attempt costs 0.75 + 4 × 3.25 + 154.5 + 4.75 = 173,
  // so the average craft is 8 × 173 + 970 = 2354 exalted.
  ["gcp", "Gemcutter's Prism", 3.25],
  ["perfect-jewellers-orb", "Perfect Jeweller's Orb", 154.5],
  ["vaal", "Vaal Orb", 4.75],
  ["uncut-skill-gem-18", "Uncut Skill Gem (Level 18)", 0.75],
  ["uncut-skill-gem-20", "Uncut Skill Gem (Level 20)", 970],
];
// Trade listings per gem: [amount, currency]. Spark's median is 10 divine
// (3000 exalted), so crafting wins; Arc's is 5 divine (1500), so buying does.
const TRADE = {
  Spark: [[3000, "exalted"], [10, "divine"], [12, "divine"]],
  Arc: [[5, "divine"]],
  "Herald of Ice": [],
};
// Listings for searches from trade links, by item type: [amount, currency,
// instant buyout?]. Only `securable` searches leave out the in-person
// listings, so a search with the wrong status gets a different price.
// Sapphire Ring, instant buyout: 300, 600, 600, 1200, 1500, 15000 exalted;
// the median of the 5 cheapest is 600 (2 divine). With the in-person ones it
// would be 300.
const LINKS = {
  "Sapphire Ring": [
    [1, "divine", true], [0.1, "divine", false], [600, "exalted", true], [0.2, "divine", false],
    [2, "divine", true], [4, "divine", true], [5, "divine", true], [50, "divine", true],
  ],
  // In-person listings only.
  "Ruby Ring": [[1, "divine", false]],
  "Heavy Belt": [[300, "divine", true]],
};
// The unique each link search lists, by item type; others list rares.
const UNIQUES = { "Heavy Belt": "Headhunter" };
// A listed item's image, on the game's image server like the real site's.
const listingIcon = (type) => `https://web.poecdn.com/gen/image/${encodeURIComponent(type)}.png`;
// Item type and listings of each link search run, by search id, for the
// fetch endpoint.
const linkSearches = new Map();
const RATE_LIMIT = {
  "x-rate-limit-rules": "Ip",
  "x-rate-limit-ip": "5:10:60",
  "x-rate-limit-ip-state": "1:10:0",
};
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
    const json = (body, status = 200) => {
      res.writeHead(status, { "content-type": "application/json", ...RATE_LIMIT });
      res.end(JSON.stringify(body));
    };
    if (url === "/api/trade2/data/items") {
      return json({ result: [{ id: "gem", entries: Object.keys(TRADE).map((type) => ({ type })) }] });
    }
    if (req.method === "POST" && url.startsWith("/api/trade2/search/poe2/")) {
      let body = "";
      req.on("data", (c) => (body += c));
      req.on("end", () => {
        const { query } = JSON.parse(body);
        if (query.type in LINKS) {
          const instant = query.status?.option === "securable";
          const listings = LINKS[query.type].filter(([, , buyout]) => buyout || !instant);
          const id = `link~${linkSearches.size}`;
          linkSearches.set(id, { type: query.type, listings });
          return json({ id, total: listings.length, result: listings.map((_, i) => `${id}-${i}`) });
        }
        // A query the site can't run any more, e.g. an unknown stat.
        if (query.type === "Removed Item") {
          return json({ error: { code: 2, message: "Invalid query" } }, 400);
        }
        const gem = query.type;
        const listings = TRADE[gem];
        if (!listings) return json({ error: { code: 2, message: "Unknown item base type" } }, 400);
        json({ id: encodeURIComponent(gem), total: listings.length, result: listings.map((_, i) => `${gem}-${i}`) });
      });
      return;
    }
    const fetched = url.match(/^\/api\/trade2\/fetch\/(.+)$/)?.[1];
    if (fetched) {
      return json({
        result: fetched.split(",").map((id) => {
          const [search, i] = [id.slice(0, id.lastIndexOf("-")), Number(id.slice(id.lastIndexOf("-") + 1))];
          const link = linkSearches.get(search);
          const type = link?.type ?? search;
          const [amount, currency] = (link?.listings ?? TRADE[search])[i];
          const item = link
            ? { rarity: UNIQUES[type] ? "Unique" : "Rare", name: UNIQUES[type] ?? "Doom Loop", typeLine: type }
            : { rarity: "Gem", name: "", typeLine: type, properties: [] };
          return { id, listing: { price: { type: "~b/o", amount, currency } }, item: { ...item, icon: listingIcon(type) } };
        }),
      });
    }
    if (url === "/poe2/Leagues") return json(LEAGUES);
    const league = url.match(/^\/poe2\/Leagues\/(.+)\/Items$/)?.[1];
    if (league in PRICE_SCALE) {
      const scale = PRICE_SCALE[league];
      return json(items.map((i) => ({ ...i, CurrentPrice: Number(i.CurrentPrice) * scale })));
    }
    if (url.startsWith("/icons/")) {
      res.writeHead(200, { "content-type": "image/png", "cache-control": "max-age=3600" });
      return res.end(PNG);
    }
    res.writeHead(404);
    res.end();
  })
  .listen(PORT, "127.0.0.1", () => console.log(`stub pricing on :${PORT}`));
