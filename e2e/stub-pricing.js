// A stand-in for the PoE2 Scout API, so browser tests don't depend on the live
// service: a few leagues and a fixed catalogue.
// It also stands in for RePoE, which names the gems (ADR 0019), and for
// poe-trade-tracker (ADR 0018), item details included: a link is registered
// by its search id, which holds the query, and priced from the listings in
// LINKS; a 21/20 gem is registered by its query and priced from the listings
// in TRADE.
// Items and listings carry icons on the game's image server, as real ones do;
// the browser tests answer those image requests themselves (item-images.js).
const crypto = require("crypto");
const http = require("http");
const zlib = require("zlib");

const PORT = Number(process.env.PORT || 20001);
// The running challenge league pair, then the permanent leagues.
const LEAGUES = [
  { Value: "E2E League", IsCurrent: true },
  { Value: "HC E2E League", IsCurrent: true },
  { Value: "Standard", IsCurrent: false },
  { Value: "Hardcore", IsCurrent: false },
];
// Prices differ per league, so tests can tell which one is shown.
const PRICE_SCALE = { "E2E League": 1, "HC E2E League": 2, Standard: 0.25, Hardcore: 0.5 };
const icon = (name) => `https://web.poecdn.com/gen/image/catalogue/${encodeURIComponent(name)}.png`;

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
// What the tracker last said about each link search it was given, by its id.
const tracked = new Map();
// The gems poe2db lists as spirit gems; every other gem is a skill gem.
const SPIRIT = new Set(["Herald of Ice"]);
// What the cheapest listing of a link search shows: a unique's name, and an image.
const LINK_ITEMS = {
  "Heavy Belt": { name: "Headhunter", rarity: "unique", icon: "https://web.poecdn.com/gen/image/listed/Headhunter.png" },
};
const cheapestGem = (type) => ({
  name: null, type_line: type, base_type: null, rarity: "gem",
  icon: `https://web.poecdn.com/gen/image/gems/${encodeURIComponent(type)}.png`,
});
const cheapestLink = (type) => ({
  name: null, type_line: type, base_type: type, rarity: "normal", icon: null,
  ...(LINK_ITEMS[type] ?? {}),
});

/** The tracker's answer for a gem's query: the median of its 5 cheapest listings, in exalted. */
function gemPrice(query) {
  const base = { taken_at: Math.floor(Date.now() / 1000), currency: "exalted", cheapest: null, median: null, total: 0 };
  const rate = { divine: 300, exalted: 1 };
  const asks = (TRADE[query?.type] ?? [])
    .map(([amount, cur]) => amount * rate[cur])
    .sort((a, b) => a - b);
  if (asks.length === 0) return { ...base, outcome: "no_listings", cheapest_item: null };
  const five = asks.slice(0, 5);
  return {
    ...base, outcome: "priced", median: five[Math.floor(five.length / 2)], cheapest: five[0], total: asks.length,
    cheapest_item: cheapestGem(query.type),
  };
}

/** The tracker's answer for a link: the median of the 5 cheapest instant buyout listings, in exalted. */
function trackerPrice(link) {
  const id = link.split("/").pop();
  let query;
  try {
    query = JSON.parse(zlib.gunzipSync(Buffer.from(id, "base64url")).toString());
  } catch {
    query = null;
  }
  const base = { taken_at: Math.floor(Date.now() / 1000), currency: "exalted", cheapest: null, median: null, total: 0 };
  if (!query || query.type === "Removed Item" || !(query.type in LINKS)) {
    return { ...base, outcome: "expired", cheapest_item: null };
  }
  const rate = { divine: 300, exalted: 1 };
  const asks = LINKS[query.type]
    .filter(([, , buyout]) => buyout)
    .map(([amount, cur]) => amount * rate[cur])
    .sort((a, b) => a - b);
  if (asks.length === 0) return { ...base, outcome: "no_listings", cheapest_item: null };
  const five = asks.slice(0, 5);
  return {
    ...base, outcome: "priced", median: five[Math.floor(five.length / 2)], cheapest: five[0], total: asks.length,
    cheapest_item: cheapestLink(query.type),
  };
}
const BUCKET_SECONDS = { "15m": 900, "1h": 3600, "6h": 21600, "1d": 86400 };
/**
 * The tracker's history of a search: the latest median climbing to its current
 * value across the range asked for (in exalted, or divine at 300 to one).
 */
