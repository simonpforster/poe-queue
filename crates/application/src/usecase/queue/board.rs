use std::collections::HashMap;

use async_trait::async_trait;
use poe_queue_domain::crafting::gem::GemTarget;
use poe_queue_domain::group::value::GroupId;
use poe_queue_domain::item::category::ItemCategory;
use poe_queue_domain::item::entity::PoeItem;
use poe_queue_domain::item::value::PoeItemId;
use poe_queue_domain::league::League;
use poe_queue_domain::queue::aggregate::GroupQueue;
use poe_queue_domain::queue::entity::QueueItem;
use poe_queue_domain::queue::error::QueueError;
use poe_queue_domain::queue::value::{QueueItemId, QueueStatus};
use poe_queue_domain::user::value::UserId;
use tracing::warn;

use super::{QueueUseCase, UNKNOWN_ITEM, UNKNOWN_USER};
use crate::port::inbound::crafting::GemCraftView;
use crate::port::inbound::queue::{
    BoardAccess, BoardView, EntryValue, EntryView, OverlayEntry, PurchasedShown, QueryQueue,
    QueueServiceError, ValueSource,
};
use crate::port::inbound::trade_link::TradeLinkPrice;
use crate::usecase::item::{divine_rate, item_view};

impl QueueUseCase {
    /// Cached trade-link prices for entries with a trade link, in one query.
    async fn trade_prices(&self, entries: &[&QueueItem]) -> HashMap<QueueItemId, TradeLinkPrice> {
        let Some(links) = &self.trade_links else {
            return HashMap::new();
        };
        let linked: Vec<(&QueueItemId, &str)> = entries
            .iter()
            .filter_map(|e| Some((e.id(), e.trade_link()?)))
            .collect();
        if linked.is_empty() {
            return HashMap::new();
        }
        let urls: Vec<&str> = linked.iter().map(|(_, url)| *url).collect();
        match links.cached_many(&urls).await {
            Ok(prices) => linked
                .into_iter()
                .zip(prices)
                .map(|((id, _), price)| (id.clone(), price))
                .collect(),
            Err(err) => {
                warn!(error = %err, "could not read trade link prices");
                HashMap::new()
            }
        }
    }

    /// Craft-versus-buy views for entries that name a 21/20 gem, in a few
    /// queries however many there are.
    async fn gem_crafts(
        &self,
        league: &League,
        entries: &[&QueueItem],
    ) -> HashMap<QueueItemId, GemCraftView> {
        let Some(craft) = &self.gem_craft else {
            return HashMap::new();
        };
        let named: Vec<(&QueueItemId, GemTarget)> = entries
            .iter()
            .filter_map(|e| Some((e.id(), GemTarget::from_entry_name(e.custom_name()?)?)))
            .collect();
        if named.is_empty() {
            return HashMap::new();
        }
        let mut targets: Vec<GemTarget> = named.iter().map(|(_, t)| t.clone()).collect();
        targets.sort_by_key(GemTarget::key);
        targets.dedup_by_key(|t| t.key());
        match craft.compare_cached(league, &targets).await {
            Ok(views) => named
                .into_iter()
                .filter_map(|(id, t)| Some((id.clone(), views.get(&t.key())?.clone())))
                .collect(),
            Err(err) => {
                warn!(error = %err, "could not compare craft and buy");
                HashMap::new()
            }
        }
    }

    /// Views of `entries`, in order, with the divine rate they were priced
    /// with. Costs the same few queries however many entries there are.
    async fn views(
        &self,
        league: &League,
        entries: &[&QueueItem],
    ) -> Result<(Vec<EntryView>, Option<f64>), QueueServiceError> {
        self.views_with(league, entries, true).await
    }

    /// `names` off skips reading who added each entry, which shows as
    /// "unknown user"; for views that never show it.
    async fn views_with(
        &self,
        league: &League,
        entries: &[&QueueItem],
        names: bool,
    ) -> Result<(Vec<EntryView>, Option<f64>), QueueServiceError> {
        let item_ids: Vec<PoeItemId> = entries
            .iter()
            .filter_map(|e| e.poe_item_id().cloned())
            .collect();
        let items = if item_ids.is_empty() {
            HashMap::new()
        } else {
            self.items.find_by_ids(league, &item_ids).await?
        };
        let mut user_ids: Vec<UserId> = entries
            .iter()
            .filter(|_| names)
            .map(|e| e.added_by().clone())
            .collect();
        user_ids.sort_by_key(|id| *id.as_uuid());
        user_ids.dedup();
        let names = if user_ids.is_empty() {
            HashMap::new()
        } else {
            self.users.display_names(&user_ids).await?
        };
        let rate = divine_rate(self.items.as_ref(), league).await?;
        let crafts = self.gem_crafts(league, entries).await;
        let trade_prices = self.trade_prices(entries).await;
        let views = entries
            .iter()
            .map(|e| self.entry_view(e, &items, &names, rate, &crafts, &trade_prices))
            .collect();
        Ok((views, rate))
    }

