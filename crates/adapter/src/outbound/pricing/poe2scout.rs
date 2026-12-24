//! `PoE2` Scout client (<https://api.poe2scout.com>, spec at `/openapi/v1.json`).
//!
//! One request to `/poe2/Leagues/{league}/Items` returns every priced item in
//! the league, with prices in Exalted Orbs. Requests are spaced at least
//! `MIN_REQUEST_INTERVAL` apart to stay inside the 2 req/s limit.

use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde::Deserialize;
use serde::de::{self, Deserializer};
use tokio::sync::Mutex;

use poe_queue_application::port::outbound::catalogue_history::{CatalogueHistory, CataloguePoint};
use poe_queue_application::port::outbound::pricing::{
    ExternalLeague, ExternalPricedItem, PricingError, PricingService,
};
use poe_queue_application::usecase::price_history::DETAIL_DAYS;
use poe_queue_domain::item::icon::ItemIcon;
use poe_queue_domain::league::League;
use poe_queue_domain::time::{Timestamp, now, parse_db_string};

use crate::url::encode_component;

const MIN_REQUEST_INTERVAL: Duration = Duration::from_millis(500);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const USER_AGENT: &str = concat!("poe-queue/", env!("CARGO_PKG_VERSION"));
/// Separator rows in the catalogue, not real items.
const SEPARATOR_API_ID: &str = "sep";
/// The history has a point an hour; a read never asks for more than a league
/// of them (four months, with room to spare).
const MAX_LOG_COUNT: i64 = 3_000;
// The detail page's range, in hours, and the margin `history` adds, must fit.
const _: () = assert!(MAX_LOG_COUNT >= DETAIL_DAYS * 24 + 2);

pub struct Poe2ScoutClient {
    http: reqwest::Client,
    base_url: String,
    last_request: Mutex<Option<Instant>>,
}

impl Poe2ScoutClient {
    /// # Errors
    ///
    /// Returns [`PricingError::Unavailable`] when the HTTP client can't be built.
    pub fn new(base_url: &str) -> Result<Self, PricingError> {
        let http = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .timeout(REQUEST_TIMEOUT)
            .build()
            .map_err(|e| PricingError::Unavailable(e.to_string()))?;
        Ok(Self {
            http,
            base_url: base_url.trim_end_matches('/').to_string(),
            last_request: Mutex::new(None),
        })
    }

    async fn get<T: serde::de::DeserializeOwned>(&self, path: &str) -> Result<T, PricingError> {
        {
            let mut last = self.last_request.lock().await;
            if let Some(at) = *last {
                let wait = MIN_REQUEST_INTERVAL.saturating_sub(at.elapsed());
                if !wait.is_zero() {
                    tokio::time::sleep(wait).await;
                }
            }
            *last = Some(Instant::now());
        }
        let url = format!("{}{}", self.base_url, path);
        let response = self
            .http
            .get(&url)
            .send()
            .await
            .map_err(|e| PricingError::Unavailable(e.to_string()))?;
        let status = response.status();
        if !status.is_success() {
            return Err(PricingError::Unavailable(format!(
                "{url} returned {status}"
            )));
        }
        response
            .json::<T>()
            .await
            .map_err(|e| PricingError::InvalidResponse(e.to_string()))
    }
}

#[async_trait]
impl PricingService for Poe2ScoutClient {
    async fn fetch_leagues(&self) -> Result<Vec<ExternalLeague>, PricingError> {
        let leagues: Vec<LeagueDto> = self.get("/poe2/Leagues").await?;
        Ok(leagues
            .into_iter()
            .map(|l| ExternalLeague {
                name: l.value,
                is_current: l.is_current,
            })
            .collect())
    }

    async fn fetch_catalogue(
        &self,
        league: &League,
    ) -> Result<Vec<ExternalPricedItem>, PricingError> {
        let path = format!("/poe2/Leagues/{}/Items", encode_component(league.as_str()));
        parse_items(self.get(&path).await?)
    }
}

#[async_trait]
impl CatalogueHistory for Poe2ScoutClient {
    async fn history(
        &self,
        league: &League,
        catalogue_id: i64,
        since: Timestamp,
    ) -> Result<Vec<CataloguePoint>, PricingError> {
        // One point an hour, newest first: ask for the hours back to `since`,
        // with a little over for a clock a little behind.
        let log_count = ((now() - since).whole_hours() + 2).clamp(2, MAX_LOG_COUNT);
        let path = format!(
            "/poe2/Leagues/{}/Items/{catalogue_id}/History?logCount={log_count}",
            encode_component(league.as_str())
        );
        let response: HistoryDto = self.get(&path).await?;
        Ok(parse_history(response, since))
    }
}

