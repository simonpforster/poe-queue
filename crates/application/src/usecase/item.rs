use std::sync::Arc;

use async_trait::async_trait;
use chrono::{Duration, Utc};
use poe_queue_domain::event::DomainEvent;
use poe_queue_domain::item::entity::PoeItem;
use poe_queue_domain::item::value::Price;
use tracing::info;

use crate::port::inbound::item::{
    ItemServiceError, ItemView, RefreshPrices, RefreshReport, SearchItems, MIN_QUERY_LEN,
};
use crate::port::outbound::events::EventPublisher;
use crate::port::outbound::item_repo::ItemRepository;
use crate::port::outbound::pricing::PricingService;
use crate::port::outbound::RepoError;

const SEARCH_LIMIT: u32 = 20;
/// `api_id` of the Divine Orb, used to show large prices in divines.
const DIVINE_API_ID: &str = "divine";

impl From<RepoError> for ItemServiceError {
    fn from(e: RepoError) -> Self {
        ItemServiceError::Internal(e.to_string())
    }
}

pub struct ItemUseCase {
    items: Arc<dyn ItemRepository>,
    pricing: Arc<dyn PricingService>,
    events: Arc<dyn EventPublisher>,
    stale_after: Duration,
}

impl ItemUseCase {
    pub fn new(
        items: Arc<dyn ItemRepository>,
        pricing: Arc<dyn PricingService>,
        events: Arc<dyn EventPublisher>,
        stale_after: Duration,
    ) -> Self {
        Self {
            items,
            pricing,
            events,
            stale_after,
        }
    }
}

/// Exalted Orbs per Divine Orb, from the cached Divine Orb price.
pub(crate) async fn divine_rate(items: &dyn ItemRepository) -> Result<Option<f64>, RepoError> {
    Ok(items
        .find_by_api_id(DIVINE_API_ID)
        .await?
        .and_then(|d| d.current_price().map(|p| p.amount))
        .filter(|rate| *rate > 0.0))
}

pub(crate) fn item_view(
    item: &PoeItem,
    divine_rate: Option<f64>,
    stale_after: Duration,
) -> ItemView {
    let price_exalted = item.current_price().map(|p| p.amount);
    ItemView {
        id: item.id().clone(),
        name: item.name().to_string(),
        base_type: item.base_type().map(str::to_string),
        category: item.category().to_string(),
        icon_url: item.icon_url().to_string(),
        price_exalted,
        price_divine: price_exalted.zip(divine_rate).map(|(ex, rate)| ex / rate),
        price_updated_at: item.last_price_update().copied(),
        price_stale: item.is_price_stale(stale_after),
    }
}

#[async_trait]
impl SearchItems for ItemUseCase {
    async fn search(&self, query: &str) -> Result<Vec<ItemView>, ItemServiceError> {
        let query = query.trim();
        if query.chars().count() < MIN_QUERY_LEN {
            return Ok(vec![]);
        }
        let items = self.items.search(query, SEARCH_LIMIT).await?;
        let rate = divine_rate(self.items.as_ref()).await?;
        Ok(items
            .iter()
            .map(|i| item_view(i, rate, self.stale_after))
            .collect())
    }
}

#[async_trait]
impl RefreshPrices for ItemUseCase {
    async fn needs_refresh(&self) -> Result<bool, ItemServiceError> {
        Ok(match self.items.last_price_update().await? {
            Some(at) => Utc::now() - at > self.stale_after,
            None => true,
        })
    }

