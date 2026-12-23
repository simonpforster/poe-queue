//! The price history of an entry's trade search (ADR 0016). It is empty until
//! the tracker serves the history (ADR 0018, PR 5).

use std::sync::Arc;

use async_trait::async_trait;
use poe_queue_domain::group::value::GroupId;
use poe_queue_domain::queue::error::QueueError;
use poe_queue_domain::queue::value::QueueItemId;
use poe_queue_domain::trade::TradeSearchLink;
use poe_queue_domain::user::value::UserId;

use crate::port::inbound::price_history::{EntryHistory, HistoryRange, ViewPriceHistory};
use crate::port::inbound::queue::QueueServiceError;
use crate::port::outbound::group_repo::GroupRepository;
use crate::port::outbound::item_repo::ItemRepository;
use crate::port::outbound::queue_repo::QueueRepository;

const UNKNOWN_ENTRY: &str = "Unknown item";

pub struct PriceHistoryUseCase {
    groups: Arc<dyn GroupRepository>,
    queues: Arc<dyn QueueRepository>,
    items: Arc<dyn ItemRepository>,
}

impl PriceHistoryUseCase {
    pub fn new(
        groups: Arc<dyn GroupRepository>,
        queues: Arc<dyn QueueRepository>,
        items: Arc<dyn ItemRepository>,
    ) -> Self {
        Self {
            groups,
            queues,
            items,
        }
    }
}

#[async_trait]
impl ViewPriceHistory for PriceHistoryUseCase {
    async fn entry_history(
        &self,
        viewer: Option<&UserId>,
        group: &GroupId,
        entry: &QueueItemId,
        _range: HistoryRange,
    ) -> Result<EntryHistory, QueueServiceError> {
        let found = self
            .groups
            .find_by_id(group)
            .await?
            .ok_or(QueueServiceError::GroupNotFound)?;
        if !found.access_for(viewer).can_view() {
            return Err(QueueServiceError::GroupNotFound);
        }
        let entry = self
            .queues
            .find_entry(group, entry)
            .await?
            .ok_or(QueueError::NotFound)?;
        let entry_name = match (entry.custom_name(), entry.poe_item_id()) {
            (Some(name), _) => name.to_string(),
            (None, Some(id)) => self
                .items
                .find_by_id(id)
                .await?
                .map_or_else(|| UNKNOWN_ENTRY.to_string(), |i| i.name().to_string()),
            (None, None) => UNKNOWN_ENTRY.to_string(),
        };
        let link = entry
            .trade_link()
            .and_then(|url| TradeSearchLink::parse(url).ok());
        let Some(_link) = link else {
            return Ok(EntryHistory {
                points: Vec::new(),
                change_24h: None,
                change_7d: None,
                has_search: false,
                has_history: false,
                entry_name,
            });
        };
        // The history of a link comes from the tracker (ADR 0018, PR 5); what
        // the trade site's searches stored is not shown meanwhile.
        Ok(EntryHistory {
            points: Vec::new(),
            change_24h: None,
            change_7d: None,
            has_search: true,
            has_history: false,
            entry_name,
        })
    }
}
