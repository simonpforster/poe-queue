//! A gem entry's search on the trade site, with the name spelled the way the
//! site wants it: the names come from `RePoE` alone (`repoe.rs`, ADR 0019).

use async_trait::async_trait;

use poe_queue_application::port::outbound::trade::{GemSearch, GemSearches, TradeError};
use poe_queue_domain::crafting::gem::GemTarget;
use poe_queue_domain::league::League;

use super::repoe::RepoeGemNames;
use super::trade_query::search_query;
use crate::url::encode_component;

/// The search for a gem the trade site lists under `name`.
fn gem_search(trade_url: &str, league: &League, name: String) -> GemSearch {
    let query = search_query(&name);
    // The site opens a search written into the address, too.
    let url = format!(
        "{trade_url}/trade2/search/poe2/{}?q={}",
        encode_component(league.as_str()),
        encode_component(&serde_json::json!({ "query": query }).to_string())
    );
    GemSearch {
        name,
        query: query.to_string(),
        url,
    }
}

/// Gem names from `RePoE`. Without its list, loaded or kept from before, or
/// with `RePoE` switched off, no name can be looked up.
pub struct GemNames {
    repoe: Option<RepoeGemNames>,
    /// The trade site's address, for the links people browse.
    trade_url: String,
}

impl GemNames {
    #[must_use]
    pub fn new(repoe: Option<RepoeGemNames>, trade_url: &str) -> Self {
        Self {
            repoe,
            trade_url: trade_url.trim_end_matches('/').to_string(),
        }
    }
}

#[async_trait]
impl GemSearches for GemNames {
    async fn find(
        &self,
        league: &League,
        target: &GemTarget,
    ) -> Result<Option<GemSearch>, TradeError> {
        let list = self
            .repoe
            .as_ref()
            .ok_or_else(|| TradeError::Unavailable("gem names are switched off".into()))?
            .list()
            .ok_or_else(|| TradeError::Unavailable("gem names not loaded yet".into()))?;
        Ok(list
            .by_lowercase
            .get(&target.name().to_lowercase())
            .map(|name| gem_search(&self.trade_url, league, name.clone())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn standard() -> League {
        League::standard()
    }

    /// `RePoE` names as a restarted instance would have them saved, so no request is made.
    async fn repoe_with(names: &[&str]) -> RepoeGemNames {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::raw_sql(include_str!(
            "../../../../migrations/018_repoe_gem_names.sql"
        ))
        .execute(&pool)
        .await
        .unwrap();
        if !names.is_empty() {
            sqlx::query("INSERT INTO repoe_gem_names VALUES (1, ?, 0, 'v1', ?)")
                .bind(poe_queue_domain::time::now().unix_timestamp())
                .bind(serde_json::to_string(names).unwrap())
                .execute(&pool)
                .await
                .unwrap();
        }
        // Nothing listens here.
        RepoeGemNames::new("http://127.0.0.1:1", Some(pool))
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn a_gem_gets_the_sites_spelling_and_its_search() {
        let gems = GemNames::new(
            Some(repoe_with(&["Spark", "Herald of Ice"]).await),
            "https://trade.test/",
        );
        let found = gems
            .find(&standard(), &GemTarget::new("herald of ice").unwrap())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(found.name, "Herald of Ice");
        let query: serde_json::Value = serde_json::from_str(&found.query).unwrap();
        assert_eq!(query["type"], "Herald of Ice");
        assert_eq!(query["status"]["option"], "securable");
        assert!(
            found
                .url
                .starts_with("https://trade.test/trade2/search/poe2/Standard?q=%7B"),
            "{}",
            found.url
        );
        let none = gems
            .find(&standard(), &GemTarget::new("Mageblood").unwrap())
            .await
            .unwrap();
        assert_eq!(none, None);
    }

    #[tokio::test]
    async fn before_a_list_is_loaded_names_are_unavailable_not_unknown() {
        let gems = GemNames::new(Some(repoe_with(&[]).await), "https://trade.test");
        let error = gems
            .find(&standard(), &GemTarget::new("Spark").unwrap())
            .await
            .unwrap_err();
        assert!(matches!(error, TradeError::Unavailable(_)), "{error:?}");
    }

    #[tokio::test]
    async fn with_repoe_off_names_are_unavailable() {
        let gems = GemNames::new(None, "https://trade.test");
        let error = gems
            .find(&standard(), &GemTarget::new("Spark").unwrap())
            .await
            .unwrap_err();
        assert!(matches!(error, TradeError::Unavailable(_)), "{error:?}");
    }
}
