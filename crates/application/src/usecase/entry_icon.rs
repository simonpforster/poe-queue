//! Keeps the last known image on each entry (ADR 0013). Images are only ever
//! replaced by newer ones, never cleared.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use poe_queue_domain::crafting::gem::GemTarget;
use poe_queue_domain::event::DomainEvent;
use poe_queue_domain::item::entity::PoeItem;
use poe_queue_domain::item::icon::ItemIcon;
use poe_queue_domain::item::name::closest_item;
use poe_queue_domain::item::value::PoeItemId;
use poe_queue_domain::league::League;
use poe_queue_domain::queue::entity::QueueItem;
use poe_queue_domain::trade::TradeSearchLink;

use crate::port::inbound::entry_icon::{EntryIconError, KeepEntryIcons};
use crate::port::outbound::events::EventPublisher;
use crate::port::outbound::gem_price_repo::GemPriceRepository;
use crate::port::outbound::item_repo::ItemRepository;
use crate::port::outbound::queue_repo::QueueRepository;
use crate::port::outbound::trade_link_price_repo::TradeLinkPriceRepository;
use crate::port::outbound::{RepoError, internal_from_repo};

internal_from_repo!(EntryIconError);

pub struct EntryIconUseCase {
    queues: Arc<dyn QueueRepository>,
    items: Arc<dyn ItemRepository>,
    gem_prices: Arc<dyn GemPriceRepository>,
    link_prices: Arc<dyn TradeLinkPriceRepository>,
    events: Arc<dyn EventPublisher>,
}

impl EntryIconUseCase {
    pub fn new(
        queues: Arc<dyn QueueRepository>,
        items: Arc<dyn ItemRepository>,
        gem_prices: Arc<dyn GemPriceRepository>,
        link_prices: Arc<dyn TradeLinkPriceRepository>,
        events: Arc<dyn EventPublisher>,
    ) -> Self {
        Self {
            queues,
            items,
            gem_prices,
            link_prices,
            events,
        }
    }

    /// The image cached trade searches have for an entry.
    async fn traded(
        &self,
        league: &League,
        entry: &QueueItem,
    ) -> Result<Option<ItemIcon>, RepoError> {
        let link = entry
            .trade_link()
            .and_then(|l| TradeSearchLink::parse(l).ok());
        if let Some(link) = link
            && let Some(icon) = self.link_prices.find(&link).await?.and_then(|r| r.icon)
        {
            return Ok(Some(icon));
        }
        match entry.custom_name().and_then(GemTarget::from_entry_name) {
            Some(gem) => Ok(self
                .gem_prices
                .find(league, &gem)
                .await?
                .and_then(|r| r.icon)),
            None => Ok(None),
        }
    }

    /// Catalogue items that have an image to borrow.
    async fn pictured_items(&self) -> Result<Vec<PoeItem>, RepoError> {
        let mut items = self.items.all().await?;
        items.retain(|i| icon_of(i).is_some());
        Ok(items)
    }
}

fn icon_of(item: &PoeItem) -> Option<ItemIcon> {
    ItemIcon::parse(item.icon_url())
}

/// Store an image a trade search just found on the custom entries it is of:
/// open ones, and bought ones that have no image (one with an image keeps it).
/// `needle` is text such entries' names or links contain, to narrow the
/// query; `is_of` decides. Entries with a catalogue item keep that item's
/// image.
pub(crate) async fn remember_found(
    queues: &dyn QueueRepository,
    needle: &str,
    icon: &ItemIcon,
    is_of: impl Fn(&League, &QueueItem) -> bool + Send,
) -> Result<(), RepoError> {
    let found: Vec<_> = queues
        .custom_entries_needing_picture_containing(needle)
        .await?
        .into_iter()
        .filter(|(league, e)| e.icon() != Some(icon) && is_of(league, e))
        .map(|(_, e)| (e.id().clone(), icon.clone()))
        .collect();
    if found.is_empty() {
        return Ok(());
    }
    queues.remember_found_icons(&found).await
}