    async fn refresh(&self) -> Result<RefreshReport, ItemServiceError> {
        let catalogue = self.pricing.fetch_catalogue().await?;
        let items: Vec<PoeItem> = catalogue
            .into_iter()
            .map(|e| {
                let mut item = PoeItem::new(
                    e.api_id,
                    e.name,
                    e.base_type,
                    e.category,
                    e.icon_url,
                    e.is_currency,
                );
                if let Some(ex) = e.price_exalted.filter(|p| *p > 0.0) {
                    item.update_price(Price::exalted(ex));
                }
                item
            })
            .collect();
        let written = self.items.upsert_catalogue(&items).await?;
        info!(items = written, "price catalogue refreshed");
        self.events.publish(DomainEvent::PricesRefreshed);
        Ok(RefreshReport { items: written })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Mutex;

    use chrono::{DateTime, Utc};
    use poe_queue_domain::item::value::PoeItemId;

    use super::*;
    use crate::port::outbound::events::RecordedEvents;
    use crate::port::outbound::pricing::{ExternalPricedItem, PricingError};

    #[derive(Default)]
    struct MemItems(Mutex<HashMap<String, PoeItem>>);

    #[async_trait]
    impl ItemRepository for MemItems {
        async fn upsert_catalogue(&self, items: &[PoeItem]) -> Result<usize, RepoError> {
            let mut map = self.0.lock().unwrap();
            for item in items {
                let id = map
                    .get(item.api_id())
                    .map(|existing| existing.id().clone())
                    .unwrap_or_else(|| item.id().clone());
                let stored = PoeItem::reconstitute(
                    id,
                    item.api_id().into(),
                    item.name().into(),
                    item.base_type().map(Into::into),
                    item.category().into(),
                    item.icon_url().into(),
                    item.current_price().copied(),
                    item.is_currency(),
                    item.last_price_update().copied(),
                    *item.cached_at(),
                );
                map.insert(item.api_id().into(), stored);
            }
            Ok(items.len())
        }
        async fn search(&self, query: &str, limit: u32) -> Result<Vec<PoeItem>, RepoError> {
            let q = query.to_lowercase();
            let mut hits: Vec<PoeItem> = self
                .0
                .lock()
                .unwrap()
                .values()
                .filter(|i| i.name().to_lowercase().contains(&q))
                .cloned()
                .collect();
            hits.sort_by(|a, b| a.name().cmp(b.name()));
            hits.truncate(limit as usize);
            Ok(hits)
        }
        async fn find_by_id(&self, id: &PoeItemId) -> Result<Option<PoeItem>, RepoError> {
            Ok(self
                .0
                .lock()
                .unwrap()
                .values()
                .find(|i| i.id() == id)
                .cloned())
        }
        async fn find_by_api_id(&self, api_id: &str) -> Result<Option<PoeItem>, RepoError> {
            Ok(self.0.lock().unwrap().get(api_id).cloned())
        }
        async fn find_by_ids(
            &self,
            ids: &[PoeItemId],
        ) -> Result<HashMap<PoeItemId, PoeItem>, RepoError> {
            Ok(self
                .0
                .lock()
                .unwrap()
                .values()
                .filter(|i| ids.contains(i.id()))
                .map(|i| (i.id().clone(), i.clone()))
                .collect())
        }
        async fn last_price_update(&self) -> Result<Option<DateTime<Utc>>, RepoError> {
            Ok(self
                .0
                .lock()
                .unwrap()
                .values()
                .filter_map(|i| i.last_price_update().copied())
                .max())
        }
    }

    struct FakePricing(Result<Vec<ExternalPricedItem>, ()>);

    #[async_trait]
    impl PricingService for FakePricing {
        async fn fetch_catalogue(&self) -> Result<Vec<ExternalPricedItem>, PricingError> {
            self.0
                .clone()
                .map_err(|_| PricingError::Unavailable("down".into()))
        }
    }

    fn ext(api_id: &str, name: &str, price: Option<f64>) -> ExternalPricedItem {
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

    fn setup(pricing: FakePricing) -> (ItemUseCase, Arc<MemItems>, Arc<RecordedEvents>) {
        let repo = Arc::new(MemItems::default());
        let events = Arc::new(RecordedEvents::default());
        let uc = ItemUseCase::new(
            repo.clone(),
            Arc::new(pricing),
            events.clone(),
            Duration::minutes(60),
        );
        (uc, repo, events)
    }

    #[tokio::test]
    async fn refresh_then_search_converts_to_divines() {
        let (uc, _, events) = setup(FakePricing(Ok(vec![
            ext("divine", "Divine Orb", Some(300.0)),
            ext(
                "unique/Headhunter Heavy Belt",
                "Headhunter",
                Some(120_000.0),
            ),
            ext("unique/Unpriced", "Unpriced Thing", Some(0.0)),
        ])));
        assert!(uc.needs_refresh().await.unwrap());
        assert_eq!(uc.refresh().await.unwrap().items, 3);
        assert!(!uc.needs_refresh().await.unwrap());
        assert_eq!(events.take(), [DomainEvent::PricesRefreshed]);

        let hits = uc.search("  head ").await.unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].price_exalted, Some(120_000.0));
        assert_eq!(hits[0].price_divine, Some(400.0));
        assert!(!hits[0].price_stale);

        let unpriced = uc.search("unpriced").await.unwrap();
        assert_eq!(unpriced[0].price_exalted, None);
        assert!(unpriced[0].price_stale);
    }

    #[tokio::test]
    async fn short_queries_return_nothing() {
        let (uc, _, _) = setup(FakePricing(Ok(vec![ext(
            "divine",
            "Divine Orb",
            Some(1.0),
        )])));
        uc.refresh().await.unwrap();
        assert!(uc.search("d").await.unwrap().is_empty());
        assert!(uc.search("   ").await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn refresh_keeps_item_ids_stable() {
        let (uc, repo, _) = setup(FakePricing(Ok(vec![ext(
            "divine",
            "Divine Orb",
            Some(1.0),
        )])));
        uc.refresh().await.unwrap();
        let first = repo.find_by_api_id("divine").await.unwrap().unwrap();
        uc.refresh().await.unwrap();
        let second = repo.find_by_api_id("divine").await.unwrap().unwrap();
        assert_eq!(first.id(), second.id());
    }

    #[tokio::test]
    async fn source_outage_is_reported_and_cache_untouched() {
        let (uc, repo, events) = setup(FakePricing(Err(())));
        assert!(matches!(
            uc.refresh().await,
            Err(ItemServiceError::Pricing(PricingError::Unavailable(_)))
        ));
        assert!(repo.last_price_update().await.unwrap().is_none());
        assert!(events.take().is_empty());
    }
}