function trackerHistory(id, params) {
  const latest = tracked.get(id);
  const step = BUCKET_SECONDS[params.get("resolution") ?? "1h"] ?? 3600;
  const [from, to] = [Number(params.get("from")), Number(params.get("to"))];
  const divine = params.get("unit") === "divine";
  const rate = divine ? 300 : 1;
  const times = [];
  for (let t = from; t < to; t += step) times.push(t);
  const points = times.map((t, i) => {
    if (latest.median === null) return { t, median: null, low: null, high: null, total: 0, outcome: latest.outcome };
    const median = (latest.median * (0.5 + (0.5 * i) / Math.max(times.length - 1, 1))) / rate;
    return { t, median, low: median * 0.9, high: median * 1.1, total: 12, outcome: "priced" };
  });
  return {
    id, currency: divine ? "divine" : "exalted", unit: divine ? "divine" : "base",
    resolution: params.get("resolution") ?? "1h", from, to, points,
  };
}
const items = [
  ...currency.map(([api, text, price]) => ({
    CategoryApiId: "currency", Text: text, Name: null, Type: null,
    ApiId: api, CurrentPrice: price, IconUrl: icon(api),
  })),
  { CategoryApiId: "accessory", Text: "Headhunter Heavy Belt", Name: "Headhunter", Type: "Heavy Belt",
    ApiId: null, CurrentPrice: "93000", IconUrl: icon("headhunter") },
  { CategoryApiId: "currency", Text: "Currency", ApiId: "sep", CurrentPrice: 0, IconUrl: null },
];

// The catalogue's own ids and price history (ADR 0020): a lineage support gem
// at 150 exalted, hourly, climbing to its price across the hours asked for.
const LINEAGE = { ItemId: 4597, ApiId: "einhars-beastrite", Text: "Einhar's Beastrite", price: 150 };
items.push({
  ItemId: LINEAGE.ItemId, CategoryApiId: "lineagesupportgems", Text: LINEAGE.Text, Name: null, Type: null,
  ApiId: LINEAGE.ApiId, CurrentPrice: LINEAGE.price, IconUrl: icon(LINEAGE.ApiId),
});
function catalogueHistory(league, itemId, params) {
  if (!(league in PRICE_SCALE) || Number(itemId) !== LINEAGE.ItemId) return null;
  const hours = Math.min(Number(params.get("logCount")) || 1, 3000);
  const now = Date.now();
  const latest = LINEAGE.price * PRICE_SCALE[league];
  const PriceHistory = Array.from({ length: hours }, (_, i) => ({
    Price: latest * (1 - (0.5 * i) / Math.max(hours - 1, 1)),
    Time: new Date(now - i * 3600_000).toISOString(),
    Quantity: 10,
  }));
  return { PriceHistory, HasMore: false };
}

