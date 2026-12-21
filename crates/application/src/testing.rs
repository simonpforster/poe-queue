//! In-memory adapters shared by use-case tests.

use std::collections::HashMap;
use std::sync::Mutex;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use poe_queue_domain::item::entity::PoeItem;
use poe_queue_domain::item::value::{PoeItemId, Price};
use poe_queue_domain::league::League;

use crate::port::outbound::item_repo::ItemRepository;
use crate::port::outbound::league_repo::{KnownLeague, LeagueRepository};
use crate::port::outbound::pricing::{
    ExternalLeague, ExternalPricedItem, PricingError, PricingService,
};
use crate::port::outbound::RepoError;

/// A price in one league, keyed by league and item `api_id`.
type Prices = HashMap<(League, String), (Price, DateTime<Utc>)>;

/// Items by `api_id`, and their prices per league.
#[derive(Default)]
pub struct MemItems {
    items: Mutex<HashMap<String, PoeItem>>,
    prices: Mutex<Prices>,
}

impl MemItems {
    fn priced(&self, league: &League, item: &PoeItem) -> PoeItem {
        let price = self
            .prices
            .lock()
            .unwrap()
            .get(&(league.clone(), item.api_id().to_string()))
            .copied();
        PoeItem::reconstitute(
            item.id().clone(),
            item.api_id().into(),
            item.name().into(),
            item.base_type().map(Into::into),
            item.category().into(),
            item.icon_url().into(),
            price.map(|(p, _)| p),
            item.is_currency(),
            price.map(|(_, at)| at),
            *item.cached_at(),
        )
    }
}

#[async_trait]
impl ItemRepository for MemItems {
    async fn upsert_catalogue(
        &self,
        league: &League,
        items: &[PoeItem],
    ) -> Result<usize, RepoError> {
        let mut map = self.items.lock().unwrap();
        let mut prices = self.prices.lock().unwrap();
        for item in items {
            let id = map
                .get(item.api_id())
                .map(|existing| existing.id().clone())
                .unwrap_or_else(|| item.id().clone());
            let icon = match map.get(item.api_id()) {
                Some(old) if item.icon_url().is_empty() => old.icon_url().to_string(),
                _ => item.icon_url().to_string(),
            };
            let stored = PoeItem::reconstitute(
                id,
                item.api_id().into(),
                item.name().into(),
                item.base_type().map(Into::into),
                item.category().into(),
                icon,
                None,
                item.is_currency(),
                None,
                *item.cached_at(),
            );
            map.insert(item.api_id().into(), stored);
            if let (Some(p), Some(at)) = (item.current_price(), item.last_price_update()) {
                prices.insert((league.clone(), item.api_id().into()), (*p, *at));
            }
        }
        Ok(items.len())
    }
    async fn search(
        &self,
        league: &League,
        query: &str,
        limit: u32,
    ) -> Result<Vec<PoeItem>, RepoError> {
        let q = query.to_lowercase();
        let all: Vec<PoeItem> = self.items.lock().unwrap().values().cloned().collect();
        let mut hits: Vec<PoeItem> = all
            .iter()
            .filter(|i| i.name().to_lowercase().contains(&q))
            .map(|i| self.priced(league, i))
            .collect();
        hits.sort_by(|a, b| a.name().cmp(b.name()));
        hits.truncate(limit as usize);
        Ok(hits)
    }
    async fn find_by_id(&self, id: &PoeItemId) -> Result<Option<PoeItem>, RepoError> {
        Ok(self
            .items
            .lock()
            .unwrap()
            .values()
            .find(|i| i.id() == id)
            .cloned())
    }
    async fn all(&self) -> Result<Vec<PoeItem>, RepoError> {
        Ok(self.items.lock().unwrap().values().cloned().collect())
    }
    async fn find_by_ids(
        &self,
        league: &League,
        ids: &[PoeItemId],
    ) -> Result<HashMap<PoeItemId, PoeItem>, RepoError> {
        let all: Vec<PoeItem> = self.items.lock().unwrap().values().cloned().collect();
        Ok(all
            .iter()
            .filter(|i| ids.contains(i.id()))
            .map(|i| (i.id().clone(), self.priced(league, i)))
            .collect())
    }
    async fn find_by_api_id(
        &self,
        league: &League,
        api_id: &str,
    ) -> Result<Option<PoeItem>, RepoError> {
        let item = self.items.lock().unwrap().get(api_id).cloned();
        Ok(item.map(|i| self.priced(league, &i)))
    }
    async fn last_price_update(&self, league: &League) -> Result<Option<DateTime<Utc>>, RepoError> {
        Ok(self
            .prices
            .lock()
            .unwrap()
            .iter()
            .filter(|((l, _), _)| l == league)
            .map(|(_, (_, at))| *at)
            .max())
    }
}

/// Leagues, plus the leagues groups use (set by tests).
#[derive(Default)]
pub struct MemLeagues {
    pub known: Mutex<Vec<KnownLeague>>,
    pub in_use: Mutex<Vec<League>>,
    pub unassigned: Mutex<bool>,
    pub assigned: Mutex<Option<League>>,
}

#[async_trait]
impl LeagueRepository for MemLeagues {
    async fn replace_all(&self, leagues: &[KnownLeague]) -> Result<(), RepoError> {
        *self.known.lock().unwrap() = leagues.to_vec();
        Ok(())
    }
    async fn list(&self) -> Result<Vec<KnownLeague>, RepoError> {
        Ok(self.known.lock().unwrap().clone())
    }
    async fn in_use(&self) -> Result<Vec<League>, RepoError> {
        Ok(self.in_use.lock().unwrap().clone())
    }
    async fn has_unassigned(&self) -> Result<bool, RepoError> {
        Ok(*self.unassigned.lock().unwrap())
    }
    async fn assign_unassigned(&self, league: &League) -> Result<u64, RepoError> {
        *self.unassigned.lock().unwrap() = false;
        *self.assigned.lock().unwrap() = Some(league.clone());
        Ok(1)
    }
}

/// A price source with a fixed league list and catalogue per league.
pub struct FakePricing {
    pub leagues: Result<Vec<ExternalLeague>, ()>,
    pub catalogues: HashMap<String, Vec<ExternalPricedItem>>,
}

#[async_trait]
impl PricingService for FakePricing {
    async fn fetch_leagues(&self) -> Result<Vec<ExternalLeague>, PricingError> {
        self.leagues
            .clone()
            .map_err(|_| PricingError::Unavailable("down".into()))
    }
    async fn fetch_catalogue(
        &self,
        league: &League,
    ) -> Result<Vec<ExternalPricedItem>, PricingError> {
        self.catalogues
            .get(league.as_str())
            .cloned()
            .ok_or_else(|| PricingError::Unavailable(format!("no catalogue for {league}")))
    }
}

pub fn external(api_id: &str, name: &str, price: Option<f64>) -> ExternalPricedItem {
    ExternalPricedItem {
        api_id: api_id.into(),
        name: name.into(),
        base_type: None,
        category: "currency".into(),
        icon_url: String::new(),
        price_exalted: price,
        is_currency: true,
    }
}
