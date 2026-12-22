mod board;
mod manage;

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex as StdMutex;

use async_trait::async_trait;
use poe_queue_domain::audit::value::AuditAction;
use poe_queue_domain::crafting::gem::GemTarget;
use poe_queue_domain::event::DomainEvent;
use poe_queue_domain::group::value::GroupId;
use poe_queue_domain::item::category::ItemCategory;
use poe_queue_domain::item::entity::PoeItem;
use poe_queue_domain::item::value::PoeItemId;
use poe_queue_domain::queue::value::{Destination, QueueStatus};
use poe_queue_domain::time::Duration;
use poe_queue_domain::user::value::UserId;

use poe_queue_domain::group::entity::Group;
use poe_queue_domain::group::value::Visibility;
use poe_queue_domain::item::value::Price;
use poe_queue_domain::queue::error::QueueError;

use super::QueueUseCase;
use crate::port::inbound::crafting::TradeLookup;
use crate::port::inbound::crafting::{CompareGemCraft, GemCraftView};
use crate::port::inbound::queue::{
    EntryEdit, EntryValue, ManageQueue, NewEntry, PurchasedShown, QueryQueue, QueueServiceError,
};
use crate::port::inbound::trade_link::{PriceTradeLinks, TradeLinkPrice};
use crate::port::outbound::events::RecordedEvents;
use crate::port::outbound::group_repo::GroupRepository;
use crate::port::outbound::item_repo::ItemRepository;
use crate::testing::{
    Calls, MemAudit, MemDisplayNames, MemGroups, MemItems, MemQueues, display_name_of,
};
use poe_queue_domain::item::icon::ItemIcon;
use poe_queue_domain::league::League;

pub(super) fn priced(api_id: &str, name: &str, ex: f64) -> PoeItem {
    let mut i = PoeItem::new(
        api_id.into(),
        name.into(),
        None,
        "currency".into(),
        format!("https://catalogue.test/{api_id}.png"),
        true,
    );
    i.update_price(Price::exalted(ex));
    i
}

pub(super) struct Fixture {
    pub(super) uc: QueueUseCase,
    pub(super) audit: Arc<MemAudit>,
    pub(super) events: Arc<RecordedEvents>,
    pub(super) group: GroupId,
    pub(super) owner: UserId,
    pub(super) hh: PoeItemId,
}

pub(super) async fn fixture() -> Fixture {
    fixture_with(None).await
}

pub(super) async fn fixture_with(craft: Option<Arc<dyn CompareGemCraft>>) -> Fixture {
    fixture_full(craft, None).await
}

pub(super) async fn fixture_full(
    craft: Option<Arc<dyn CompareGemCraft>>,
    links: Option<Arc<dyn PriceTradeLinks>>,
) -> Fixture {
    let owner = UserId::new();
    let group = Group::create("G", owner.clone(), League::standard()).unwrap();
    let groups = Arc::new(MemGroups::default());
    groups.create(&group).await.unwrap();
    let divine = priced("divine", "Divine Orb", 300.0);
    let hh = priced("unique/hh", "Headhunter", 120_000.0);
    let hh_id = hh.id().clone();
    let audit = Arc::new(MemAudit::default());
    let items = Arc::new(MemItems::default());
    items
        .upsert_catalogue(&League::standard(), &[divine, hh])
        .await
        .unwrap();
    let events = Arc::new(RecordedEvents::default());
    let uc = QueueUseCase::new(
        groups,
        Arc::new(MemQueues::default()),
        items,
        Arc::new(MemDisplayNames::default()),
        audit.clone(),
        events.clone(),
        Duration::minutes(60),
    );
    let uc = match craft {
        Some(c) => uc.with_gem_craft(c),
        None => uc,
    };
    let uc = match links {
        Some(l) => uc.with_trade_links(l),
        None => uc,
    };
    Fixture {
        uc,
        audit,
        events,
        group: group.id().clone(),
        owner,
        hh: hh_id,
    }
}

pub(super) fn new_entry(
    item: Option<PoeItemId>,
    name: Option<&str>,
    dest: Destination,
) -> NewEntry {
    NewEntry {
        poe_item_id: item,
        custom_name: name.map(Into::into),
        trade_link: None,
        notes: None,
        destination: dest,
    }
}