http
  .createServer((req, res) => {
    const url = decodeURIComponent(req.url.split("?")[0]);
    const json = (body, status = 200) => {
      res.writeHead(status, { "content-type": "application/json" });
      res.end(JSON.stringify(body));
    };
    // poe2db's list of spirit gems, padded to the length the app expects of a real one.
    if (url === "/us/Spirit_Gems") {
      const names = [...SPIRIT, ...Array.from({ length: 30 }, (_, n) => `Filler Spirit Gem ${n}`)];
      res.writeHead(200, { "content-type": "text/html" });
      return res.end(names.map((n) => `<a class="gemitem" href="/us/x">${n}</a>`).join(""));
    }
    // RePoE's version and gem list, padded past the 500 names the app takes for a real list.
    if (url === "/repoe/version.txt") {
      res.writeHead(200, { "content-type": "text/plain" });
      return res.end("1.0.0");
    }
    if (url === "/repoe/skill_gems.min.json") {
      const names = [...Object.keys(TRADE), ...Array.from({ length: 600 }, (_, n) => `Filler Gem ${n}`)];
      const gems = Object.fromEntries(
        names.map((display_name) => [display_name, { base_item: { display_name, release_state: "released" } }]),
      );
      res.writeHead(200, { "content-type": "application/json" });
      return res.end(JSON.stringify(gems));
    }
    // Registers a link or a query as the tracker does, answering its id.
    const register = (asked) => {
      const link = asked.link ?? "";
      const id = crypto.createHash("md5").update(link || JSON.stringify(asked.query)).digest("hex");
      const known = tracked.has(id);
      tracked.set(id, link ? trackerPrice(link) : gemPrice(asked.query));
      return { id, known };
    };
    if (req.method === "POST" && url === "/api/v1/searches") {
      let body = "";
      req.on("data", (c) => (body += c));
      req.on("end", () => {
        const { id } = register(JSON.parse(body));
        json({ id, realm: "poe2", league: "E2E League", label: "x", state: "pending", refresh_interval_s: 900, latest: null, next_refresh_at: null }, 201);
      });
      return;
    }
    if (req.method === "POST" && url === "/api/v1/searches/batch") {
      let body = "";
      req.on("data", (c) => (body += c));
      req.on("end", () => {
        const results = (JSON.parse(body).searches ?? []).map((asked, index) => {
          if (!asked || typeof asked !== "object" || "client" in asked || !(asked.link || asked.query)) {
            const problem = { type: "/api/v1/docs#problem-invalid-search", title: "invalid-search", status: 400 };
            return { index, result: "invalid", id: null, state: null, problem };
          }
          const { id, known } = register(asked);
          return { index, result: known ? "existing" : "created", id, state: "pending", problem: null };
        });
        json({ results });
      });
      return;
    }
    if (url === "/api/v1/latest") {
      const ids = (new URL(req.url, "http://x").searchParams.get("ids") ?? "").split(",");
      const found = ids.filter((id) => tracked.has(id));
      return json({
        items: found.map((id) => ({ id, state: "active", currency: "exalted", latest: tracked.get(id) })),
        not_found: ids.filter((id) => !tracked.has(id)),
      });
    }
    const historyOf = url.match(/^\/api\/v1\/searches\/([0-9a-f]{32})\/history$/)?.[1];
    if (historyOf) {
      if (!tracked.has(historyOf)) {
        res.writeHead(404, { "content-type": "application/problem+json" });
        return res.end(JSON.stringify({ type: "/api/v1/docs#problem-search-not-found", title: "search-not-found", status: 404 }));
      }
      return json(trackerHistory(historyOf, new URL(req.url, "http://x").searchParams));
    }
    if (req.method === "POST" && url === "/api/v1/views") {
      let body = "";
      req.on("data", (c) => (body += c));
      req.on("end", () => {
        const views = JSON.parse(body).views ?? [];
        res.writeHead(202, { "content-type": "application/json" });
        res.end(JSON.stringify({ accepted: views.length, unknown: 0 }));
      });
      return;
    }
    if (url === "/poe2/Leagues") return json(LEAGUES);
    const hist = url.match(/^\/poe2\/Leagues\/(.+)\/Items\/(\d+)\/History$/);
    if (hist) {
      const found = catalogueHistory(hist[1], hist[2], new URL(req.url, "http://stub").searchParams);
      return found ? json(found) : json({ detail: "not found" }, 404);
    }
    const league = url.match(/^\/poe2\/Leagues\/(.+)\/Items$/)?.[1];
    if (league in PRICE_SCALE) {
      const scale = PRICE_SCALE[league];
      return json(items.map((i) => ({ ...i, CurrentPrice: Number(i.CurrentPrice) * scale })));
    }
    res.writeHead(404);
    res.end();
  })
  .listen(PORT, "127.0.0.1", () => console.log(`stub pricing on :${PORT}`));
