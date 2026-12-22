//! Craft input prices from the catalogue.

use std::collections::HashMap;

use poe_queue_domain::item::entity::PoeItem;
use poe_queue_domain::league::League;

use crate::port::inbound::crafting::CraftInput;
use crate::port::outbound::RepoError;
use crate::port::outbound::item_repo::ItemRepository;
use crate::usecase::item::DIVINE_API_ID;

/// Catalogue items by `api_id` in one league.
pub(super) struct CraftPrices(HashMap<String, PoeItem>);

impl CraftPrices {
    /// The divine orb and `api_ids`, in one query.
    pub(super) async fn load(
        items: &dyn ItemRepository,
        league: &League,
        api_ids: impl IntoIterator<Item = String>,
    ) -> Result<Self, RepoError> {
        let mut wanted = vec![DIVINE_API_ID.to_string()];
        wanted.extend(api_ids);
        Ok(Self(items.find_by_api_ids(league, &wanted).await?))
    }

    fn price(item: &PoeItem) -> Option<f64> {
        item.current_price().map(|p| p.amount).filter(|p| *p > 0.0)
    }

    /// Exalted per divine.
    pub(super) fn divine_rate(&self) -> Option<f64> {
        self.0.get(DIVINE_API_ID).and_then(Self::price)
    }

    /// An input line for `quantity` of the catalogue item; named by its key
    /// when the catalogue lacks it.
    pub(super) fn input(&self, api_id: &str, quantity: f64) -> CraftInput {
        let found = self
            .0
            .get(api_id)
            .and_then(|item| Some((item.name().to_string(), Self::price(item)?)));
        CraftInput {
            name: found
                .as_ref()
                .map_or_else(|| api_id.to_string(), |(n, _)| n.clone()),
            quantity,
            unit_exalted: found.map(|(_, p)| p),
        }
    }
}