    fn entry_view(
        &self,
        entry: &QueueItem,
        items: &HashMap<PoeItemId, PoeItem>,
        names: &HashMap<UserId, String>,
        rate: Option<f64>,
        crafts: &HashMap<QueueItemId, GemCraftView>,
        trade_prices: &HashMap<QueueItemId, TradeLinkPrice>,
    ) -> EntryView {
        let item = entry
            .poe_item_id()
            .and_then(|id| items.get(id))
            .map(|i| item_view(i, rate, self.stale_after));
        let display_name = entry
            .custom_name()
            .map(str::to_string)
            .or_else(|| item.as_ref().map(|i| i.name.clone()))
            .unwrap_or_else(|| UNKNOWN_ITEM.to_string());
        let gem_craft = crafts.get(entry.id()).cloned();
        let trade_price = trade_prices.get(entry.id()).cloned();
        let icon_url = item
            .as_ref()
            .map(|i| i.icon_url.clone())
            .filter(|u| !u.is_empty())
            .or_else(|| {
                let gem = gem_craft.as_ref().and_then(|g| g.icon.as_ref());
                gem.or(entry.icon()).map(|i| i.as_str().to_string())
            })
            .unwrap_or_default();
        let category = trade_price
            .as_ref()
            .and_then(|p| p.category)
            .or_else(|| {
                let i = item.as_ref()?;
                ItemCategory::from_catalogue(&i.category, &i.name, i.base_type.as_deref())
            })
            .or_else(|| {
                let name = entry.custom_name()?;
                match GemTarget::from_entry_name(name) {
                    Some(_) => Some(ItemCategory::Gem),
                    None => ItemCategory::from_name(name),
                }
            });
        EntryView {
            icon_url,
            category,
            value: EntryValue::of(
                trade_price.as_ref(),
                item.as_ref(),
                gem_craft.as_ref(),
                rate,
            ),
            gem_craft,
            trade_price,
            id: entry.id().clone(),
            status: *entry.status(),
            position: entry
                .position()
                .map(poe_queue_domain::queue::value::Position::as_i32),
            display_name,
            custom_name: entry.custom_name().map(str::to_string),
            item,
            trade_link: entry.trade_link().map(str::to_string),
            notes: entry.notes().map(str::to_string),
            added_by_name: names
                .get(entry.added_by())
                .cloned()
                .unwrap_or_else(|| UNKNOWN_USER.to_string()),
            updated_at: *entry.updated_at(),
        }
    }
}

#[async_trait]
impl QueryQueue for QueueUseCase {
    async fn board(
        &self,
        group_id: &GroupId,
        viewer: Option<&UserId>,
        purchased: PurchasedShown,
    ) -> Result<BoardView, QueueServiceError> {
        let group = self
            .groups
            .find_by_id(group_id)
            .await?
            .ok_or(QueueServiceError::GroupNotFound)?;
        let access = group.access_for(viewer);
        if !access.can_view() {
            return Err(QueueServiceError::GroupNotFound);
        }

        let queue = GroupQueue::load(group_id.clone(), self.queues.load(group_id).await?);
        let (queued, staged, all_purchased) = (queue.queued(), queue.staged(), queue.purchased());
        let purchased_count = all_purchased.len();
        let shown = match purchased {
            PurchasedShown::Latest(n) => n.min(purchased_count),
            PurchasedShown::All => purchased_count,
        };
        let league = group.league();
        let wanted: Vec<&QueueItem> = queued
            .iter()
            .chain(&staged)
            .chain(&all_purchased[..shown])
            .copied()
            .collect();
        let (mut views, rate) = self.views(league, &wanted).await?;
        let purchased_views = views.split_off(queued.len() + staged.len());
        let staged_views = views.split_off(queued.len());
        let queued_views = views;
        let prices: Vec<Option<f64>> = queued_views
            .iter()
            .map(|e| e.value.map(|v| v.exalted))
            .collect();
        let queued_total_exalted: f64 = prices.iter().flatten().sum();

        Ok(BoardView {
            group_id: group_id.clone(),
            league: league.clone(),
            staged: staged_views,
            purchased: purchased_views,
            purchased_count,
            queued_total_divine: rate.map(|r| queued_total_exalted / r),
            queued_unpriced: prices.iter().filter(|p| p.is_none()).count(),
            queued_total_exalted,
            queued: queued_views,
            can_modify: access.can_modify(),
        })
    }

    async fn access(
        &self,
        group_id: &GroupId,
        viewer: Option<&UserId>,
    ) -> Result<BoardAccess, QueueServiceError> {
        let group = self
            .groups
            .find_by_id(group_id)
            .await?
            .ok_or(QueueServiceError::GroupNotFound)?;
        let access = group.access_for(viewer);
        if !access.can_view() {
            return Err(QueueServiceError::GroupNotFound);
        }
        Ok(BoardAccess {
            league: group.league().clone(),
            can_modify: access.can_modify(),
        })
    }

    async fn overlay_entries(
        &self,
        group_id: &GroupId,
        league: &League,
        depth: usize,
    ) -> Result<Vec<OverlayEntry>, QueueServiceError> {
        let queue = GroupQueue::load(group_id.clone(), self.queues.load(group_id).await?);
        let queued = queue.queued();
        let first = &queued[..depth.min(queued.len())];
        let (views, _) = self.views_with(league, first, false).await?;
        Ok(views
            .into_iter()
            .map(|e| OverlayEntry {
                icon_url: e.icon_url,
                category: e.category,
                divine: e.value.and_then(|v| v.divine),
                trade_link: e.trade_link,
                gem: e
                    .custom_name
                    .as_deref()
                    .and_then(GemTarget::from_entry_name),
                estimated: e.value.is_some_and(|v| v.source == ValueSource::Craft),
            })
            .collect())
    }

    async fn editable_entry(
        &self,
        actor: &UserId,
        group_id: &GroupId,
        entry: &QueueItemId,
    ) -> Result<EntryView, QueueServiceError> {
        let access = self.access(group_id, Some(actor)).await?;
        if !access.can_modify {
            return Err(QueueServiceError::NotAMember);
        }
        let entry = self
            .queues
            .find_entry(group_id, entry)
            .await?
            .ok_or(QueueError::NotFound)?;
        if *entry.status() == QueueStatus::Purchased {
            return Err(QueueError::EditPurchased.into());
        }
        let (mut views, _) = self.views(&access.league, &[&entry]).await?;
        Ok(views.remove(0))
    }
}