/// Oldest first, from `since`. A point that isn't a time and a positive price
/// is skipped: it is no price, not a reason to lose the others.
fn parse_history(response: HistoryDto, since: Timestamp) -> Vec<CataloguePoint> {
    let mut points: Vec<CataloguePoint> = response
        .price_history
        .into_iter()
        .filter_map(|p| {
            let price = p.price.filter(|v| v.is_finite() && *v > 0.0)?;
            let at = parse_db_string(p.time.as_deref()?).ok()?;
            (at >= since).then_some(CataloguePoint {
                at,
                price_exalted: price,
            })
        })
        .collect();
    points.sort_by_key(|p| p.at);
    points
}

/// Skips malformed items, so one of them doesn't cost the league its prices.
fn parse_items(raw: Vec<serde_json::Value>) -> Result<Vec<ExternalPricedItem>, PricingError> {
    let total = raw.len();
    let mut skipped = 0;
    let mut last_error = None;
    let mut items = Vec::with_capacity(total);
    for value in raw {
        match serde_json::from_value::<ItemDto>(value) {
            Ok(dto) => items.extend(dto.into_external()),
            Err(e) => {
                skipped += 1;
                last_error = Some(e);
            }
        }
    }
    if let Some(error) = last_error {
        // Nothing readable means the API changed, not that a few items are bad.
        if skipped == total {
            return Err(PricingError::InvalidResponse(error.to_string()));
        }
        tracing::warn!(skipped, total, %error, "skipped malformed catalogue items");
    }
    Ok(items)
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct LeagueDto {
    value: String,
    #[serde(default)]
    is_current: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct HistoryDto {
    price_history: Vec<HistoryPointDto>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct HistoryPointDto {
    #[serde(default, deserialize_with = "lenient")]
    price: Option<f64>,
    time: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ItemDto {
    #[serde(default, deserialize_with = "lenient")]
    item_id: Option<i64>,
    category_api_id: String,
    text: String,
    name: Option<String>,
    #[serde(rename = "Type")]
    item_type: Option<String>,
    api_id: Option<String>,
    #[serde(default, deserialize_with = "number_or_string")]
    current_price: Option<f64>,
    icon_url: Option<String>,
}

impl ItemDto {
    fn into_external(self) -> Option<ExternalPricedItem> {
        if self.text.trim().is_empty() || self.api_id.as_deref() == Some(SEPARATOR_API_ID) {
            return None;
        }
        let icon_url = self
            .icon_url
            .map(|u| u.replacen("poecdn.com//", "poecdn.com/", 1))
            .filter(|u| ItemIcon::parse(u).is_some())
            .unwrap_or_default();
        let catalogue_id = self.item_id;
        let price_exalted = self.current_price.filter(|p| p.is_finite() && *p > 0.0);
        Some(match self.api_id {
            // Stackable items (currency, runes, gems…) have a stable API id.
            Some(api_id) => ExternalPricedItem {
                api_id,
                name: self.text,
                base_type: None,
                category: self.category_api_id,
                icon_url,
                price_exalted,
                is_currency: true,
                catalogue_id,
            },
            // Uniques: key on the full text, e.g. "Headhunter Heavy Belt".
            None => ExternalPricedItem {
                api_id: format!("unique/{}", self.text),
                name: self.name.unwrap_or_else(|| self.text.clone()),
                base_type: self.item_type,
                category: self.category_api_id,
                icon_url,
                price_exalted,
                is_currency: false,
                catalogue_id,
            },
        })
    }
}

/// The spec allows numbers to arrive as strings.
fn number_or_string<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f64>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Raw {
        Num(f64),
        Str(String),
    }
    match Option::<Raw>::deserialize(d)? {
        None => Ok(None),
        Some(Raw::Num(n)) => Ok(Some(n)),
        Some(Raw::Str(s)) => s.trim().parse().map(Some).map_err(de::Error::custom),
    }
}

/// A number, or one in a string; anything else is no number, since the item
/// or point it belongs to is still worth keeping for its other fields.
fn lenient<'de, D, T>(d: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + std::str::FromStr,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Raw<T> {
        Num(T),
        Str(String),
        Other(de::IgnoredAny),
    }
    Ok(match Option::<Raw<T>>::deserialize(d)? {
        Some(Raw::Num(n)) => Some(n),
        Some(Raw::Str(s)) => s.trim().parse().ok(),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const ITEMS: &str = r#"[
      {"ItemId":22,"CategoryApiId":"accessory","Text":"Headhunter Heavy Belt","Name":"Headhunter",
       "Type":"Heavy Belt","ApiId":null,"BaseItemTypeId":null,"CurrentPrice":120178.8,
       "IconUrl":"https://web.poecdn.com/gen/image/x/Headhunter.png"},
      {"ItemId":291,"CategoryApiId":"currency","Text":"Divine Orb","Name":null,"Type":null,
       "ApiId":"divine","BaseItemTypeId":"Metadata/Items/Currency/CurrencyModValues",
       "CurrentPrice":"310.5","IconUrl":"https://web.poecdn.com//gen/image/y/Divine.png"},
      {"ItemId":105,"CategoryApiId":"armour","Text":"Demigod's Virtue Golden Visage",
       "Name":"Demigod's Virtue","Type":"Golden Visage","ApiId":null,"CurrentPrice":0,"IconUrl":"https://evil.test/x.png"},
      {"ItemId":"4265","CategoryApiId":"currency","Text":"Currency","ApiId":"sep","CurrentPrice":0,"IconUrl":null}
    ]"#;

    fn parse() -> Vec<ExternalPricedItem> {
        parse_items(serde_json::from_str(ITEMS).unwrap()).unwrap()
    }

    #[test]
    fn maps_uniques_and_currency_and_skips_separators() {
        let items = parse();
        assert_eq!(items.len(), 3);

        let hh = &items[0];
        assert_eq!(hh.api_id, "unique/Headhunter Heavy Belt");
        assert_eq!(hh.name, "Headhunter");
        assert_eq!(hh.base_type.as_deref(), Some("Heavy Belt"));
        assert!(!hh.is_currency);

        let div = &items[1];
        assert_eq!(div.api_id, "divine");
        assert_eq!(div.price_exalted, Some(310.5), "string prices are accepted");
        assert_eq!(
            div.icon_url,
            "https://web.poecdn.com/gen/image/y/Divine.png"
        );
        assert!(div.is_currency);

        let unpriced = &items[2];
        assert_eq!(unpriced.price_exalted, None, "a 0 price means no price");
        assert_eq!(unpriced.icon_url, "", "only the game's image server");
    }

    #[test]
    fn malformed_items_are_skipped() {
        let good = json!({"CategoryApiId": "currency", "Text": "Divine Orb", "ApiId": "divine", "CurrentPrice": 310.5});
        let bad = [
            json!({"CategoryApiId": "currency", "Text": "Bad", "ApiId": "bad", "CurrentPrice": ""}),
            json!({"CategoryApiId": "currency", "Text": "Bad", "ApiId": "bad", "CurrentPrice": "N/A"}),
            json!({"CategoryApiId": null, "Text": "Bad", "ApiId": "bad"}),
            json!({"CategoryApiId": "currency", "Text": null, "ApiId": "bad"}),
            json!(null),
        ];
        let mut all = bad.to_vec();
        all.insert(2, good);
        let items = parse_items(all).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].api_id, "divine");

        assert!(matches!(
            parse_items(bad.to_vec()),
            Err(PricingError::InvalidResponse(_))
        ));
        assert_eq!(
            parse_items(vec![]).unwrap(),
            [] as [poe_queue_application::port::outbound::pricing::ExternalPricedItem; 0]
        );
    }

    #[test]
    fn keeps_the_catalogue_id_when_it_is_a_number_or_a_numeral() {
        let ids: Vec<_> = parse().iter().map(|i| i.catalogue_id).collect();
        assert_eq!(ids, [Some(22), Some(291), Some(105)]);
        let odd = json!({"ItemId": "x", "CategoryApiId": "currency", "Text": "A", "ApiId": "a"});
        let items = parse_items(vec![odd]).unwrap();
        assert_eq!(
            items[0].catalogue_id, None,
            "a bad id is no id, not a bad item"
        );
    }

    fn history(json: &str) -> Vec<CataloguePoint> {
        let since = parse_db_string("2026-12-24T10:00:00Z").unwrap();
        parse_history(serde_json::from_str(json).unwrap(), since)
    }

    #[test]
    fn history_comes_oldest_first_from_the_time_asked() {
        let points = history(
            r#"{"PriceHistory":[
              {"Price":12.5,"Time":"2026-12-24T12:47:20.4033480Z","Quantity":42},
              {"Price":"10","Time":"2026-12-24T11:47:20.4033480Z","Quantity":24},
              {"Price":9,"Time":"2026-12-24T09:47:20.4033480Z","Quantity":1}],"HasMore":true}"#,
        );
        let prices: Vec<f64> = points.iter().map(|p| p.price_exalted).collect();
        assert_eq!(
            prices,
            [10.0, 12.5],
            "oldest first, the older point left out"
        );
    }

    #[test]
    fn history_skips_points_that_are_not_a_time_and_a_price() {
        let points = history(
            r#"{"PriceHistory":[
              {"Price":0,"Time":"2026-12-24T12:00:00Z"},
              {"Price":-1,"Time":"2026-12-24T12:00:00Z"},
              {"Price":null,"Time":"2026-12-24T12:00:00Z"},
              {"Price":"n/a","Time":"2026-12-24T12:00:00Z"},
              {"Price":3,"Time":"yesterday"},
              {"Price":3},
              {"Price":4,"Time":"2026-12-24T13:00:00Z"}]}"#,
        );
        assert_eq!(points.len(), 1);
        assert_eq!(points[0].price_exalted, 4.0);
        assert_eq!(history(r#"{"PriceHistory":[]}"#).len(), 0);
    }

    #[test]
    fn encodes_league_names() {
        assert_eq!(
            encode_component("Conquerors of Wraeclast"),
            "Conquerors%20of%20Wraeclast"
        );
    }
}

#[cfg(test)]
mod fuzz_tests;