#[async_trait]
impl KeepEntryIcons for EntryIconUseCase {
    async fn find(
        &self,
        league: &League,
        entry: &QueueItem,
    ) -> Result<Option<ItemIcon>, EntryIconError> {
        if let Some(id) = entry.poe_item_id() {
            let item = self.items.find_by_id(id).await?;
            if let Some(icon) = item.as_ref().and_then(icon_of) {
                return Ok(Some(icon));
            }
        }
        Ok(self.traded(league, entry).await?)
    }

    async fn guess(&self, name: &str) -> Result<Option<ItemIcon>, EntryIconError> {
        let items = self.pictured_items().await?;
        Ok(closest_item(name, &items).and_then(icon_of))
    }

    async fn refresh_stored(&self) -> Result<usize, EntryIconError> {
        let items = self.pictured_items().await?;
        let icons: HashMap<&PoeItemId, ItemIcon> = items
            .iter()
            .filter_map(|i| Some((i.id(), icon_of(i)?)))
            .collect();
        let mut changed = vec![];
        for (league, entry) in self.queues.all_entries().await? {
            let mut icon = entry.poe_item_id().and_then(|id| icons.get(id)).cloned();
            if icon.is_none() {
                icon = self.traded(&league, &entry).await?;
            }
            if icon.is_none() && entry.icon().is_none() {
                icon = entry
                    .custom_name()
                    .and_then(|n| closest_item(n, &items))
                    .and_then(icon_of);
            }
            if let Some(icon) = icon.filter(|i| entry.icon() != Some(i)) {
                changed.push((entry.id().clone(), icon));
            }
        }
        if !changed.is_empty() {
            self.queues.remember_icons(&changed).await?;
            self.events.publish(DomainEvent::PricesRefreshed);
        }
        Ok(changed.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::MemQueues;

    fn icon(name: &str) -> ItemIcon {
        ItemIcon::parse(&format!("https://web.poecdn.com/gen/{name}.png")).unwrap()
    }

    #[tokio::test]
    async fn a_found_image_goes_to_open_entries_and_to_bought_ones_with_none() {
        let queues = MemQueues::default();
        let league = League::standard();
        let name = Some("Spark 21/20");
        let open = queues.add_open(&league, name, None);
        let bare = queues.add_purchased(&league, name, None, None);
        let kept = queues.add_purchased(&league, name, None, Some(icon("Old")));

        remember_found(&queues, "Spark", &icon("Spark"), |_, _| true)
            .await
            .unwrap();

        assert_eq!(queues.icon_of(&open), Some(icon("Spark")));
        assert_eq!(
            queues.icon_of(&bare),
            Some(icon("Spark")),
            "bought with none"
        );
        assert_eq!(
            queues.icon_of(&kept),
            Some(icon("Old")),
            "a bought entry keeps its image"
        );
    }

    #[tokio::test]
    async fn two_searches_that_saw_a_bare_bought_entry_leave_it_the_first_image() {
        let queues = MemQueues::default();
        let league = League::standard();
        let bought = queues.add_purchased(&league, Some("Spark 21/20"), None, None);
        let open = queues.add_open(&league, Some("Spark 21/20"), None);
        // Both searches read the entries before either wrote.
        let seen = queues
            .custom_entries_needing_picture_containing("Spark")
            .await
            .unwrap();
        assert_eq!(seen.len(), 2);
        let both = |icon: ItemIcon| [(bought.clone(), icon.clone()), (open.clone(), icon)];

        queues
            .remember_found_icons(&both(icon("First")))
            .await
            .unwrap();
        queues
            .remember_found_icons(&both(icon("Second")))
            .await
            .unwrap();

        assert_eq!(queues.icon_of(&bought), Some(icon("First")));
        assert_eq!(
            queues.icon_of(&open),
            Some(icon("Second")),
            "open: newest wins"
        );
    }
}
